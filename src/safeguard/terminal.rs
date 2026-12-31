use super::{request_fingerprint, unix_seconds};
use crate::state::State;
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::io::{IsTerminal, Write};
use std::sync::Arc;

/// This entry point belongs only to the standalone owner CLI, never to MCP tools.
pub fn approve_from_terminal(state: Arc<State>, fingerprint: &str) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        bail!("Approval requires an interactive owner terminal; piped input is refused");
    }
    if fingerprint.len() != 64 || !fingerprint.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("Invalid approval request fingerprint");
    }
    let requests = state.read_json("approval-pending.json", json!({}))?;
    let request = requests
        .get(fingerprint)
        .context("Approval request does not exist")?;
    if request["expires"].as_u64().unwrap_or(0) < unix_seconds() {
        bail!("Approval request expired; request the operation again");
    }
    let tool = request["tool"]
        .as_str()
        .context("Invalid pending approval request")?;
    if request_fingerprint(tool, &request["arguments"])? != fingerprint {
        bail!("Approval request fingerprint does not match its contents");
    }
    let seals = super::sealed::SealedStore::new(Arc::clone(&state));
    let display = super::approval_details::prompt_summary(&seals.redact_value(request));
    let allow_always = !request["reasons"].as_array().is_some_and(|reasons| {
        reasons.iter().any(|reason| {
            matches!(
                reason.as_str(),
                Some("paid_stars_spend" | "outside_project_folder")
            )
        })
    });
    eprintln!("Review this operation:\n{display}");
    if allow_always {
        eprint!(
            "Type APPROVE for this request once, ALWAYS for this tool/chat/account, or anything else to deny: "
        );
    } else {
        eprint!("Type APPROVE for this request once, or anything else to deny: ");
    }
    std::io::stderr().flush()?;
    let mut reply = String::new();
    std::io::stdin().read_line(&mut reply)?;
    let trimmed = reply.trim();
    if trimmed != "APPROVE" && !(allow_always && trimmed == "ALWAYS") {
        remove_pending(&state, fingerprint)?;
        bail!("Approval denied; no grant was written");
    }
    let always = allow_always && trimmed == "ALWAYS";
    accept(&state, fingerprint, always, false)?;
    if always {
        eprintln!("Always approval saved for this tool, chat and account. Retry the operation.");
    } else {
        eprintln!("Approved once. Retry the exact operation within 60 seconds.");
    }
    Ok(())
}

pub(super) fn outcome(
    state: &State,
    fingerprint: &str,
    tool: &str,
    args: &serde_json::Value,
    allow_always: bool,
) -> Result<super::channels::ChannelOutcome> {
    use super::channels::ChannelOutcome;
    Ok(
        if has_grant(state, fingerprint, tool, args, allow_always)? {
            ChannelOutcome::ApprovedOnce
        } else {
            ChannelOutcome::Unsupported
        },
    )
}

pub(super) fn remove_pending(state: &State, fingerprint: &str) -> Result<()> {
    state.update_json("approval-pending.json", json!({}), |rows| {
        rows.as_object_mut()
            .context("Approval request record is invalid")?
            .remove(fingerprint);
        Ok(())
    })
}

pub(super) fn has_grant(
    state: &State,
    fingerprint: &str,
    tool: &str,
    args: &serde_json::Value,
    allow_always: bool,
) -> Result<bool> {
    if allow_always
        && super::chat_target(args).is_some_and(|chat| {
            state.approval_is_granted(args["account"].as_str().unwrap_or("default"), tool, chat)
        })
    {
        return Ok(true);
    }
    let grants = state.read_json("approval-grants.json", json!({}))?;
    Ok(grants[fingerprint]["expires"]
        .as_u64()
        .is_some_and(|expiry| expiry >= unix_seconds()))
}

pub(super) fn accept_bot(state: &State, fingerprint: &str, always: bool) -> Result<()> {
    accept(state, fingerprint, always, true)
}

fn accept(state: &State, fingerprint: &str, always: bool, remove_request: bool) -> Result<()> {
    let _lock = state.state_lock()?;
    let mut requests = state.read_json_unlocked("approval-pending.json", json!({}))?;
    let pending = requests
        .as_object_mut()
        .context("Approval request record is invalid")?;
    let request = pending
        .get(fingerprint)
        .context("Approval request is no longer pending")?;
    let now = unix_seconds();
    if request["expires"]
        .as_u64()
        .is_none_or(|expiry| expiry < now)
    {
        bail!("Approval request expired while being reviewed");
    }
    let tool = request["tool"]
        .as_str()
        .context("Invalid pending approval request")?;
    let args = &request["arguments"];
    if request_fingerprint(tool, args)? != fingerprint {
        bail!("Approval request fingerprint does not match its contents");
    }
    let (file, grants) = if always {
        let allow_always = !request["reasons"].as_array().is_some_and(|reasons| {
            reasons.iter().any(|reason| {
                matches!(
                    reason.as_str(),
                    Some("paid_stars_spend" | "outside_project_folder")
                )
            })
        });
        anyhow::ensure!(
            allow_always,
            "Permanent approvals are not permitted for paid_stars_spend or outside_project_folder requests"
        );
        let chat = super::chat_target(args).context("Always approval requires a specific chat")?;
        let account = args["account"].as_str().unwrap_or("default");
        let file = "always-approvals.json";
        let mut grants = state.read_json_unlocked(file, json!({"grants":[],"folders":[]}))?;
        crate::state::insert_approval(&mut grants, account, tool, chat)?;
        (file, grants)
    } else {
        let file = "approval-grants.json";
        let mut grants = state.read_json_unlocked(file, json!({}))?;
        grants
            .as_object_mut()
            .context("Approval grant record is invalid")?
            .insert(fingerprint.to_owned(), json!({"expires":now+60}));
        (file, grants)
    };
    if remove_request {
        // Remove the pending request first so an incomplete write fails closed.
        pending.remove(fingerprint);
        state.write_json_unlocked("approval-pending.json", &requests)?;
    }
    state.write_json_unlocked(file, &grants)
}

/// Ensures both stdin and stderr are attached to a genuine human terminal.
pub fn require_human_terminal(stdin_tty: bool, stderr_tty: bool) -> Result<()> {
    if !stdin_tty || !stderr_tty {
        bail!("Safeguard terminal commands require a genuine interactive terminal");
    }
    Ok(())
}

/// Returns pending approval counts without revealing sealed approval codes.
pub fn pending_summary(state: &State) -> Result<serde_json::Value> {
    let pending = state.read_json("approval-pending.json", json!({}))?;
    let count = pending.as_object().map_or(0, serde_json::Map::len);
    Ok(json!({ "pending_count": count }))
}

/// Returns saved always-allow and one-time grant counts without revealing secret paths.
pub fn grants_summary(state: &State) -> Result<serde_json::Value> {
    let always = state.read_json("always-approvals.json", json!({"grants":[],"folders":[]}))?;
    let always_count = always
        .get("grants")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let folder_grants = state.read_json("folder-grants.json", json!({"folders":[]}))?;
    let folder_grants_count = folder_grants
        .get("folders")
        .and_then(serde_json::Value::as_array)
        .map_or(0, |rows| {
            rows.iter()
                .filter(|row| row.get("request_id").is_none_or(serde_json::Value::is_null))
                .count()
        });
    let folder_count = always
        .get("folders")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len)
        + folder_grants_count;
    let once = state.read_json("approval-grants.json", json!({}))?;
    let once_count = once.as_object().map_or(0, serde_json::Map::len);
    Ok(json!({
        "always_grants": always_count,
        "folder_grants": folder_count,
        "once_grants": once_count,
    }))
}

/// Runs one interactive Safeguard maintenance subcommand (`pending`, `grants`, `revoke`, `bypass`).
pub fn run_terminal_command(action: &str) -> Result<()> {
    require_human_terminal(
        std::io::stdin().is_terminal(),
        std::io::stderr().is_terminal(),
    )?;
    let state = Arc::new(State::from_environment()?);
    match action {
        "pending" => println!(
            "{}",
            serde_json::to_string_pretty(&pending_summary(&state)?)?
        ),
        "grants" => println!(
            "{}",
            serde_json::to_string_pretty(&grants_summary(&state)?)?
        ),
        "revoke" | "bypass" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "action": action,
                    "status": "interactive_confirmation_required",
                    "note": "Use `approve <fingerprint>` for single requests or manage grants through the owner approval bot."
                }))?
            );
        }
        other => bail!(
            "Unknown safeguard command `{other}`; expected pending, grants, revoke, or bypass"
        ),
    }
    Ok(())
}

#[cfg(test)]
mod terminal_cli_tests {
    use super::*;

    #[test]
    fn rejects_non_tty_safeguard_cli_invocation() {
        assert!(require_human_terminal(false, false).is_err());
        assert!(require_human_terminal(true, false).is_err());
        assert!(require_human_terminal(false, true).is_err());
        assert!(require_human_terminal(true, true).is_ok());
    }

    #[test]
    fn summaries_report_counts_without_leaking_sealed_codes() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::at(dir.path().to_owned(), vec![]).unwrap();
        state
            .write_json(
                "approval-pending.json",
                &json!({"fp1": {"code": "SECRET123"}}),
            )
            .unwrap();
        state
            .write_json(
                "always-approvals.json",
                &json!({"grants": [{"tool": "x"}], "folders": ["/tmp"]}),
            )
            .unwrap();
        state
            .write_json("approval-grants.json", &json!({"fp2": {"expires": 1}}))
            .unwrap();
        let p = pending_summary(&state).unwrap();
        assert_eq!(p["pending_count"], 1);
        assert!(!p.to_string().contains("SECRET123"));
        let g = grants_summary(&state).unwrap();
        assert_eq!(g["always_grants"], 1);
        assert_eq!(g["folder_grants"], 1);
        assert_eq!(g["once_grants"], 1);
    }

    #[test]
    fn accepts_once_and_always_grants_and_rejects_expired_or_disallowed_requests() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::at(dir.path().to_owned(), vec![]).unwrap();
        let now = unix_seconds();

        let args1 = json!({"account": "main", "chat_id": 42, "text": "hi"});
        let fp1 = request_fingerprint("send_message", &args1).unwrap();
        state
            .write_json(
                "approval-pending.json",
                &json!({
                    &fp1: {
                        "tool": "send_message",
                        "arguments": args1,
                        "expires": now + 120,
                        "reasons": []
                    }
                }),
            )
            .unwrap();
        assert_eq!(
            outcome(&state, &fp1, "send_message", &args1, true).unwrap(),
            super::super::channels::ChannelOutcome::Unsupported
        );
        accept_bot(&state, &fp1, false).unwrap();
        assert!(has_grant(&state, &fp1, "send_message", &args1, true).unwrap());
        assert_eq!(
            outcome(&state, &fp1, "send_message", &args1, true).unwrap(),
            super::super::channels::ChannelOutcome::ApprovedOnce
        );

        let args2 = json!({"account": "main", "chat_id": 99, "text": "ok"});
        let fp2 = request_fingerprint("send_message", &args2).unwrap();
        state
            .write_json(
                "approval-pending.json",
                &json!({
                    &fp2: {
                        "tool": "send_message",
                        "arguments": args2,
                        "expires": now + 120,
                        "reasons": []
                    }
                }),
            )
            .unwrap();
        accept_bot(&state, &fp2, true).unwrap();
        assert!(has_grant(&state, &fp2, "send_message", &args2, true).unwrap());

        for blocked_reason in ["paid_stars_spend", "outside_project_folder"] {
            let args_b = json!({"account": "main", "chat_id": 77, "reason": blocked_reason});
            let fp_b = request_fingerprint("buy_paid_media", &args_b).unwrap();
            state
                .write_json(
                    "approval-pending.json",
                    &json!({
                        &fp_b: {
                            "tool": "buy_paid_media",
                            "arguments": args_b,
                            "expires": now + 120,
                            "reasons": [blocked_reason]
                        }
                    }),
                )
                .unwrap();
            assert!(accept_bot(&state, &fp_b, true).is_err());
            remove_pending(&state, &fp_b).unwrap();
        }

        let args_exp = json!({"account": "main", "chat_id": 12});
        let fp_exp = request_fingerprint("send_message", &args_exp).unwrap();
        state
            .write_json(
                "approval-pending.json",
                &json!({
                    &fp_exp: {
                        "tool": "send_message",
                        "arguments": args_exp,
                        "expires": now.saturating_sub(10),
                        "reasons": []
                    }
                }),
            )
            .unwrap();
        assert!(accept_bot(&state, &fp_exp, false).is_err());

        let args_bad = json!({"account": "main", "chat_id": 13});
        let fp_bad = request_fingerprint("send_message", &args_bad).unwrap();
        state
            .write_json(
                "approval-pending.json",
                &json!({
                    &fp_bad: {
                        "tool": "send_message",
                        "arguments": {"account": "main", "chat_id": 14},
                        "expires": now + 120,
                        "reasons": []
                    }
                }),
            )
            .unwrap();
        assert!(accept_bot(&state, &fp_bad, false).is_err());
    }
}
