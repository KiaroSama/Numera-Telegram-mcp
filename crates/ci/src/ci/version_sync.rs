use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{fs, path::Path};

pub const MANIFESTS: &[&str] = &[
    "crates/ci/Cargo.toml",
    "package.json",
    "plugin.json",
    "gemini-extension.json",
    ".agents/plugins/marketplace.json",
    ".antigravity-plugin/plugin.json",
    ".claude-plugin/plugin.json",
    ".claude-plugin/marketplace.json",
    ".codex-plugin/plugin.json",
    ".copilot-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
    ".cursor-plugin/marketplace.json",
    ".devin-plugin/plugin.json",
    ".hermes-plugin/plugin.yaml",
    ".kimi-plugin/plugin.json",
    ".muse-plugin/plugin.json",
    ".muse-plugin/marketplace.json",
    "integrations/gemini/numera-telegram-mcp/gemini-extension.json",
];

fn cargo_version(cargo_toml: &str) -> Result<String> {
    let mut in_package = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package
            && let Some(rest) = trimmed.strip_prefix("version")
            && let Some(val) = rest.trim_start().strip_prefix('=')
        {
            let v = val.trim().trim_matches('"').trim();
            ensure!(!v.is_empty(), "Cargo.toml [package].version is empty");
            return Ok(v.to_owned());
        }
    }
    bail!("Could not find [package].version in Cargo.toml")
}

fn replace_json_version(value: &mut Value, target: &str) -> bool {
    let mut changed = false;
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get_mut("version")
                && let Some(old) = v.as_str()
                && old != target
            {
                *v = Value::String(target.to_owned());
                changed = true;
            }
            for child in map.values_mut() {
                changed |= replace_json_version(child, target);
            }
        }
        Value::Array(items) => {
            for item in items {
                changed |= replace_json_version(item, target);
            }
        }
        _ => {}
    }
    changed
}

fn update_yaml_version(raw: &str, target: &str) -> (String, bool) {
    let mut changed = false;
    let mut out = String::with_capacity(raw.len() + 8);
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("version:") {
            let trimmed = rest.trim();
            let quote = if trimmed.starts_with('"') && trimmed.ends_with('"') {
                "\""
            } else if trimmed.starts_with('\'') && trimmed.ends_with('\'') {
                "'"
            } else {
                ""
            };
            let current = trimmed.trim_matches(['"', '\'']);
            if current != target {
                changed = true;
                out.push_str(&format!("version: {quote}{target}{quote}\n"));
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    (out, changed)
}

fn update_cargo_version(raw: &str, target: &str) -> (String, bool) {
    let mut changed = false;
    let mut in_package = false;
    let mut out = String::with_capacity(raw.len() + 8);
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
        } else if in_package
            && let Some(rest) = trimmed.strip_prefix("version")
            && rest.trim_start().starts_with('=')
        {
            let desired = format!("version = \"{target}\"");
            if trimmed != desired {
                changed = true;
                out.push_str(&desired);
                out.push('\n');
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    (out, changed)
}

fn lock_package_version(lock: &str, name: &str) -> Result<String> {
    let needle = format!("name = \"{name}\"");
    for block in lock.split("[[package]]") {
        if block.lines().any(|line| line.trim() == needle)
            && let Some(ver) = block.lines().find_map(|line| {
                line.trim()
                    .strip_prefix("version = \"")
                    .and_then(|rest| rest.strip_suffix('"'))
            })
        {
            return Ok(ver.to_owned());
        }
    }
    bail!("Package {name} not found in Cargo.lock")
}

fn replace_markdown_badge(raw: &str, marker: &str, replacement: &str) -> (String, bool) {
    let mut changed = false;
    let mut out = String::with_capacity(raw.len() + 32);
    for line in raw.lines() {
        if line.contains(marker) && line.trim_start().starts_with("[![") {
            if line != replacement {
                changed = true;
                out.push_str(replacement);
            } else {
                out.push_str(line);
            }
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    (out, changed)
}

fn sync_readme_badges(
    root: &Path,
    check_only: bool,
    drifted: &mut Vec<&'static str>,
) -> Result<()> {
    let readme_path = root.join("README.md");
    let lock_path = root.join("Cargo.lock");
    let tl_path = root.join("resources/tl-schema.json");
    let cat_path = root.join("resources/tool-catalogue.json");
    if !(readme_path.exists() && lock_path.exists() && tl_path.exists() && cat_path.exists()) {
        return Ok(());
    }
    let lock = fs::read_to_string(&lock_path).context("Cannot read Cargo.lock")?;
    let grammers_ver = lock_package_version(&lock, "grammers-tl-types")?;
    let secret_ver = lock_package_version(&lock, "numera-grammers-secret-chat")?;
    let tl: Value = serde_json::from_str(&fs::read_to_string(&tl_path)?)
        .context("Invalid JSON in resources/tl-schema.json")?;
    let layer = tl
        .get("layer")
        .and_then(Value::as_u64)
        .context("Missing numeric layer in resources/tl-schema.json")?;
    let cat: Value = serde_json::from_str(&fs::read_to_string(&cat_path)?)
        .context("Invalid JSON in resources/tool-catalogue.json")?;
    let tool_count = cat
        .as_array()
        .or_else(|| cat.get("tools").and_then(Value::as_array))
        .context("Invalid tool list in resources/tool-catalogue.json")?
        .len();

    let mut readme = fs::read_to_string(&readme_path).context("Cannot read README.md")?;
    let mut changed = false;
    let specs = [
        (
            "https://img.shields.io/badge/tools-",
            format!(
                "[![{tool_count} native MCP tools](https://img.shields.io/badge/tools-{tool_count}%20native-7c3aed?style=flat-square)](docs/api-coverage.md)"
            ),
        ),
        (
            "https://img.shields.io/badge/grammers-",
            format!(
                "[![grammers {grammers_ver} layer {layer}](https://img.shields.io/badge/grammers-{grammers_ver}%20%7C%20layer%20{layer}-059669?style=flat-square)](https://codeberg.org/Lonami/grammers)"
            ),
        ),
        (
            "https://img.shields.io/badge/secret--chat-",
            format!(
                "[![Numera Grammers Secret Chat v{secret_ver}](https://img.shields.io/badge/secret--chat-v{secret_ver}-d97706?style=flat-square)](https://github.com/KiaroSama/Numera-Grammers-Secret-Chat/releases/tag/v{secret_ver})"
            ),
        ),
    ];
    for (marker, replacement) in specs {
        ensure!(
            readme.contains(marker),
            "README.md missing required badge marker: {marker}"
        );
        let (updated, c) = replace_markdown_badge(&readme, marker, &replacement);
        if c {
            readme = updated;
            changed = true;
        }
    }
    if changed {
        if check_only {
            drifted.push("README.md");
        } else {
            fs::write(&readme_path, readme.as_bytes()).context("Failed writing README.md")?;
            println!(
                "synced README.md badges -> tools={tool_count}, grammers={grammers_ver}/L{layer}, secret-chat=v{secret_ver}"
            );
        }
    }
    Ok(())
}

pub fn run(check_only: bool) -> Result<()> {
    let root = super::evidence::workspace_root();
    run_in(&root, check_only)
}

pub fn run_in(root: &Path, check_only: bool) -> Result<()> {
    let cargo =
        fs::read_to_string(root.join("Cargo.toml")).context("Cannot read root Cargo.toml")?;
    let version = cargo_version(&cargo)?;
    let mut drifted = Vec::new();
    for rel in MANIFESTS {
        let path = root.join(rel);
        let raw = fs::read_to_string(&path).with_context(|| format!("Missing manifest: {rel}"))?;
        let (updated, changed) = if rel.ends_with(".json") {
            let mut value: Value =
                serde_json::from_str(&raw).with_context(|| format!("Invalid JSON in {rel}"))?;
            let changed = replace_json_version(&mut value, &version);
            let serialized = if changed {
                let mut s = serde_json::to_string_pretty(&value)?;
                s.push('\n');
                s
            } else {
                raw.replace("\r\n", "\n")
            };
            (serialized, changed)
        } else if rel.ends_with(".yaml") || rel.ends_with(".yml") {
            update_yaml_version(&raw, &version)
        } else if rel.ends_with("Cargo.toml") {
            update_cargo_version(&raw, &version)
        } else {
            bail!("Unsupported manifest format: {rel}");
        };
        if changed {
            if check_only {
                drifted.push(*rel);
            } else {
                fs::write(&path, updated.as_bytes())
                    .with_context(|| format!("Failed writing {rel}"))?;
                println!("synced {rel} -> {version}");
            }
        }
    }
    sync_readme_badges(root, check_only, &mut drifted)?;
    if check_only && !drifted.is_empty() {
        bail!(
            "Manifest version drift detected (expected {version}): {}",
            drifted.join(", ")
        );
    }
    if check_only {
        println!(
            "All {} manifests (and README badges) match version {version}.",
            MANIFESTS.len()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_version_detects_drift_and_syncs_all_formats_with_lf() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"3.20.0\"\n",
        )
        .unwrap();
        for rel in MANIFESTS {
            let p = tmp.path().join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            if rel.ends_with(".json") {
                fs::write(&p, "{\n  \"name\": \"x\",\n  \"version\": \"1.0.0\"\n}\n").unwrap();
            } else if rel.ends_with(".yaml") {
                fs::write(&p, "name: x\nversion: 1.0.0\n").unwrap();
            } else {
                fs::write(&p, "[package]\nname = \"ci\"\nversion=\"1.0.0\"\n").unwrap();
            }
        }
        fs::create_dir_all(tmp.path().join("resources")).unwrap();
        fs::write(
            tmp.path().join("Cargo.lock"),
            "[[package]]\nname = \"grammers-tl-types\"\nversion = \"0.12.0\"\n[[package]]\nname = \"numera-grammers-secret-chat\"\nversion = \"1.2.0\"\n",
        )
        .unwrap();
        fs::write(
            tmp.path().join("resources/tl-schema.json"),
            "{\"layer\":237}\n",
        )
        .unwrap();
        fs::write(
            tmp.path().join("resources/tool-catalogue.json"),
            "[{\"name\":\"a\"},{\"name\":\"b\"}]\n",
        )
        .unwrap();
        fs::write(
            tmp.path().join("README.md"),
            "[![1 native MCP tools](https://img.shields.io/badge/tools-1%20native-7c3aed?style=flat-square)](docs/api-coverage.md)\n[![old](https://img.shields.io/badge/grammers-0.1.0-059669?style=flat-square)](https://example.com)\n[![old](https://img.shields.io/badge/secret--chat-v0.1.0-d97706?style=flat-square)](https://example.com)\n",
        )
        .unwrap();
        assert!(run_in(tmp.path(), true).is_err());
        run_in(tmp.path(), false).unwrap();
        run_in(tmp.path(), true).unwrap();
        for rel in MANIFESTS {
            let text = fs::read_to_string(tmp.path().join(rel)).unwrap();
            assert!(!text.contains("\r\n"), "{rel} must use LF");
            assert!(text.contains("3.20.0"), "{rel} missing synced version");
        }
        let readme = fs::read_to_string(tmp.path().join("README.md")).unwrap();
        assert!(readme.contains("tools-2%20native-7c3aed"));
        assert!(readme.contains("grammers-0.12.0%20%7C%20layer%20237-059669"));
        assert!(readme.contains("secret--chat-v1.2.0-d97706"));
    }
}
