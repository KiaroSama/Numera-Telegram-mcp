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
        } else if in_package && trimmed.starts_with("version =") {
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
    if check_only && !drifted.is_empty() {
        bail!(
            "Manifest version drift detected (expected {version}): {}",
            drifted.join(", ")
        );
    }
    if check_only {
        println!("All {} manifests match version {version}.", MANIFESTS.len());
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
                fs::write(&p, "[package]\nname = \"ci\"\nversion = \"1.0.0\"\n").unwrap();
            }
        }
        assert!(run_in(tmp.path(), true).is_err());
        run_in(tmp.path(), false).unwrap();
        run_in(tmp.path(), true).unwrap();
        for rel in MANIFESTS {
            let text = fs::read_to_string(tmp.path().join(rel)).unwrap();
            assert!(!text.contains("\r\n"), "{rel} must use LF");
            assert!(text.contains("3.20.0"), "{rel} missing synced version");
        }
    }
}
