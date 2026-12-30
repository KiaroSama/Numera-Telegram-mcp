use super::*;

#[test]
fn protected_disappearing_and_nonvideo_media_are_rejected() {
    let mut message = json!({"media":{"document":{"attributes":[{"_":"documentAttributeVideo"}]}}});
    assert!(validate_media(&message).is_ok());
    message["noforwards"] = json!(true);
    assert!(
        validate_media(&message)
            .unwrap_err()
            .to_string()
            .contains("protected")
    );
    message["noforwards"] = json!(false);
    message["media"]["ttl_seconds"] = json!(1);
    assert!(
        validate_media(&message)
            .unwrap_err()
            .to_string()
            .contains("disappearing")
    );
    assert!(validate_media(&json!({"media":{"document":{"attributes":[]}}})).is_err());
}

#[test]
fn video_window_returns_bounded_frame_positions_and_validates_numbers() {
    assert_eq!(
        seconds(&json!({"start":1.25}), "start").unwrap(),
        Some(1.25)
    );
    assert!(seconds(&json!({"start":-1}), "start").is_err());
    assert!(seconds(&json!({"start":"1"}), "start").is_err());
    assert_eq!(
        emoji_previews::frame_times(2.0, 6.0, 3),
        vec![2.0, 4.0, 6.0]
    );
    assert_eq!(emoji_previews::frame_times(2.0, 6.0, 1), vec![2.0]);
}

#[tokio::test]
async fn video_decodes_one_silent_download_and_removes_private_work_files() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct VideoApi {
        bytes: Vec<u8>,
        downloads: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl Telegram for VideoApi {
        async fn resolve_peer(&self, _: &Value) -> Result<Value> {
            Ok(json!({"_":"inputPeerUser","user_id":"7","access_hash":"9"}))
        }
        async fn invoke(&self, name: &str, _: Value) -> Result<Value> {
            assert_eq!(name, "messages.getMessages");
            Ok(
                json!({"messages":[{"_":"message","id":8,"peer_id":{"_":"peerUser","user_id":"7"},
                "media":{"document":{"_":"document","id":"6","access_hash":"9","file_reference":[],"dc_id":2,
                "size":self.bytes.len().to_string(),"attributes":[{"_":"documentAttributeVideo"}]}}}]}),
            )
        }
        async fn download(&self, _: Value, destination: &Path, max: u64) -> Result<Value> {
            self.downloads.fetch_add(1, Ordering::Relaxed);
            assert!(self.bytes.len() as u64 <= max);
            tokio::fs::write(destination, &self.bytes).await?;
            Ok(Value::Null)
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("fixture.mp4");
    let state = State::at(temp.path().join("state"), vec![temp.path().to_owned()]).unwrap();
    // Fixture encoding has its own bounded startup budget: instrumented native
    // ARM64 runners can take longer than eight seconds to start FFmpeg.
    // The real decoder's production limits and assertions below remain intact.
    let (mut child, _tree) = crate::tools::visual::capture::containment::spawn(
        decoder()
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=64x64:r=10:d=0.4",
                "-c:v",
                "mpeg4",
                "-threads",
                "1",
            ])
            .arg(&fixture)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true),
    )
    .unwrap();
    let status = match tokio::time::timeout(Duration::from_secs(60), child.wait()).await {
        Ok(result) => result.expect("FFmpeg fixture process could not be reaped"),
        Err(_) => {
            tokio::time::timeout(Duration::from_secs(5), child.kill())
                .await
                .expect("FFmpeg fixture cleanup exceeded its budget")
                .expect("FFmpeg fixture process could not be killed and reaped");
            panic!("FFmpeg fixture encoding exceeded its 60-second setup budget");
        }
    };
    assert!(status.success());
    let api = VideoApi {
        bytes: std::fs::read(&fixture).unwrap(),
        downloads: AtomicUsize::new(0),
    };
    let result = view_in(
        &api,
        &state,
        &json!({"chat_id":7,"message_id":8,"max_frames":2}),
    )
    .await
    .unwrap();
    assert_eq!(result["transcript"]["status"], "no_audio");
    assert_eq!(result["sampling"], "even_intervals");
    assert_eq!(result["frame_count"], 2);
    assert_eq!(result["content"][1]["mimeType"], "image/png");
    assert_eq!(api.downloads.load(Ordering::Relaxed), 1);
    assert!(
        !std::fs::read_dir(temp.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with(".telegram-video-"))
    );
}

#[test]
fn selects_scene_timestamps_and_validates_video_dimensions_and_limits() {
    let log = "\
[Parsed_showinfo_2 @ 0x0] n:0 pts:1 pts_time:0.5 pos:1\n\
[Parsed_showinfo_2 @ 0x0] n:1 pts:2 pts_time:1.5 pos:2\n\
[Parsed_showinfo_2 @ 0x0] n:2 pts:3 pts_time:2.5 pos:3\n\
[Parsed_showinfo_2 @ 0x0] n:3 pts:4 pts_time:12.0 pos:4\n\
noise line\n";
    let picked = select_scenes(log, 1.0, 6.0, 3);
    assert_eq!(picked, vec![1.0, 1.5, 2.5]);
    assert!(select_scenes("no scenes", 0.0, 5.0, 3).is_empty());

    let ok_probe = VideoProbe {
        width: 1920,
        height: 1080,
        duration: Some(10.0),
        rate: None,
        audio: true,
    };
    assert!(validate_dimensions(&ok_probe).is_ok());
    let huge_probe = VideoProbe {
        width: 10000,
        height: 10000,
        duration: Some(1.0),
        rate: None,
        audio: false,
    };
    assert!(validate_dimensions(&huge_probe).is_err());
    let zero_probe = VideoProbe {
        width: 0,
        height: 480,
        duration: None,
        rate: None,
        audio: false,
    };
    assert!(validate_dimensions(&zero_probe).is_err());
    assert!(byte_limit().unwrap() >= MIB);
}
