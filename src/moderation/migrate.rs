//! Lossless YAML configuration migrations powered by `yaml-edit`, preserving user comments.
use anyhow::{Context, Result};
use std::{path::Path, str::FromStr};

fn write_if_changed(path: &Path, original: &str, updated: &str) -> Result<bool> {
    if updated == original {
        return Ok(false);
    }
    std::fs::write(path, updated).with_context(|| format!("writing migrated {}", path.display()))?;
    Ok(true)
}

fn set_yaml_block(mapping: &yaml_edit::Mapping, key: &str, snippet: &str) -> Result<()> {
    let doc = yaml_edit::Document::from_str(snippet)
        .map_err(|e| anyhow::anyhow!("parsing migration snippet for {key}: {e}"))?;
    let node = doc
        .as_mapping()
        .and_then(|m| m.get(key))
        .with_context(|| format!("extracting migration node for {key}"))?;
    mapping.set(key, node);
    Ok(())
}

/// Migrate a release config directory in-place while preserving existing preferences and comments.
pub fn migrate_directory(directory: &Path) -> Result<usize> {
    let mut updated_files = 0;

    // 1. unified.yml: add douyin_userscript when absent.
    let unified = directory.join("unified.yml");
    if unified.is_file() {
        let original = std::fs::read_to_string(&unified)?;
        let doc = yaml_edit::Document::from_str(&original)
            .map_err(|e| anyhow::anyhow!("parsing unified.yml: {e}"))?;
        if let Some(root) = doc.as_mapping() {
            if !root.contains_key("douyin_userscript") {
                set_yaml_block(
                    &root,
                    "douyin_userscript",
                    "douyin_userscript:\n  enabled: true\n  port: 2025\n  key_file: ../../.live-archive-userscript-key\n",
                )?;
                if write_if_changed(&unified, &original, &doc.to_string())? {
                    updated_files += 1;
                }
            }
        }
    }

    // 2. unified.yml & controller.yml: add recording.output_dir: null when absent.
    for name in ["unified.yml", "controller.yml"] {
        let path = directory.join(name);
        if !path.is_file() {
            continue;
        }
        let original = std::fs::read_to_string(&path)?;
        let doc = yaml_edit::Document::from_str(&original)
            .map_err(|e| anyhow::anyhow!("parsing {name}: {e}"))?;
        if let Some(root) = doc.as_mapping() {
            if !root.contains_key("recording") {
                set_yaml_block(&root, "recording", "recording:\n  output_dir: null\n")?;
                if write_if_changed(&path, &original, &doc.to_string())? {
                    updated_files += 1;
                }
            }
        }
    }

    // 3. douyin-auto.yml & wechat-auto.yml: add likes preset when absent.
    for (name, mode) in [("douyin-auto.yml", "clock"), ("wechat-auto.yml", "continuous")] {
        let path = directory.join(name);
        if !path.is_file() {
            continue;
        }
        let original = std::fs::read_to_string(&path)?;
        let doc = yaml_edit::Document::from_str(&original)
            .map_err(|e| anyhow::anyhow!("parsing {name}: {e}"))?;
        if let Some(root) = doc.as_mapping() {
            if !root.contains_key("likes") {
                let snippet = format!(
                    "likes:\n  enabled: true\n  mode: {mode}\n  interval_ms: 800\n  every_minutes: 10\n  batch_count: 200\n  missed: catch_up_once\n  target_selector: null\n"
                );
                set_yaml_block(&root, "likes", &snippet)?;
                if write_if_changed(&path, &original, &doc.to_string())? {
                    updated_files += 1;
                }
            }
        }
    }

    // 4. wechat.yml & wechat-auto.yml: enable recipient_from_page when recipient_user_id is empty.
    for name in ["wechat.yml", "wechat-auto.yml"] {
        let path = directory.join(name);
        if !path.is_file() {
            continue;
        }
        let original = std::fs::read_to_string(&path)?;
        let doc = yaml_edit::Document::from_str(&original)
            .map_err(|e| anyhow::anyhow!("parsing {name}: {e}"))?;
        if let Some(root) = doc.as_mapping() {
            if let Some(cp) = root.get_mapping("candidate_preview") {
                if !cp.contains_key("recipient_from_page") {
                    let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(&original)
                        .unwrap_or(serde_yaml_ng::Value::Null);
                    let is_empty_recipient = parsed
                        .get("candidate_preview")
                        .and_then(|v| v.get("recipient_user_id"))
                        .and_then(serde_yaml_ng::Value::as_str)
                        .is_some_and(str::is_empty);
                    if is_empty_recipient {
                        set_yaml_block(&cp, "recipient_from_page", "recipient_from_page: true\n")?;
                        if write_if_changed(&path, &original, &doc.to_string())? {
                            updated_files += 1;
                        }
                    }
                }
            }
        }
    }

    // 5. timed-messages.example.yml: add min_comments: 0 when absent.
    let timed_example = directory.join("timed-messages.example.yml");
    if timed_example.is_file() {
        let original = std::fs::read_to_string(&timed_example)?;
        let doc = yaml_edit::Document::from_str(&original)
            .map_err(|e| anyhow::anyhow!("parsing timed-messages.example.yml: {e}"))?;
        if let Some(root) = doc.as_mapping() {
            if let Some(tm) = root.get_mapping("timed_messages") {
                if !tm.contains_key("min_comments") {
                    set_yaml_block(&tm, "min_comments", "min_comments: 0\n")?;
                    if write_if_changed(&timed_example, &original, &doc.to_string())? {
                        updated_files += 1;
                    }
                }
            }
        }
    }

    Ok(updated_files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_comments_and_explicit_opt_out_during_migration() {
        let dir = tempfile::tempdir().unwrap();
        let unified = dir.path().join("unified.yml");
        std::fs::write(&unified, "# user comment\nversion: 2\n").unwrap();

        let wechat = dir.path().join("wechat-auto.yml");
        std::fs::write(
            &wechat,
            "# keep comment\ncandidate_preview:\n  enabled: true\n  recipient_user_id: ''\n",
        )
        .unwrap();

        let wechat_opt_out = dir.path().join("wechat.yml");
        std::fs::write(
            &wechat_opt_out,
            "candidate_preview:\n  enabled: true\n  recipient_from_page: false\n  recipient_user_id: ''\n",
        )
        .unwrap();

        let changed = migrate_directory(dir.path()).unwrap();
        assert!(changed >= 2);

        let unified_after = std::fs::read_to_string(&unified).unwrap();
        assert!(unified_after.contains("# user comment"));
        assert!(unified_after.contains("douyin_userscript:"));
        assert!(unified_after.contains("recording:"));

        let wechat_after = std::fs::read_to_string(&wechat).unwrap();
        assert!(wechat_after.contains("# keep comment"));
        assert!(wechat_after.contains("recipient_from_page: true"));
        assert!(wechat_after.contains("likes:"));

        let opt_out_after = std::fs::read_to_string(&wechat_opt_out).unwrap();
        assert!(opt_out_after.contains("recipient_from_page: false"));
        assert!(!opt_out_after.contains("recipient_from_page: true"));

        // Second run is strictly idempotent.
        assert_eq!(migrate_directory(dir.path()).unwrap(), 0);
    }
}
