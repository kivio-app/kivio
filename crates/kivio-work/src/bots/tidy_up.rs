//! Line-hash zero-tool `Tidy-Up` memory consolidator.
//!
//! Safety guarantees:
//! 1. Zero generated prose: the LLM can only return JSON operations referencing existing lines by
//!    `L<line_no>#<sha256_4hex>` (`merge`, `retire`, `demote`). No character of any kept or demoted
//!    fact is ever rewritten by the model.
//! 2. Standing-rule & undated-line hard lock: undated lines and lines matching English/Chinese
//!    standing-rule markers (`always`, `never`, `must`, `总是`, `永远`, `绝不`, `禁止`, `必须`, `一律`...)
//!    are rejected by the deterministic Rust validator even if proposed by the model.
//! 3. 25% retire/merge cap per run (`max(1, total / 4)`).
//! 4. Archived, never destroyed: merged/retired lines append to `memory/archive.md`, demoted lines
//!    move intact to `memory/<topic>.md`, and CAS + `bot_memory_history` gives 1-click Undo!

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::sync::OnceLock;

use chrono::Timelike;
use kivio_host_core::settings::{ModelProvider, Settings};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::memory::{parse_memory_document, rebuild_memory_document, record_memory_history};
use super::store::{atomic_write_text, verify_home_ownership, BotStore};
use super::types::{Bot, BotRuntimeSelection, MemoryLineDiff, TidyUpFrequency};

pub const MIN_FACTS_FOR_AUTO_TIDY: usize = 25;

pub fn resolve_tidy_up_model(
    settings: &Settings,
    runtime: &BotRuntimeSelection,
) -> Result<(ModelProvider, String), String> {
    let selection =
        settings.effective_title_summary_selection_for_session(runtime.pinned_builtin_model());
    let provider = settings
        .get_provider(&selection.provider_id)
        .map(|provider| {
            provider.resolve_connection_for_model_id(
                &selection.model,
                selection.connection_id.as_deref(),
            )
        })
        .filter(ModelProvider::authentication_ready)
        .ok_or("未找到已启用且已配置好凭据的模型来源，无法运行记忆整理")?;
    if selection.model.trim().is_empty() {
        return Err(format!("服务商 {} 未配置可用模型", provider.name));
    }
    Ok((provider, selection.model))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TidyUpOutcome {
    pub applied_ops: usize,
    pub merged_removed: usize,
    pub retired_removed: usize,
    pub demoted_moved: usize,
    pub skipped_invalid_ops: usize,
    pub history_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum TidyOp {
    Merge {
        lines: Vec<String>,
        keep: String,
    },
    Retire {
        line: String,
        #[serde(default)]
        reason: Option<String>,
    },
    Demote {
        #[serde(default)]
        lines: Option<Vec<String>>,
        #[serde(default)]
        range: Option<[String; 2]>,
        topic: String,
    },
}

pub struct EncodedFactLine {
    pub index_1: usize,
    pub ref_token: String,
    pub raw_line: String,
    pub locked: bool,
}

pub fn encode_fact_lines(facts: &[String]) -> Vec<EncodedFactLine> {
    facts
        .iter()
        .enumerate()
        .map(|(idx, raw_line)| {
            let index_1 = idx + 1;
            let hash4 = line_hash_4(raw_line);
            EncodedFactLine {
                index_1,
                ref_token: format!("L{index_1}#{hash4}"),
                raw_line: raw_line.clone(),
                locked: is_locked_standing_rule(raw_line),
            }
        })
        .collect()
}

fn line_hash_4(line: &str) -> String {
    let digest = Sha256::digest(line.trim().as_bytes());
    format!("{:02x}{:02x}", digest[0], digest[1])
}

/// Deterministic hard lock: any fact without a `YYYY-MM-DD` date prefix OR matching standing-rule
/// keywords in English or Chinese cannot be retired, merged away, or demoted by Tidy-Up.
pub fn is_locked_standing_rule(fact_line: &str) -> bool {
    static DATE_RE: OnceLock<Regex> = OnceLock::new();
    static RULE_RE: OnceLock<Regex> = OnceLock::new();

    let body = fact_line
        .trim()
        .strip_prefix("- ")
        .or_else(|| fact_line.trim().strip_prefix("* "))
        .unwrap_or(fact_line.trim())
        .trim();

    let date_re = DATE_RE.get_or_init(|| {
        Regex::new(r"^\d{4}-\d{2}-\d{2}(?:\s*[:\-\u{2013}\u{2014}]\s*|\s+)(.+)$")
            .expect("valid date regex")
    });
    let Some(caps) = date_re.captures(body) else {
        // Undated standing note -> always locked!
        return true;
    };
    let text = caps.get(1).map(|m| m.as_str()).unwrap_or(body);

    let rule_re = RULE_RE.get_or_init(|| {
        Regex::new(
            r"(?i)(\balways\b|\bnever\b|\bfrom now on\b|\bmust\b|\bdo not\b|\bdon't\b|\bonly\b|总是|永远|绝不|禁止|以后都|必须|一律|切勿|严禁)",
        )
        .expect("valid standing rule regex")
    });
    rule_re.is_match(text)
}

pub fn is_valid_topic_slug(topic: &str) -> bool {
    static TOPIC_RE: OnceLock<Regex> = OnceLock::new();
    if topic == "archive" || topic == "journal" {
        return false;
    }
    let re = TOPIC_RE
        .get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,39}$").expect("valid topic regex"));
    re.is_match(topic)
}

/// Pure deterministic validator + applicator for Tidy-Up JSON operations.
pub fn validate_and_apply_tidy_ops(
    store: &BotStore,
    bot_id: &str,
    expected_signature: &str,
    ops: &[TidyOp],
) -> Result<TidyUpOutcome, String> {
    let bot = store.get_bot(bot_id)?;
    let home = store.bot_home_dir(&bot);
    verify_home_ownership(&home, &bot.id)?;

    let doc = store.read_memory_document(bot_id)?;
    if doc.signature != expected_signature {
        return Err("tidy_cas_conflict: MEMORY.md 在整理期间已发生变化，放弃本次写回".to_string());
    }
    if ops.is_empty() {
        return Ok(TidyUpOutcome {
            applied_ops: 0,
            merged_removed: 0,
            retired_removed: 0,
            demoted_moved: 0,
            skipped_invalid_ops: 0,
            history_id: None,
        });
    }

    let parsed = parse_memory_document(&doc.content);
    let encoded = encode_fact_lines(&parsed.fact_lines);
    if encoded.is_empty() {
        return Ok(TidyUpOutcome {
            applied_ops: 0,
            merged_removed: 0,
            retired_removed: 0,
            demoted_moved: 0,
            skipped_invalid_ops: ops.len(),
            history_id: None,
        });
    }

    let by_ref: BTreeMap<&str, usize> = encoded
        .iter()
        .enumerate()
        .map(|(i, e)| (e.ref_token.as_str(), i))
        .collect();

    let max_elimination = (encoded.len() / 4).max(1);
    let max_demote = (encoded.len() * 2 / 5).max(1);
    let mut eliminated_count = 0usize;
    let mut touched_indices: HashSet<usize> = HashSet::new();
    let mut removed_indices: HashSet<usize> = HashSet::new();
    let mut archive_entries: Vec<String> = Vec::new();
    let mut demote_buckets: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let mut applied_ops = 0usize;
    let mut merged_removed = 0usize;
    let mut retired_removed = 0usize;
    let mut demoted_moved = 0usize;
    let mut skipped_invalid_ops = 0usize;

    for op in ops {
        match op {
            TidyOp::Merge { lines, keep } => {
                if lines.len() < 2 || !lines.iter().any(|r| r == keep) {
                    skipped_invalid_ops += 1;
                    continue;
                }
                let resolved: Option<Vec<usize>> = lines
                    .iter()
                    .map(|r| by_ref.get(r.trim()).copied())
                    .collect();
                let Some(indices) = resolved else {
                    skipped_invalid_ops += 1;
                    continue;
                };
                let keep_idx = by_ref[keep.trim()];
                let unique: HashSet<usize> = indices.iter().copied().collect();
                if unique.len() != indices.len()
                    || indices.iter().any(|&i| touched_indices.contains(&i))
                {
                    skipped_invalid_ops += 1;
                    continue;
                }
                let to_remove: Vec<usize> =
                    indices.into_iter().filter(|&i| i != keep_idx).collect();
                if to_remove.iter().any(|&i| encoded[i].locked)
                    || eliminated_count + to_remove.len() > max_elimination
                {
                    skipped_invalid_ops += 1;
                    continue;
                }
                touched_indices.insert(keep_idx);
                for idx in to_remove {
                    touched_indices.insert(idx);
                    removed_indices.insert(idx);
                    archive_entries.push(format!("{} · merged {today}", encoded[idx].raw_line));
                    eliminated_count += 1;
                    merged_removed += 1;
                }
                applied_ops += 1;
            }
            TidyOp::Retire { line, reason } => {
                let Some(&idx) = by_ref.get(line.trim()) else {
                    skipped_invalid_ops += 1;
                    continue;
                };
                if touched_indices.contains(&idx)
                    || encoded[idx].locked
                    || eliminated_count + 1 > max_elimination
                {
                    skipped_invalid_ops += 1;
                    continue;
                }
                let clean_reason = reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|r| matches!(*r, "stale" | "done" | "wrong" | "not-a-lesson"))
                    .unwrap_or("stale");
                touched_indices.insert(idx);
                removed_indices.insert(idx);
                archive_entries.push(format!(
                    "{} · retired ({clean_reason}) {today}",
                    encoded[idx].raw_line
                ));
                eliminated_count += 1;
                retired_removed += 1;
                applied_ops += 1;
            }
            TidyOp::Demote {
                lines,
                range,
                topic,
            } => {
                let topic_slug = topic.trim();
                if !is_valid_topic_slug(topic_slug) {
                    skipped_invalid_ops += 1;
                    continue;
                }
                let target_indices: Option<Vec<usize>> = if let Some(explicit) = lines.as_ref() {
                    if explicit.is_empty() {
                        None
                    } else {
                        explicit
                            .iter()
                            .map(|r| by_ref.get(r.trim()).copied())
                            .collect()
                    }
                } else if let Some([start_ref, end_ref]) = range.as_ref() {
                    match (
                        by_ref.get(start_ref.trim()).copied(),
                        by_ref.get(end_ref.trim()).copied(),
                    ) {
                        (Some(s), Some(e)) if s <= e && (e - s) <= 40 => Some((s..=e).collect()),
                        _ => None,
                    }
                } else {
                    None
                };
                let Some(indices) = target_indices else {
                    skipped_invalid_ops += 1;
                    continue;
                };
                let unique: HashSet<usize> = indices.iter().copied().collect();
                if unique.len() != indices.len()
                    || demoted_moved + indices.len() > max_demote
                    || indices
                        .iter()
                        .any(|&i| touched_indices.contains(&i) || encoded[i].locked)
                {
                    skipped_invalid_ops += 1;
                    continue;
                }
                let bucket = demote_buckets.entry(topic_slug.to_string()).or_default();
                for idx in indices {
                    touched_indices.insert(idx);
                    removed_indices.insert(idx);
                    bucket.push(encoded[idx].raw_line.clone());
                    demoted_moved += 1;
                }
                applied_ops += 1;
            }
        }
    }

    if removed_indices.is_empty() {
        return Ok(TidyUpOutcome {
            applied_ops: 0,
            merged_removed: 0,
            retired_removed: 0,
            demoted_moved: 0,
            skipped_invalid_ops,
            history_id: None,
        });
    }

    // Re-check CAS signature right before committing files to disk!
    let latest_doc = store.read_memory_document(bot_id)?;
    if latest_doc.signature != expected_signature {
        return Err("tidy_cas_conflict: MEMORY.md 在写回前已被修改".to_string());
    }

    let mut kept_facts = Vec::with_capacity(encoded.len() - removed_indices.len());
    let mut removed_diffs = Vec::with_capacity(removed_indices.len());
    let mut prev_fact: Option<String> = None;

    for (idx, item) in encoded.iter().enumerate() {
        if removed_indices.contains(&idx) {
            removed_diffs.push(MemoryLineDiff {
                line: item.raw_line.clone(),
                after: prev_fact.clone(),
            });
        } else {
            prev_fact = Some(item.raw_line.clone());
            kept_facts.push(item.raw_line.clone());
        }
    }

    let memory_dir = home.join("memory");
    fs::create_dir_all(&memory_dir).map_err(|e| format!("create memory dir: {e}"))?;

    if !archive_entries.is_empty() {
        let archive_path = memory_dir.join("archive.md");
        let existing_archive = fs::read_to_string(&archive_path)
            .unwrap_or_else(|_| "# Archived Memory\n\n".to_string());
        let mut next_archive = if existing_archive.ends_with('\n') {
            existing_archive
        } else {
            format!("{existing_archive}\n")
        };
        for line in &archive_entries {
            next_archive.push_str(line);
            next_archive.push('\n');
        }
        atomic_write_text(&archive_path, &next_archive)?;
    }

    let mut added_diffs = Vec::new();
    for (topic_slug, moved_lines) in &demote_buckets {
        let topic_path = memory_dir.join(format!("{topic_slug}.md"));
        let existing_topic =
            fs::read_to_string(&topic_path).unwrap_or_else(|_| format!("# {topic_slug}\n\n"));
        let mut next_topic = if existing_topic.ends_with('\n') {
            existing_topic
        } else {
            format!("{existing_topic}\n")
        };
        for line in moved_lines {
            next_topic.push_str(line);
            next_topic.push('\n');
        }
        atomic_write_text(&topic_path, &next_topic)?;

        let topic_rel = format!("memory/{topic_slug}.md");
        let already_indexed = parsed
            .preamble_lines
            .iter()
            .chain(kept_facts.iter())
            .any(|line| line.contains(&topic_rel));
        if !already_indexed {
            let index_line =
                format!("- 专题笔记：`{topic_rel}`（相关明细已下沉归档，需要时按需读取）");
            added_diffs.push(MemoryLineDiff {
                line: index_line.clone(),
                after: kept_facts.last().cloned(),
            });
            kept_facts.push(index_line);
        }
    }

    let next_memory = rebuild_memory_document(&parsed.preamble_lines, &kept_facts);
    atomic_write_text(&home.join("MEMORY.md"), &next_memory)?;
    store.invalidate_file_cache(bot_id, "MEMORY.md");

    let history_id = record_memory_history(
        store,
        bot_id,
        "tidy_up",
        Some(&format!(
            "整理合并 {merged_removed} 条，归档 {retired_removed} 条，下沉专题 {demoted_moved} 条"
        )),
        &added_diffs,
        &removed_diffs,
        true,
    )?;

    Ok(TidyUpOutcome {
        applied_ops,
        merged_removed,
        retired_removed,
        demoted_moved,
        skipped_invalid_ops,
        history_id: Some(history_id),
    })
}

pub fn parse_tidy_ops_json(raw_text: &str) -> Result<Vec<TidyOp>, String> {
    let trimmed = raw_text.trim();
    let candidate = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .map(str::trim)
        .or_else(|| {
            let start = trimmed.find('[')?;
            let end = trimmed.rfind(']')?;
            (start <= end).then_some(&trimmed[start..=end])
        })
        .unwrap_or(trimmed);
    serde_json::from_str::<Vec<TidyOp>>(candidate)
        .map_err(|e| format!("解析 Tidy-Up JSON 操作集失败: {e}"))
}

/// Runs a zero-tool single-turn Tidy-Up pass for `bot_id` (invoked either manually from RightDock
/// or automatically during the 03:00-08:00 nightly maintenance window).
pub fn should_auto_run_tidy_up(
    bot: &Bot,
    fact_count: usize,
    now: chrono::DateTime<chrono::Local>,
) -> bool {
    if bot.paused || !bot.tidy_up.enabled || fact_count < MIN_FACTS_FOR_AUTO_TIDY {
        return false;
    }
    let hour = now.hour();
    if !(3..8).contains(&hour) {
        return false;
    }
    let min_interval = match bot.tidy_up.every {
        TidyUpFrequency::Night => 18 * 3600,
        TidyUpFrequency::Week => 6 * 24 * 3600,
    };
    let now_ts = now.timestamp();
    if let Some(last) = bot.tidy_up.last_run_at {
        if now_ts - last < min_interval {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_selection_survives_legacy_config_and_rejects_unavailable_pins() {
        use kivio_host_core::settings::ProviderConnection;
        use serde_json::json;

        let mut settings = Settings::default();
        let mut provider: ModelProvider = serde_json::from_value(json!({
            "id": "provider", "name": "Provider", "enabled": true,
            "baseUrl": "http://127.0.0.1:1/v1", "apiFormat": "openai_chat",
        }))
        .unwrap();
        provider.connections = ["first", "second"]
            .into_iter()
            .map(|id| ProviderConnection {
                id: id.into(),
                available_models: vec!["model".into()],
                ..Default::default()
            })
            .collect();
        settings.providers = vec![provider];
        settings.default_models.chat.provider_id = "provider".into();
        settings.default_models.chat.model = "model".into();
        settings.default_models.chat.connection_id = Some("second".into());
        let default_runtime = BotRuntimeSelection {
            follow_default: false,
            ..Default::default()
        };
        assert_eq!(
            default_runtime
                .effective_builtin_model(&settings)
                .connection_id
                .as_deref(),
            Some("second")
        );

        let legacy: BotRuntimeSelection = serde_json::from_value(json!({
            "followDefault": false, "providerId": "provider", "model": "model",
        }))
        .unwrap();
        assert!(legacy
            .effective_builtin_model(&settings)
            .connection_id
            .is_none());
        assert_eq!(
            resolve_tidy_up_model(&settings, &legacy)
                .unwrap()
                .0
                .connections[0]
                .id,
            "first"
        );
        let pinned = BotRuntimeSelection {
            connection_id: Some("second".into()),
            ..legacy
        };
        assert!(pinned.validate_model_source(&settings).is_ok());
        assert_eq!(
            resolve_tidy_up_model(&settings, &pinned)
                .unwrap()
                .0
                .connections[0]
                .id,
            "second"
        );

        settings.providers[0].connections[1].enabled = false;
        assert_eq!(
            pinned
                .effective_builtin_model(&settings)
                .connection_id
                .as_deref(),
            Some("second")
        );
        assert!(pinned.validate_model_source(&settings).is_err());
        assert!(resolve_tidy_up_model(&settings, &pinned).is_err());
        settings.providers[0].connections.pop();
        assert!(pinned.validate_model_source(&settings).is_err());
        assert!(resolve_tidy_up_model(&settings, &pinned).is_err());
    }
    use crate::bots::memory::undo_memory_change;
    use crate::bots::types::BotCreateInput;

    #[test]
    fn validator_enforces_bilingual_standing_rule_lock_25pct_cap_archive_demote_and_undo() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotStore::open(dir.path().to_path_buf()).unwrap();
        let (bot, _) = store
            .create_bot(BotCreateInput {
                name: "整理员".into(),
                ..Default::default()
            })
            .unwrap();

        let initial = "# Memory\n\n一行一条事实（带 YYYY-MM-DD 日期），最新在前；长篇专题笔记放入 memory/<topic>.md。\n\n\
            - 2026-12-01 生成的所有看板必须使用亮色浅色背景\n\
            - 2026-12-01 Never push directly to main branch\n\
            - 无日期的常驻身份说明\n\
            - 2026-12-01 临时调试分支 pr-101 正在跑 CI\n\
            - 2026-12-02 临时调试分支 pr-101 已经合并关闭\n\
            - 2026-12-02 仓库构建命令是 npm run typecheck\n\
            - 2026-12-02 周会定在每周三上午十点\n\
            - 2026-12-03 周会改到每周四下午三点\n";
        let doc = store
            .write_home_doc_cas(&bot.id, "MEMORY.md", initial, None)
            .unwrap();
        let parsed = parse_memory_document(&doc.content);
        let enc = encode_fact_lines(&parsed.fact_lines);
        assert!(enc[0].locked, "Chinese '必须' rule must be locked");
        assert!(enc[1].locked, "English 'Never' rule must be locked");
        assert!(enc[2].locked, "Undated line must be locked");
        assert!(!enc[3].locked);

        // 8 facts -> 25% elimination cap = 2!
        let ops_json = format!(
            r#"[
                {{"op": "retire", "line": "{}", "reason": "stale"}},
                {{"op": "retire", "line": "{}", "reason": "done"}},
                {{"op": "merge", "lines": ["{}", "{}"], "keep": "{}"}},
                {{"op": "retire", "line": "{}", "reason": "stale"}},
                {{"op": "demote", "lines": ["{}"], "topic": "build-commands"}}
            ]"#,
            enc[0].ref_token, // LOCKED -> must be skipped!
            enc[3].ref_token, // Valid retire (1/2 cap)
            enc[6].ref_token, // Valid merge remove (2/2 cap)
            enc[7].ref_token, // Keep!
            enc[7].ref_token,
            enc[4].ref_token, // Exceeds 25% cap (would be 3rd removal) -> must be skipped!
            enc[5].ref_token, // Valid demote to memory/build-commands.md!
        );

        let ops = parse_tidy_ops_json(&ops_json).unwrap();
        let outcome = validate_and_apply_tidy_ops(&store, &bot.id, &doc.signature, &ops).unwrap();
        assert_eq!(outcome.retired_removed, 1);
        assert_eq!(outcome.merged_removed, 1);
        assert_eq!(outcome.demoted_moved, 1);
        assert_eq!(outcome.skipped_invalid_ops, 2);

        let after_doc = store.read_memory_document(&bot.id).unwrap();
        assert!(after_doc.content.contains("必须使用亮色浅色背景"));
        assert!(after_doc
            .content
            .contains("Never push directly to main branch"));
        assert!(after_doc.content.contains("周会改到每周四下午三点"));
        assert!(!after_doc.content.contains("周会定在每周三上午十点"));
        assert!(!after_doc.content.contains("构建命令是 npm run typecheck"));
        assert!(
            after_doc.content.contains("memory/build-commands.md"),
            "demote must leave a topic index pointer in MEMORY.md"
        );

        let home = store.bot_home_dir(&bot);
        let archive = fs::read_to_string(home.join("memory/archive.md")).unwrap();
        assert!(archive.contains("retired (done)"));
        assert!(archive.contains("merged"));
        let topic = fs::read_to_string(home.join("memory/build-commands.md")).unwrap();
        assert!(topic.contains("仓库构建命令是 npm run typecheck"));

        // 1-Click Undo restores all 3 lines back into MEMORY.md and removes the auto-added index line!
        let restored =
            undo_memory_change(&store, &bot.id, outcome.history_id.as_deref().unwrap()).unwrap();
        assert!(restored.contains("周会定在每周三上午十点"));
        assert!(restored.contains("仓库构建命令是 npm run typecheck"));
        assert!(!restored.contains("memory/build-commands.md"));
    }

    #[test]
    fn demote_rejects_duplicate_refs_enforces_ratio_cap_and_avoids_duplicate_index_lines() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotStore::open(dir.path().to_path_buf()).unwrap();
        let (bot, _) = store
            .create_bot(BotCreateInput {
                name: "专题整理员".into(),
                ..Default::default()
            })
            .unwrap();

        let initial = "# Memory\n\n\
            - 2026-12-01 部署节点 A 位于东京\n\
            - 2026-12-02 部署节点 B 位于新加坡\n\
            - 2026-12-03 部署节点 C 位于法兰克福\n\
            - 2026-12-04 部署节点 D 位于圣何塞\n\
            - 2026-12-05 部署节点 E 位于悉尼\n";
        let doc = store
            .write_home_doc_cas(&bot.id, "MEMORY.md", initial, None)
            .unwrap();
        let parsed = parse_memory_document(&doc.content);
        let enc = encode_fact_lines(&parsed.fact_lines);

        // 5 facts -> 40% demote cap = 2.
        // 1) Duplicate ref in lines -> skipped
        // 2) Demoting 3 lines (> 2 cap) -> skipped
        // 3) Valid demote of 1 line -> applied and leaves index pointer
        let ops = vec![
            TidyOp::Demote {
                lines: Some(vec![enc[0].ref_token.clone(), enc[0].ref_token.clone()]),
                range: None,
                topic: "infra".into(),
            },
            TidyOp::Demote {
                lines: Some(vec![
                    enc[0].ref_token.clone(),
                    enc[1].ref_token.clone(),
                    enc[2].ref_token.clone(),
                ]),
                range: None,
                topic: "infra".into(),
            },
            TidyOp::Demote {
                lines: Some(vec![enc[0].ref_token.clone()]),
                range: None,
                topic: "infra".into(),
            },
        ];
        let outcome = validate_and_apply_tidy_ops(&store, &bot.id, &doc.signature, &ops).unwrap();
        assert_eq!(outcome.applied_ops, 1);
        assert_eq!(outcome.demoted_moved, 1);
        assert_eq!(outcome.skipped_invalid_ops, 2);

        let after_first = store.read_memory_document(&bot.id).unwrap();
        assert_eq!(after_first.content.matches("memory/infra.md").count(), 1);
        let parsed_after = parse_memory_document(&after_first.content);
        let enc_after = encode_fact_lines(&parsed_after.fact_lines);
        let index_entry = enc_after
            .iter()
            .find(|e| e.raw_line.contains("memory/infra.md"))
            .expect("index line should exist in MEMORY.md");
        assert!(
            index_entry.locked,
            "auto-added topic index line must be locked against future Tidy-Up removal"
        );

        // Second demote to the same topic must NOT add a duplicate index line
        let next_target = enc_after
            .iter()
            .find(|e| e.raw_line.contains("新加坡"))
            .unwrap();
        let second_ops = vec![TidyOp::Demote {
            lines: Some(vec![next_target.ref_token.clone()]),
            range: None,
            topic: "infra".into(),
        }];
        let second_outcome =
            validate_and_apply_tidy_ops(&store, &bot.id, &after_first.signature, &second_ops)
                .unwrap();
        assert_eq!(second_outcome.demoted_moved, 1);
        let after_second = store.read_memory_document(&bot.id).unwrap();
        assert_eq!(after_second.content.matches("memory/infra.md").count(), 1);
    }
}
