use super::*;

pub fn parse_text(text: &str, mode: Option<&str>) -> Result<(String, Vec<Value>)> {
    let (text, entities) = match mode.unwrap_or("plain").to_ascii_lowercase().as_str() {
        "plain" | "none" | "" => (text.to_owned(), Vec::new()),
        "markdown" | "md" => grammers_client::parsers::parse_markdown_message(text),
        "html" => {
            let rewritten = crate::text_fidelity::rewrite_tg_emoji_tags(text)?;
            let (plain, mut parsed) = grammers_client::parsers::parse_html_message(&rewritten);
            for entity in &mut parsed {
                if let grammers_tl_types::enums::MessageEntity::TextUrl(link) = entity
                    && let Some(id_str) = link
                        .url
                        .strip_prefix(crate::text_fidelity::CUSTOM_EMOJI_LINK_PREFIX)
                    && let Ok(document_id) = id_str.parse::<i64>()
                    && document_id > 0
                {
                    *entity = grammers_tl_types::types::MessageEntityCustomEmoji {
                        offset: link.offset,
                        length: link.length,
                        document_id,
                    }
                    .into();
                }
            }
            (plain, parsed)
        }
        _ => bail!("parse_mode must be plain, markdown or html"),
    };
    Ok((
        text,
        entities
            .into_iter()
            .map(|entity| Schema::global().decode("MessageEntity", &entity.to_bytes()))
            .collect::<Result<_>>()?,
    ))
}
pub async fn login(label: &str) -> Result<()> {
    login_transaction(label, Path::new(".env"), None, None, None).await?;
    Ok(())
}
pub async fn login_transaction(
    label: &str,
    env_file: &Path,
    replace_key: Option<&str>,
    expected_config_digest: Option<&str>,
    expected_user_id: Option<i64>,
) -> Result<Value> {
    login_transaction_with_options(
        label,
        env_file,
        replace_key,
        expected_config_digest,
        expected_user_id,
        false,
    )
    .await
}

pub async fn login_transaction_with_options(
    label: &str,
    env_file: &Path,
    replace_key: Option<&str>,
    expected_config_digest: Option<&str>,
    expected_user_id: Option<i64>,
    no_echo: bool,
) -> Result<Value> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        bail!("Login requires a genuine interactive terminal");
    }
    let transaction = crate::account_manager::begin_login(
        State::global()?,
        label,
        env_file,
        replace_key,
        expected_config_digest,
        expected_user_id,
    )?;
    let snapshot = crate::account_manager::read_config(env_file)?;
    let hash = snapshot
        .values
        .get("TELEGRAM_API_HASH")
        .context("TELEGRAM_API_HASH is required; obtain it from my.telegram.org/apps")?;
    let native = Native::open_snapshot(
        State::global()?,
        transaction.stage_label(),
        label,
        &snapshot,
        true,
    )
    .await?;
    let phone = prompt("Phone number (international format): ")?;
    native.0.session.check_health()?;
    let token = native
        .0
        .client
        .request_login_code(&phone, hash)
        .await
        .context("Could not request login code")?;
    let password_token = retry_auth(
        async || {
            let code = if no_echo {
                rpassword::prompt_password("Telegram login code: ")?
            } else {
                prompt("Telegram login code: ")?
            };
            if code.is_empty() {
                eprintln!("No code entered; nothing was submitted.");
                return Ok(None);
            }
            native.0.session.check_health()?;
            match native.0.client.sign_in(&token, &code).await {
                Ok(_) => Ok(Some(None)),
                Err(SignInError::PasswordRequired(token)) => Ok(Some(Some(token))),
                Err(SignInError::InvalidCode) => {
                    eprintln!("Telegram rejected that code. Check the newest message and try again.");
                    Ok(None)
                }
                Err(SignInError::SignUpRequired) => {
                    bail!("Create the account in an official Telegram client before logging in here")
                }
                Err(_) => bail!("Telegram sign-in could not be completed; no session was saved"),
            }
        },
        "Telegram login was not accepted after three attempts; start a new login if the code expired",
    )
    .await?;
    if password_token.is_some() {
        let mut challenge = password_token;
        retry_auth(
            async || {
                let password = rpassword::prompt_password("Two-step verification password: ")?;
                if password.is_empty() {
                    eprintln!("No password entered; nothing was submitted.");
                    return Ok(None);
                }
                native.0.session.check_health()?;
                let token = challenge
                    .take()
                    .context("Two-step verification challenge is missing")?;
                match native.0.client.check_password(token, password).await {
                    Ok(_) => Ok(Some(())),
                    Err(SignInError::InvalidPassword(token)) => {
                        challenge = Some(token);
                        eprintln!("Telegram rejected that password. Try again.");
                        Ok(None)
                    }
                    Err(_) => bail!("Telegram two-step verification could not be completed"),
                }
            },
            "Telegram two-step verification was not accepted after three attempts",
        )
        .await?;
    }
    native.0.session.check_health()?;
    anyhow::ensure!(
        native
            .0
            .client
            .is_authorized()
            .await
            .context("Could not verify Telegram authorization")?,
        "Telegram has not authorized this session; nothing was saved"
    );
    let id = native
        .0
        .client
        .get_me()
        .await
        .context("Could not verify the authorized account identity")?
        .id()
        .bare_id_unchecked();
    native.shutdown().await?;
    let result = transaction.commit(id)?;
    eprintln!("Account authorized; the native session was saved privately");
    Ok(result)
}
pub async fn login_bot_transaction(
    label: &str,
    env_file: &Path,
    replace_key: Option<&str>,
    expected_config_digest: Option<&str>,
    expected_user_id: Option<i64>,
) -> Result<Value> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        bail!("Bot login requires a genuine interactive terminal");
    }
    let transaction = crate::account_manager::begin_login(
        State::global()?,
        label,
        env_file,
        replace_key,
        expected_config_digest,
        expected_user_id,
    )?;
    let snapshot = crate::account_manager::read_config(env_file)?;
    let hash = snapshot
        .values
        .get("TELEGRAM_API_HASH")
        .context("TELEGRAM_API_HASH is required; obtain it from my.telegram.org/apps")?;
    let native = Native::open_snapshot(
        State::global()?,
        transaction.stage_label(),
        label,
        &snapshot,
        true,
    )
    .await?;
    let bot_token = rpassword::prompt_password("Telegram bot token (hidden): ")?;
    anyhow::ensure!(!bot_token.trim().is_empty(), "Bot token must not be empty");
    native.0.session.check_health()?;
    native
        .0
        .client
        .bot_sign_in(bot_token.trim(), hash)
        .await
        .map_err(|_| {
            anyhow::anyhow!("Telegram bot sign-in could not be completed; no session was saved")
        })?;
    let id = native
        .0
        .client
        .get_me()
        .await
        .context("Could not verify the authorized bot identity")?
        .id()
        .bare_id_unchecked();
    native.shutdown().await?;
    let result = transaction.commit(id)?;
    eprintln!("Bot account authorized; the native session was saved privately");
    Ok(result)
}

pub(super) async fn retry_auth<T>(
    mut attempt: impl AsyncFnMut() -> Result<Option<T>>,
    exhausted: &str,
) -> Result<T> {
    for _ in 0..3 {
        if let Some(result) = attempt().await? {
            return Ok(result);
        }
    }
    bail!("{exhausted}")
}

pub(super) fn log_transport_error(error: &InvocationError) {
    match error {
        InvocationError::Rpc(_) => tracing::warn!("Telegram RPC request failed"),
        InvocationError::Io(_) => tracing::warn!("Telegram transport I/O failed"),
        InvocationError::Transport(_) => tracing::warn!("Telegram transport protocol failed"),
        InvocationError::Deserialize(_) => {
            tracing::warn!("Telegram response deserialization failed")
        }
        InvocationError::Session(_) => tracing::warn!("Telegram session state failed"),
        InvocationError::Authentication(_) => {
            tracing::warn!("Telegram transport authentication failed")
        }
        InvocationError::Dropped(_) => tracing::warn!("Telegram transport sender pool dropped"),
        InvocationError::InvalidDc => tracing::warn!("Telegram transport datacenter is invalid"),
    }
}

fn prompt(message: &str) -> Result<String> {
    eprint!("{message}");
    std::io::stderr().flush()?;
    let mut value = String::new();
    if std::io::stdin().read_line(&mut value)? == 0 {
        bail!("Login input closed; no session was saved");
    }
    Ok(value.trim().to_owned())
}

#[cfg(test)]
mod parse_text_tests {
    use super::parse_text;

    #[test]
    fn parse_text_converts_tg_emoji_in_html_and_skips_code_blocks() {
        let html = "<b>Hi</b> <tg-emoji emoji-id=\"5368324170671202286\">\u{1F525}</tg-emoji> <code>&lt;tg-emoji emoji-id=\"123\"&gt;x&lt;/tg-emoji&gt;</code>";
        let (text, entities) = parse_text(html, Some("html")).unwrap();
        assert!(text.starts_with("Hi \u{1F525} "));
        let has_bold = entities
            .iter()
            .any(|e| e["_"].as_str() == Some("messageEntityBold"));
        let custom: Vec<_> = entities
            .iter()
            .filter(|e| e["_"].as_str() == Some("messageEntityCustomEmoji"))
            .map(|e| {
                (
                    e["document_id"]
                        .as_str()
                        .and_then(|s| s.parse::<i64>().ok())
                        .or_else(|| e["document_id"].as_i64()),
                    e["offset"].as_i64(),
                    e["length"].as_i64(),
                )
            })
            .collect();
        assert!(has_bold);
        assert_eq!(custom, vec![(Some(5368324170671202286), Some(3), Some(2))]);
    }
}
