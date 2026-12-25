use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

const INSTRUCTION_FILENAMES: &[&str] = &["AGENTS.md", "CLAUDE.md"];
pub const MAX_SINGLE_INSTRUCTION_BYTES: usize = 16 * 1024;
pub const MAX_TOTAL_INSTRUCTION_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceInstructions {
    pub content: String,
    pub loaded_files: Vec<PathBuf>,
}

impl WorkspaceInstructions {
    pub fn is_empty(&self) -> bool {
        self.content.trim().is_empty()
    }

    pub fn format_runtime_block(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        Some(format!(
            "<project_instructions>\nRepository and workspace instructions (follow these project rules; user requests in the active turn take precedence on direct task specifics):\n\n{}\n</project_instructions>",
            self.content.trim()
        ))
    }
}

/// Discover hierarchical `AGENTS.md` (falling back to `CLAUDE.md` per directory)
/// from an optional global config directory and from the enclosing Git root down
/// to `workspace_dir`. Directories in `exclude_dirs` (e.g. managed Bot homes) are skipped.
pub fn discover_workspace_instructions(
    global_dir: Option<&Path>,
    workspace_dir: Option<&Path>,
    exclude_dirs: &[PathBuf],
) -> WorkspaceInstructions {
    let excluded: Vec<PathBuf> = exclude_dirs
        .iter()
        .map(|dir| fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()))
        .collect();
    let is_excluded_dir = |dir: &Path| {
        let canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        excluded.iter().any(|ex| ex == &canon)
    };

    let mut candidate_dirs: Vec<(PathBuf, String)> = Vec::new();
    if let Some(global) = global_dir.filter(|dir| dir.is_dir() && !is_excluded_dir(dir)) {
        candidate_dirs.push((global.to_path_buf(), "global".to_string()));
    }

    if let Some(ws_raw) = workspace_dir.filter(|dir| dir.is_dir()) {
        let ws = fs::canonicalize(ws_raw).unwrap_or_else(|_| ws_raw.to_path_buf());
        if !is_excluded_dir(&ws) {
            let root = find_enclosing_git_root(&ws).unwrap_or_else(|| ws.clone());
            let chain = directory_chain(&root, &ws);
            for dir in chain {
                if !is_excluded_dir(&dir) {
                    let label = if dir == root {
                        display_instruction_dir(&root, &dir)
                    } else {
                        display_instruction_dir(&root, &dir)
                    };
                    candidate_dirs.push((dir, label));
                }
            }
        }
    }

    let mut seen_files = HashSet::new();
    let mut loaded_files = Vec::new();
    let mut sections = Vec::new();
    let mut used_bytes = 0usize;

    for (dir, dir_label) in candidate_dirs {
        let Some((file_path, file_name)) = pick_instruction_file(&dir) else {
            continue;
        };
        let canonical = fs::canonicalize(&file_path).unwrap_or_else(|_| file_path.clone());
        if !seen_files.insert(canonical.clone()) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&canonical) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let remaining = MAX_TOTAL_INSTRUCTION_BYTES.saturating_sub(used_bytes);
        if remaining < 128 {
            break;
        }
        let per_file_cap = MAX_SINGLE_INSTRUCTION_BYTES.min(remaining);
        let (body, truncated) = truncate_utf8_safe(trimmed, per_file_cap);
        used_bytes = used_bytes.saturating_add(body.len());
        let header = if dir_label == "global" {
            format!("### Global instructions ({file_name})")
        } else if dir_label == "." {
            format!("### Workspace instructions ({file_name})")
        } else {
            format!("### Subdirectory instructions ({dir_label}/{file_name})")
        };
        let mut section = format!("{header}\n{body}");
        if truncated {
            section.push_str(&format!(
                "\n\n[... {file_name} truncated at {per_file_cap} bytes; call `read` on this file if full details are needed ...]"
            ));
        }
        sections.push(section);
        loaded_files.push(canonical);
    }

    WorkspaceInstructions {
        content: sections.join("\n\n"),
        loaded_files,
    }
}

/// Lazily discover any `AGENTS.md` / `CLAUDE.md` in directories strictly below
/// `workspace_root` along the path to `target_file` that have not yet been loaded.
pub fn discover_subdirectory_instructions(
    workspace_root: &Path,
    target_file: &Path,
    seen_files: &mut HashSet<PathBuf>,
) -> Option<String> {
    let root = fs::canonicalize(workspace_root).ok()?;
    let parent = target_file.parent()?;
    let canon_parent = fs::canonicalize(parent).ok()?;
    if !canon_parent.starts_with(&root) || canon_parent == root {
        return None;
    }

    let mut sections = Vec::new();
    let mut used_bytes = 0usize;
    for dir in directory_chain(&root, &canon_parent).into_iter().skip(1) {
        let Some((file_path, file_name)) = pick_instruction_file(&dir) else {
            continue;
        };
        let canonical = fs::canonicalize(&file_path).unwrap_or(file_path);
        if !seen_files.insert(canonical.clone()) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&canonical) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let remaining = MAX_SINGLE_INSTRUCTION_BYTES.saturating_sub(used_bytes);
        if remaining < 128 {
            break;
        }
        let (body, truncated) = truncate_utf8_safe(trimmed, remaining);
        used_bytes = used_bytes.saturating_add(body.len());
        let rel_dir = display_instruction_dir(&root, &dir);
        let mut block = format!("[Subdirectory instructions from {rel_dir}/{file_name}]:\n{body}");
        if truncated {
            block.push_str("\n[... truncated ...]");
        }
        sections.push(block);
    }

    (!sections.is_empty()).then(|| {
        format!(
            "<subdirectory_instructions>\n{}\n</subdirectory_instructions>",
            sections.join("\n\n")
        )
    })
}

fn pick_instruction_file(dir: &Path) -> Option<(PathBuf, &'static str)> {
    for &name in INSTRUCTION_FILENAMES {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some((candidate, name));
        }
    }
    None
}

fn find_enclosing_git_root(start: &Path) -> Option<PathBuf> {
    let mut current = Some(start);
    let mut depth = 0usize;
    while let Some(dir) = current {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        depth += 1;
        if depth >= 32 {
            break;
        }
        current = dir.parent();
    }
    None
}

fn directory_chain(ancestor: &Path, descendant: &Path) -> Vec<PathBuf> {
    let Ok(rel) = descendant.strip_prefix(ancestor) else {
        return vec![descendant.to_path_buf()];
    };
    let mut current = ancestor.to_path_buf();
    let mut out = vec![current.clone()];
    for comp in rel.components() {
        current.push(comp.as_os_str());
        out.push(current.clone());
    }
    out
}

fn display_instruction_dir(root: &Path, dir: &Path) -> String {
    match dir.strip_prefix(root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".to_string(),
        Ok(rel) => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => ".".to_string(),
    }
}

fn truncate_utf8_safe(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_git_root_to_cwd_prefers_agents_over_claude_and_honors_exclusions() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let sub = repo.join("packages").join("app");
        let bot_home = tmp.path().join("bot-home");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&bot_home).unwrap();

        fs::write(repo.join("AGENTS.md"), "Root rule: no keyring.").unwrap();
        fs::write(repo.join("CLAUDE.md"), "Should be shadowed by AGENTS.md").unwrap();
        fs::write(
            repo.join("packages").join("CLAUDE.md"),
            "Package fallback rule.",
        )
        .unwrap();
        fs::write(sub.join("AGENTS.md"), "App rule: use Button.").unwrap();
        fs::write(bot_home.join("AGENTS.md"), "Managed bot home rule").unwrap();

        let loaded = discover_workspace_instructions(None, Some(&sub), &[]);
        assert_eq!(loaded.loaded_files.len(), 3);
        assert!(loaded.content.contains("Root rule: no keyring."));
        assert!(!loaded.content.contains("Should be shadowed"));
        assert!(loaded.content.contains("Package fallback rule."));
        assert!(loaded.content.contains("App rule: use Button."));

        let excluded =
            discover_workspace_instructions(None, Some(&bot_home), std::slice::from_ref(&bot_home));
        assert!(excluded.is_empty());
    }

    #[test]
    fn lazy_subdirectory_discovery_emits_once_per_file() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let nested = root.join("crates").join("sdk");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join("AGENTS.md"), "Root rule").unwrap();
        fs::write(nested.join("AGENTS.md"), "SDK rule: zero tauri deps").unwrap();
        let target = nested.join("lib.rs");
        fs::write(&target, "pub fn ok() {}").unwrap();

        let initial = discover_workspace_instructions(None, Some(root), &[]);
        let mut seen: HashSet<PathBuf> = initial.loaded_files.into_iter().collect();

        let first = discover_subdirectory_instructions(root, &target, &mut seen)
            .expect("first read in subdirectory should surface nested AGENTS.md");
        assert!(first.contains("SDK rule: zero tauri deps"));
        assert!(!first.contains("Root rule"));

        assert!(
            discover_subdirectory_instructions(root, &target, &mut seen).is_none(),
            "second read must not repeat already-loaded subdirectory instructions"
        );
    }
}
