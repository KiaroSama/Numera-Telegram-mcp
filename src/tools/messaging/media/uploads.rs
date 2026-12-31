mod validate;
use super::super::helpers::*;
use crate::{
    args,
    backend::Telegram,
    state::{FileAccess, State},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::io::AsyncReadExt;
use validate::mime;
pub use validate::{
    allowed_extensions, ensure_extension_allowed, ensure_size_within_limit, infer_kind,
    looks_like_voice, max_upload_bytes, validate_kind,
};

pub async fn call(api: &dyn Telegram, name: &str, a: &Value) -> Option<Result<Value>> {
    match name {
        "send_file"
        | "send_album"
        | "send_voice"
        | "send_sticker"
        | "send_disappearing_media"
        | "upload_file"
        | "edit_message_media" => Some(
            async {
                let state = State::global()?;
                run_with_state(api, &state, name, a).await
            }
            .await,
        ),
        _ => None,
    }
}
async fn probe(path: &Path) -> Result<Value> {
    tracing::debug!(
        operation = "media_probe",
        "Starting bounded media metadata probe"
    );
    let (mut child, mut tree) = crate::tools::visual::capture::containment::spawn(super::child("ffprobe")
        .args([
            "-v",
            "error",
            "-max_alloc",
            "67108864",
            "-protocol_whitelist",
            "file,pipe",
            "-show_entries",
            "format=duration:stream=codec_type,width,height,duration:stream_tags=title,artist,performer,album_artist:format_tags=title,artist,performer,album_artist",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true))
        .context("ffprobe is required for audio/video metadata; install FFmpeg")?;
    let mut stdout = child
        .stdout
        .take()
        .context("ffprobe output pipe unavailable")?;
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut data = vec![];
        (&mut stdout).take(65537).read_to_end(&mut data).await?;
        ensure!(
            data.len() <= 65536,
            "Media metadata exceeds the 64 KiB bound"
        );
        let status = child.wait().await?;
        tree.disarm();
        ensure!(status.success(), "ffprobe could not read this media file");
        Ok::<_, anyhow::Error>(serde_json::from_slice::<Value>(&data)?)
    })
    .await;
    match result {
        Ok(result) => result,
        Err(_) => {
            let _ = child.kill().await;
            bail!("Media metadata probe exceeded 10 seconds")
        }
    }
}
pub async fn uploaded(
    api: &dyn Telegram,
    path: &Path,
    kind: &str,
    ttl: Option<i64>,
) -> Result<Value> {
    uploaded_with_name(api, path, kind, ttl, None, None).await
}

async fn uploaded_with_name(
    api: &dyn Telegram,
    path: &Path,
    kind: &str,
    ttl: Option<i64>,
    display_name: Option<&str>,
    custom_thumb: Option<&(Vec<u8>, i32, i32)>,
) -> Result<Value> {
    let mut temp_media: Option<tempfile::TempPath> = None;
    let mut upload_path = path.to_path_buf();
    let mut effective_name = display_name.map(str::to_owned);

    if kind == "voice_note" {
        let header = crate::media_prep::read_prefix(path, 64 * 1024).unwrap_or_default();
        if !crate::media_prep::is_ogg_opus(&header) {
            let transcoded = crate::media_prep::transcode_to_ogg_opus(path)?;
            upload_path = transcoded.to_path_buf();
            temp_media = Some(transcoded);
            if effective_name.is_none() {
                effective_name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| format!("{s}.ogg"));
            }
        } else if crate::media_prep::ogg_opus_has_music_tags(&header) {
            let cleaned = crate::media_prep::strip_ogg_opus_metadata(path)?;
            upload_path = cleaned.to_path_buf();
            temp_media = Some(cleaned);
        }
    } else if kind == "video_note" {
        let transcoded = crate::media_prep::transcode_to_video_note(path)?;
        upload_path = transcoded.to_path_buf();
        temp_media = Some(transcoded);
        if effective_name.is_none() {
            effective_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| format!("{s}.mp4"));
        }
    }
    let path_ref = upload_path.as_path();
    let mut file = api.upload(path_ref).await?;
    if let Some(name) = effective_name.as_deref() {
        file["name"] = json!(name);
    }
    if kind == "photo" {
        let mut media = json!({"_":"inputMediaUploadedPhoto","file":file});
        if let Some(ttl) = ttl {
            media["ttl_seconds"] = json!(ttl);
        }
        return Ok(media);
    }
    let filename = path.file_name().unwrap_or_default().to_string_lossy();
    let mut attributes = if matches!(kind, "voice_note" | "video_note") {
        Vec::new()
    } else {
        vec![
            json!({"_":"documentAttributeFilename","file_name":effective_name.as_deref().unwrap_or(&filename)}),
        ]
    };
    let mut audio_cover_art: Option<Vec<u8>> = None;
    if matches!(
        kind,
        "video" | "video_note" | "animation" | "audio" | "voice_note"
    ) {
        if matches!(kind, "audio" | "voice_note") {
            let pure_audio = (kind == "audio")
                .then(|| crate::media_prep::sniff_audio_file_metadata(path_ref))
                .flatten();
            let meta_opt = if kind == "audio" {
                match probe(path_ref).await {
                    Ok(m) => Some(m),
                    Err(err) => {
                        if pure_audio.is_some() {
                            None
                        } else {
                            return Err(err);
                        }
                    }
                }
            } else {
                Some(probe(path_ref).await?)
            };
            let (duration_secs, mut attr_title, mut attr_performer) = if let Some(meta) = &meta_opt
            {
                let streams = meta["streams"].as_array().context("Media has no streams")?;
                let stream = streams
                    .iter()
                    .find(|s| s["codec_type"].as_str() == Some("audio"))
                    .context("This file has no audio stream")?;
                let duration = stream["duration"]
                    .as_str()
                    .or(meta["format"]["duration"].as_str())
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| {
                        pure_audio
                            .as_ref()
                            .and_then(|p| p.duration.map(|d| d as f64))
                    })
                    .context("Audio duration is missing")?;
                ensure!(
                    duration.is_finite() && duration >= 0.0 && duration <= i32::MAX as f64,
                    "Audio duration is invalid"
                );
                let secs = if duration > 0.0 {
                    (duration.round().max(1.0)).min(i32::MAX as f64) as i64
                } else {
                    0
                };
                let mut t: Option<String> = None;
                let mut p: Option<String> = None;
                if kind == "audio" {
                    // Ogg/Vorbis/Opus metadata belongs to the audio stream, while
                    // containers such as MP3/M4A may report it at format level.
                    // Match keys case-insensitively (e.g. TITLE/ARTIST/PERFORMER).
                    for tags in [&stream["tags"], &meta["format"]["tags"]] {
                        let Some(map) = tags.as_object() else {
                            continue;
                        };
                        if t.is_none()
                            && let Some(val) = map
                                .iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case("title"))
                                .and_then(|(_, v)| v.as_str())
                                .filter(|s| !s.trim().is_empty())
                        {
                            t = Some(val.to_owned());
                        }
                        if p.is_none() {
                            for key in ["artist", "performer", "album_artist"] {
                                if let Some(val) = map
                                    .iter()
                                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                                    .and_then(|(_, v)| v.as_str())
                                    .filter(|s| !s.trim().is_empty())
                                {
                                    p = Some(val.to_owned());
                                    break;
                                }
                            }
                        }
                    }
                }
                (secs, t, p)
            } else {
                let d = pure_audio
                    .as_ref()
                    .and_then(|p| p.duration)
                    .context("Audio duration is missing")?;
                (i64::from(d), None, None)
            };
            if let Some(mut pure) = pure_audio {
                if attr_title.is_none() {
                    attr_title = pure
                        .title
                        .take()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty());
                }
                if attr_performer.is_none() {
                    attr_performer = pure
                        .performer
                        .take()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty());
                }
                audio_cover_art = pure.cover_art.take();
            }
            let mut attr = json!({"_":"documentAttributeAudio","duration":duration_secs,"voice":kind=="voice_note"});
            if kind == "voice_note"
                && let Some((_, waveform)) = crate::media_prep::sniff_voice_file_metadata(path_ref)
                && !waveform.is_empty()
            {
                attr["waveform"] = json!(waveform);
            }
            if let Some(title) = attr_title {
                attr["title"] = json!(title);
            }
            if let Some(performer) = attr_performer {
                attr["performer"] = json!(performer);
            }
            attributes.push(attr);
        } else {
            let meta = probe(path_ref).await?;
            let streams = meta["streams"].as_array().context("Media has no streams")?;
            let stream = streams
                .iter()
                .find(|s| s["codec_type"].as_str() == Some("video"))
                .context("This file has no video stream")?;
            let duration = stream["duration"]
                .as_str()
                .or(meta["format"]["duration"].as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .context("Video duration is missing")?;
            let width = stream["width"].as_i64().context("Video width is missing")?;
            let height = stream["height"]
                .as_i64()
                .context("Video height is missing")?;
            ensure!(
                duration.is_finite() && duration >= 0.0 && width > 0 && height > 0,
                "Video metadata is invalid"
            );
            let video_duration: Value = if kind == "video_note" {
                let secs = if duration > 0.0 {
                    (duration.round().max(1.0)).min(i32::MAX as f64) as i64
                } else {
                    0
                };
                json!(secs)
            } else {
                json!(duration)
            };
            attributes.push(json!({"_":"documentAttributeVideo","duration":video_duration,"w":width,"h":height,"supports_streaming":kind!="video_note","round_message":kind=="video_note"}));
            if kind == "animation" {
                attributes.push(json!({"_":"documentAttributeAnimated"}));
            }
        }
    }
    if kind == "sticker" {
        attributes.push(json!({"_":"documentAttributeSticker","alt":"","stickerset":{"_":"inputStickerSetEmpty"}}));
    }
    let mime_type = if temp_media.is_some() && kind == "voice_note" {
        "audio/ogg"
    } else if temp_media.is_some() && kind == "video_note" {
        "video/mp4"
    } else {
        mime(path_ref)
    };
    let mut media = json!({"_":"inputMediaUploadedDocument","file":file,"mime_type":mime_type,"attributes":attributes,"force_file":kind=="document"});
    let thumb_bytes = match custom_thumb {
        Some((bytes, _, _)) => Some(bytes.clone()),
        None if matches!(kind, "video" | "video_note" | "animation") => {
            crate::media_prep::auto_video_thumbnail(path_ref).map(|(b, _, _)| b)
        }
        None if kind == "audio" => {
            let art = audio_cover_art
                .filter(|b| {
                    !b.is_empty() && (b.len() as u64) <= crate::media_prep::MAX_RASTER_INPUT_BYTES
                })
                .and_then(|b| image::load_from_memory(&b).ok())
                .or_else(|| crate::media_prep::extract_audio_cover_art(path_ref));
            art.and_then(|img| {
                crate::media_prep::encode_jpeg_under_limit(
                    &img,
                    crate::media_prep::MEDIA_THUMB_MAX_DIM,
                    crate::media_prep::MEDIA_THUMB_MAX_BYTES,
                )
                .map(|(b, _, _)| b)
            })
        }
        None => None,
    };
    if let Some(bytes) = thumb_bytes {
        match crate::media_prep::allocate_temp_path(path.parent(), ".thumb-", ".jpg") {
            Ok(thumb_tmp) => {
                if let Err(err) = std::fs::write(&thumb_tmp, &bytes) {
                    if custom_thumb.is_some() {
                        return Err(err.into());
                    }
                } else {
                    match api.upload(&thumb_tmp).await {
                        Ok(uploaded_thumb) => {
                            media["thumb"] = uploaded_thumb;
                        }
                        Err(err) => {
                            if custom_thumb.is_some() {
                                return Err(err);
                            }
                        }
                    }
                }
            }
            Err(err) => {
                if custom_thumb.is_some() {
                    return Err(err);
                }
            }
        }
    }
    if let Some(ttl) = ttl {
        media["ttl_seconds"] = json!(ttl);
    }
    drop(temp_media);
    Ok(media)
}
/// The runtime owns the filesystem boundary independently of the Telegram
/// connection; callers can share that boundary without process environment.
pub async fn run_with_state(
    api: &dyn Telegram,
    state: &State,
    name: &str,
    a: &Value,
) -> Result<Value> {
    if name == "upload_file" {
        let path = state.resolve_file(Path::new(args::text(a, "file_path")?), FileAccess::Read)?;
        ensure_extension_allowed(name, &path)?;
        ensure_size_within_limit(name, &path)?;
        return api.upload(&path).await;
    }
    let list = if name == "send_album" {
        args::required(a, "file_paths")?
    } else {
        args::required(a, "file_path")?
    };
    let values = list
        .as_array()
        .cloned()
        .unwrap_or_else(|| vec![list.clone()]);
    ensure!(
        !values.is_empty() && values.len() <= 10,
        "An album must contain 1 to 10 files"
    );
    ensure!(
        matches!(name, "send_file" | "send_album") || values.len() == 1,
        "This operation accepts exactly one file"
    );
    let album = name == "send_album";
    ensure!(
        !(matches!(name, "send_disappearing_media" | "send_file")
            && args::boolean(a, "as_voice", false)?
            && args::boolean(a, "as_video_note", false)?),
        "A media file cannot be both a voice note and a video note"
    );
    let raw_caption = a["caption"].as_str().unwrap_or("");
    let (caption, formatting) =
        if let Some(raw) = a.get("caption_entities").filter(|v| !v.is_null()) {
            ensure!(
                a.get("parse_mode").is_none_or(|v| v.is_null()),
                "caption_entities and parse_mode cannot be combined"
            );
            (
                raw_caption.to_owned(),
                build_entities(api, raw_caption, raw).await?,
            )
        } else {
            crate::backend::parse_text(raw_caption, a["parse_mode"].as_str())?
        };
    ensure!(
        caption.encode_utf16().count() <= 1024,
        "Caption exceeds 1024 UTF-16 units"
    );
    let mut paths: Vec<(PathBuf, String)> = vec![];
    for (index, raw) in values.iter().enumerate() {
        let path = state.resolve_file(
            Path::new(raw.as_str().context("file_path must be a path string")?),
            FileAccess::Read,
        )?;
        ensure_extension_allowed(name, &path)?;
        ensure_size_within_limit(name, &path)?;
        let explicit = match a.get("kind").filter(|v| !v.is_null()).and_then(|value| {
            value
                .as_array()
                .map(|list| list.get(index))
                .unwrap_or(Some(value))
        }) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => bail!("kind must be a string or array of strings"),
        };
        let force_document = matches!(name, "edit_message_media" | "send_file")
            && args::boolean(a, "force_document", false)?;
        let kind = if force_document {
            "document".to_owned()
        } else {
            match name {
                "send_voice" => "voice_note".to_owned(),
                "send_sticker" => "sticker".to_owned(),
                "send_disappearing_media" | "send_file" if args::boolean(a, "as_voice", false)? => {
                    "voice_note".to_owned()
                }
                "send_disappearing_media" | "send_file"
                    if args::boolean(a, "as_video_note", false)? =>
                {
                    "video_note".to_owned()
                }
                _ => explicit
                    .map(str::to_owned)
                    .unwrap_or_else(|| infer_kind(&path)),
            }
        };
        validate_kind(&path, &kind, if index == 0 { &caption } else { "" })?;
        if album {
            ensure!(
                !matches!(
                    kind.as_str(),
                    "voice_note" | "video_note" | "sticker" | "animation"
                ),
                "This media kind cannot be sent in an album"
            );
        }
        paths.push((path, kind));
    }
    if let Some(kinds) = a["kind"].as_array() {
        ensure!(
            kinds.len() == paths.len(),
            "The kind array must match the file array length"
        );
    }
    if album {
        let group = |kind: &str| {
            if matches!(kind, "photo" | "video") {
                0
            } else if kind == "audio" {
                1
            } else {
                2
            }
        };
        ensure!(
            paths
                .iter()
                .all(|(_, kind)| group(kind) == group(&paths[0].1)),
            "An album cannot mix audio or documents with photos and videos"
        );
    }
    let ttl = if name == "send_disappearing_media" {
        let seconds = args::integer(a, "seconds", 0)?;
        ensure!(
            seconds == 0 || (1..=60).contains(&seconds),
            "seconds must be 0 (view once) or 1 to 60"
        );
        Some(if seconds == 0 { 2147483647 } else { seconds })
    } else {
        None
    };
    if ttl.is_some() {
        ensure!(
            paths.iter().all(|(_, kind)| matches!(
                kind.as_str(),
                "photo" | "video" | "voice_note" | "video_note"
            )),
            "Disappearing media must be a photo, video, voice note or video note"
        );
    }
    let display_name = a
        .get("file_name")
        .filter(|v| !v.is_null())
        .map(|v| -> Result<&str> {
            ensure!(
                name == "send_file" && paths.len() == 1,
                "file_name requires one file in send_file"
            );
            let name = v.as_str().context("file_name must be a string")?;
            let stem = name
                .split('.')
                .next()
                .unwrap_or(name)
                .trim()
                .to_ascii_uppercase();
            let reserved = matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.as_bytes()[3].is_ascii_digit());
            let bidi_unsafe = name.chars().any(|c| {
                matches!(
                    c,
                    '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
                )
            });
            ensure!(
                !name.trim().is_empty()
                    && name.len() <= 255
                    && name != "."
                    && !name.contains("..")
                    && !name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
                    && !name.ends_with(['.', ' '])
                    && !name.chars().any(char::is_control)
                    && !bidi_unsafe
                    && !reserved,
                "file_name must be a safe basename"
            );
            Ok(name)
        })
        .transpose()?;
    let custom_thumb = if let Some(raw_thumb) = a
        .get("thumbnail_path")
        .filter(|v| !v.is_null())
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let resolved_thumb = state.resolve_file(Path::new(raw_thumb), FileAccess::Read)?;
        Some(crate::media_prep::prepare_custom_thumbnail(
            &resolved_thumb,
            false,
        )?)
    } else {
        None
    };
    let p = args::peer(api, a, "chat_id").await?;
    let prevalidated_schedule = if matches!(name, "send_file" | "send_album") {
        let (when, when_online) = schedule_or_when_online(a, "when")?;
        let repeat_period = repeat(a)?;
        validate_when_online(&p, when_online, repeat_period)?;
        Some((when, repeat_period))
    } else {
        None
    };
    let kinds: Vec<_> = paths.iter().map(|(_, kind)| kind.clone()).collect();
    let mut media = vec![];
    for (path, kind) in paths {
        media.push(
            uploaded_with_name(api, &path, &kind, ttl, display_name, custom_thumb.as_ref()).await?,
        );
    }
    if name == "edit_message_media" {
        let mid = id(a, "message_id")?;
        let mut req = json!({"peer":p,"id":mid,"media":media.remove(0)});
        if a.get("caption").is_none_or(|v| v.is_null()) {
            let current = fetch(api, &p, mid).await?;
            req["message"] = current["message"].clone();
            req["entities"] = json!(
                build_entities(
                    api,
                    current["message"].as_str().unwrap_or(""),
                    current
                        .get("entities")
                        .filter(|value| !value.is_null())
                        .unwrap_or(&json!([]))
                )
                .await?
            );
        } else {
            req["message"] = json!(caption);
            req["entities"] = json!(formatting);
        }
        return api.invoke("messages.editMessage", req).await;
    }
    let mut req = json!({"peer":p});
    if let Some(reply) = reply(a, None)? {
        req["reply_to"] = reply;
    }
    if let Some(send_as) = a.get("send_as").filter(|v| !v.is_null()) {
        req["send_as"] = api.resolve_peer(send_as).await?;
    }
    if let Some((when, repeat_period)) = prevalidated_schedule {
        crate::tools::messaging::paid::apply_allow_paid_stars(&mut req, a)?;
        if let Some(when) = when {
            req["schedule_date"] = json!(when);
        }
        if let Some(repeat_period) = repeat_period {
            req["schedule_repeat_period"] = json!(repeat_period);
        }
    }
    let group = |kind: &str| match kind {
        "photo" | "video" => Some(0),
        "audio" => Some(1),
        "document" => Some(2),
        _ => None,
    };
    let mut completed = vec![];
    let mut index = 0;
    while index < media.len() {
        let start = index;
        index += 1;
        if let Some(kind) = group(&kinds[start]) {
            while index < media.len() && group(&kinds[index]) == Some(kind) {
                index += 1;
            }
        }
        let mut request = req.clone();
        let outcome: Result<Value> = async {
            if album || index - start > 1 {
                let mut singles = vec![];
                for (offset, item) in media[start..index].iter().enumerate() {
                    let uploaded = api.invoke("messages.uploadMedia", json!({"peer":p,"media":item})).await?;
                    let item = if let Some(photo) = uploaded.get("photo") {
                        json!({"_":"inputMediaPhoto","id":{"_":"inputPhoto","id":photo["id"],"access_hash":photo["access_hash"],"file_reference":photo["file_reference"]}})
                    } else {
                        let document = &uploaded["document"];
                        ensure!(!document.is_null(), "Telegram omitted uploaded media references");
                        json!({"_":"inputMediaDocument","id":{"_":"inputDocument","id":document["id"],"access_hash":document["access_hash"],"file_reference":document["file_reference"]}})
                    };
                    singles.push(json!({"_":"inputSingleMedia","media":item,"random_id":args::random_id(),"message":if start+offset==0{caption.as_str()}else{""},"entities":if start+offset==0{formatting.clone()}else{vec![]}}));
                }
                request["multi_media"] = json!(singles);
                api.invoke("messages.sendMultiMedia", request).await
            } else {
                request["media"] = media[start].clone();
                request["message"] = json!(if start == 0 { caption.as_str() } else { "" });
                request["entities"] = json!(if start == 0 { formatting.clone() } else { vec![] });
                let random_id = args::random_id();
                request["random_id"] = random_id.clone();
                let response = api.invoke("messages.sendMedia", request).await?;
                Ok(if name == "send_voice" { with_sent_message_id(response, &random_id) } else { response })
            }
        }.await;
        match outcome {
            Ok(value) => completed.push(value),
            Err(error) if completed.is_empty() => {
                return Err(format_schedule_error(
                    crate::tools::messaging::paid::format_paid_send_error(error),
                ));
            }
            Err(_) => {
                return Ok(
                    json!({"partial":true,"completed":completed,"failed_file_index":start,"outcome":"The current group may have an unknown send outcome; earlier groups completed. Do not retry the entire request."}),
                );
            }
        }
    }
    Ok(if completed.len() == 1 {
        completed.remove(0)
    } else {
        json!({"results":completed})
    })
}
