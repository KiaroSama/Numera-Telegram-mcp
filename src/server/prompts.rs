//! Static read-only MCP prompts embedding the 10 canonical operator skills.

use rmcp::ErrorData as McpError;
use rmcp::model::{
    GetPromptRequestParams, GetPromptResponse, GetPromptResult, ListPromptsResult, Prompt,
    PromptArgument, PromptMessage, Role,
};

struct EmbeddedPrompt {
    name: &'static str,
    description: &'static str,
    raw: &'static str,
}

const PROMPTS: &[EmbeddedPrompt] = &[
    EmbeddedPrompt {
        name: "bot-clone",
        description: "Clone or audit a Telegram bot workflow safely using native MCP tools.",
        raw: include_str!("../../skills/bot-clone/SKILL.md"),
    },
    EmbeddedPrompt {
        name: "draft-replies-without-sending",
        description: "Prepare tone-matched Telegram reply drafts for review without sending.",
        raw: include_str!("../../skills/draft-replies-without-sending/SKILL.md"),
    },
    EmbeddedPrompt {
        name: "search-chat-and-summarize-context",
        description: "Search Telegram history and summarize surrounding context with citations.",
        raw: include_str!("../../skills/search-chat-and-summarize-context/SKILL.md"),
    },
    EmbeddedPrompt {
        name: "summarize-latest-unread",
        description: "Summarize unread Telegram chats and topics without marking them read.",
        raw: include_str!("../../skills/summarize-latest-unread/SKILL.md"),
    },
    EmbeddedPrompt {
        name: "telegram-access-audit",
        description: "Audit account allowlists, blocklists, folders, and Safeguard policy.",
        raw: include_str!("../../skills/telegram-access-audit/SKILL.md"),
    },
    EmbeddedPrompt {
        name: "telegram-backup-restore",
        description: "Back up and verify Telegram chats, media, and secret-chat history.",
        raw: include_str!("../../skills/telegram-backup-restore/SKILL.md"),
    },
    EmbeddedPrompt {
        name: "telegram-bot-reconstruction",
        description: "Reconstruct a Telegram bot state machine and handler contract.",
        raw: include_str!("../../skills/telegram-bot-reconstruction/SKILL.md"),
    },
    EmbeddedPrompt {
        name: "telegram-chat-migration",
        description: "Migrate messages, albums, and topics between chats with strict ordering.",
        raw: include_str!("../../skills/telegram-chat-migration/SKILL.md"),
    },
    EmbeddedPrompt {
        name: "telegram-format-reconstruction",
        description: "Reconstruct Telegram formatting and custom emoji with UTF-16 fidelity.",
        raw: include_str!("../../skills/telegram-format-reconstruction/SKILL.md"),
    },
    EmbeddedPrompt {
        name: "triage-and-action-items",
        description: "Extract prioritized tasks, owners, and deadlines without changing chat state.",
        raw: include_str!("../../skills/triage-and-action-items/SKILL.md"),
    },
];

fn strip_frontmatter(raw: &str) -> &str {
    let trimmed = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"));
    let Some(rest) = trimmed else {
        return raw;
    };
    if let Some(pos) = rest.find("\n---\n") {
        rest[pos + 5..].trim_start()
    } else if let Some(pos) = rest.find("\n---\r\n") {
        rest[pos + 6..].trim_start()
    } else {
        raw
    }
}

pub(super) fn list_prompts() -> ListPromptsResult {
    let prompts = PROMPTS
        .iter()
        .map(|entry| {
            let mut prompt = Prompt::new(
                entry.name,
                Some(entry.description),
                Some(vec![
                    PromptArgument::new("account")
                        .with_description("Optional configured account label.")
                        .with_required(false),
                    PromptArgument::new("target_chat")
                        .with_description("Optional target chat ID or @username.")
                        .with_required(false),
                ]),
            );
            prompt.title = Some(entry.name.to_owned());
            prompt
        })
        .collect();
    ListPromptsResult::with_all_items(prompts)
}

pub(super) fn get_prompt(
    request: &GetPromptRequestParams,
) -> std::result::Result<GetPromptResponse, McpError> {
    let Some(entry) = PROMPTS.iter().find(|p| p.name == request.name) else {
        return Err(McpError::invalid_params(
            format!("Unknown prompt: {}", request.name),
            None,
        ));
    };
    let mut text = strip_frontmatter(entry.raw).to_owned();
    if let Some(args) = &request.arguments
        && !args.is_empty()
    {
        let mut context_lines = Vec::new();
        for key in ["account", "target_chat"] {
            if let Some(val) = args.get(key).and_then(|v| v.as_str()) {
                let cleaned = crate::sanitize::sanitize_name(Some(val), 128);
                context_lines.push(format!("{key}: {cleaned}"));
            }
        }
        if !context_lines.is_empty() {
            text.push_str("\n\n## Caller context\n");
            text.push_str(&context_lines.join("\n"));
        }
    }
    let result = GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
        .with_description(entry.description);
    Ok(result.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_all_six_operator_skill_prompts_and_strips_frontmatter() {
        let listed = list_prompts();
        assert_eq!(listed.prompts.len(), 10);
        for prompt in &listed.prompts {
            let resp = get_prompt(&GetPromptRequestParams::new(prompt.name.clone())).unwrap();
            match resp {
                GetPromptResponse::Complete(res) => assert!(!res.messages.is_empty()),
                _ => panic!("expected complete prompt response"),
            }
        }
        let body = strip_frontmatter("---\nname: x\n---\n\n# Heading\nBody");
        assert_eq!(body, "# Heading\nBody");
        assert_eq!(strip_frontmatter("---\r\nname: x\r\n---\r\nBody"), "Body");
        assert_eq!(strip_frontmatter("---\nname: x"), "---\nname: x");
        assert_eq!(strip_frontmatter("plain"), "plain");
        let mut args = serde_json::Map::new();
        args.insert("account".into(), serde_json::json!("main"));
        args.insert("target_chat".into(), serde_json::json!("@demo"));
        let with_ctx =
            get_prompt(&GetPromptRequestParams::new("bot-clone").with_arguments(args)).unwrap();
        match with_ctx {
            GetPromptResponse::Complete(res) => {
                let text = format!("{:?}", res.messages);
                assert!(text.contains("## Caller context"));
                assert!(text.contains("account: main"));
                assert!(text.contains("target_chat: @demo"));
            }
            _ => panic!("expected complete prompt response"),
        }
        assert!(get_prompt(&GetPromptRequestParams::new("missing")).is_err());
    }
}
