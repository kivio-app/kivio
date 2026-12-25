use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use super::{
    instructions::discover_subdirectory_instructions, MAX_READ_FILE_BYTES, TOOL_OUTPUT_MAX_BYTES,
    TOOL_OUTPUT_MAX_LINES,
};

/// Session-scoped file read & freshness ledger. Prevents blind overwrites of
/// unread existing files, catches concurrent external edits since the last read,
/// and surfaces nested subdirectory `AGENTS.md` / `CLAUDE.md` files once on read.
#[derive(Debug, Default)]
pub struct FileReadTracker {
    inner: Mutex<FileReadTrackerState>,
}

#[derive(Debug, Clone, Copy)]
struct RecordedFileRead {
    hash: u64,
    fully_read: bool,
}

#[derive(Debug, Default)]
struct FileReadTrackerState {
    workspace_root: Option<PathBuf>,
    content_hashes: HashMap<PathBuf, RecordedFileRead>,
    seen_instructions: HashSet<PathBuf>,
}

impl FileReadTracker {
    pub fn new(workspace_root: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(FileReadTrackerState {
                workspace_root,
                content_hashes: HashMap::new(),
                seen_instructions: HashSet::new(),
            }),
        })
    }

    pub fn set_workspace_root(&self, root: Option<PathBuf>) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.workspace_root.is_none() {
                guard.workspace_root = root;
            }
        }
    }

    pub fn clear_seen_instructions(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.seen_instructions.clear();
        }
    }

    pub fn seed_loaded_instructions<I: IntoIterator<Item = PathBuf>>(&self, paths: I) {
        if let Ok(mut guard) = self.inner.lock() {
            for path in paths {
                let canon = fs::canonicalize(&path).unwrap_or(path);
                guard.seen_instructions.insert(canon);
            }
        }
    }

    pub fn record_content(&self, resolved: &Path, content: &str) {
        self.record_content_window(resolved, content, true);
    }

    pub fn record_content_window(&self, resolved: &Path, content: &str, fully_read: bool) {
        let key = normalized_path_key(resolved);
        let hash = normalized_content_hash(content);
        if let Ok(mut guard) = self.inner.lock() {
            let prev_full = guard
                .content_hashes
                .get(&key)
                .is_some_and(|prev| prev.hash == hash && prev.fully_read);
            guard.content_hashes.insert(
                key,
                RecordedFileRead {
                    hash,
                    fully_read: fully_read || prev_full,
                },
            );
        }
    }

    pub fn record_disk_file(&self, resolved: &Path) {
        self.record_disk_file_window(resolved, true);
    }

    pub fn record_disk_file_window(&self, resolved: &Path, fully_read: bool) {
        if let Some(hash) = streaming_normalized_file_hash(resolved) {
            let key = normalized_path_key(resolved);
            if let Ok(mut guard) = self.inner.lock() {
                let prev_full = guard
                    .content_hashes
                    .get(&key)
                    .is_some_and(|prev| prev.hash == hash && prev.fully_read);
                guard.content_hashes.insert(
                    key,
                    RecordedFileRead {
                        hash,
                        fully_read: fully_read || prev_full,
                    },
                );
            }
        }
    }

    pub fn verify_existing_write(
        &self,
        resolved: &Path,
        current_disk_content: Option<&str>,
        display_path: &str,
    ) -> Result<(), String> {
        self.verify_existing_write_mode(resolved, current_disk_content, display_path, false)
    }

    pub fn verify_existing_write_mode(
        &self,
        resolved: &Path,
        current_disk_content: Option<&str>,
        display_path: &str,
        require_full_read: bool,
    ) -> Result<(), String> {
        let key = normalized_path_key(resolved);
        let recorded = self
            .inner
            .lock()
            .ok()
            .and_then(|guard| guard.content_hashes.get(&key).copied());
        let Some(recorded_entry) = recorded else {
            return Err(format!(
                "Safety check failed: existing file `{display_path}` has not been read in this session. \
                 Call `read` on `{display_path}` first to inspect its current contents before modifying or overwriting it."
            ));
        };
        if require_full_read && !recorded_entry.fully_read {
            return Err(format!(
                "Safety check failed: existing file `{display_path}` was only partially read with `offset`/`limit`. \
                 Use `edit` for targeted replacements, or read the remaining lines before overwriting the entire file with `write`."
            ));
        }
        if let Some(current) = current_disk_content {
            let actual_hash = normalized_content_hash(current);
            if actual_hash != recorded_entry.hash {
                return Err(format!(
                    "Safety check failed: `{display_path}` was modified externally since you last read or wrote it. \
                     Call `read` on `{display_path}` to inspect the latest contents before editing."
                ));
            }
        }
        Ok(())
    }

    pub fn take_subdirectory_instructions(&self, resolved_file: &Path) -> Option<String> {
        let mut guard = self.inner.lock().ok()?;
        let root = guard.workspace_root.clone()?;
        discover_subdirectory_instructions(&root, resolved_file, &mut guard.seen_instructions)
    }
}

fn normalized_path_key(path: &Path) -> PathBuf {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        PathBuf::from(canon.to_string_lossy().to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        canon
    }
}

fn normalized_content_hash(content: &str) -> u64 {
    // 64-bit FNV-1a over LF-normalized UTF-8 bytes (strips BOM + CR so CRLF/LF roundtrips match).
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let body = content.strip_prefix(UTF8_BOM).unwrap_or(content);
    let mut hash = OFFSET;
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        let mapped = if b == b'\r' { b'\n' } else { b };
        hash ^= u64::from(mapped);
        hash = hash.wrapping_mul(PRIME);
        i += 1;
    }
    hash
}

fn streaming_normalized_file_hash(path: &Path) -> Option<u64> {
    use std::io::Read;
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut file = fs::File::open(path).ok()?;
    let mut buf = [0u8; 64 * 1024];
    let mut hash = OFFSET;
    let mut first_chunk = true;
    let mut pending_cr = false;
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            if pending_cr {
                hash ^= u64::from(b'\n');
                hash = hash.wrapping_mul(PRIME);
            }
            break;
        }
        let mut slice = &buf[..n];
        if first_chunk {
            first_chunk = false;
            if slice.starts_with(UTF8_BOM.as_bytes()) {
                slice = &slice[UTF8_BOM.len()..];
            }
        }
        let mut i = 0usize;
        if pending_cr {
            pending_cr = false;
            if slice.first() == Some(&b'\n') {
                hash ^= u64::from(b'\n');
                hash = hash.wrapping_mul(PRIME);
                i = 1;
            } else {
                hash ^= u64::from(b'\n');
                hash = hash.wrapping_mul(PRIME);
            }
        }
        while i < slice.len() {
            let b = slice[i];
            if b == b'\r' {
                if i + 1 == slice.len() {
                    pending_cr = true;
                    break;
                } else if slice[i + 1] == b'\n' {
                    hash ^= u64::from(b'\n');
                    hash = hash.wrapping_mul(PRIME);
                    i += 2;
                    continue;
                } else {
                    hash ^= u64::from(b'\n');
                    hash = hash.wrapping_mul(PRIME);
                    i += 1;
                    continue;
                }
            }
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(PRIME);
            i += 1;
        }
    }
    Some(hash)
}

pub fn strip_windows_verbatim_display(path: &Path) -> String {
    let raw = path.display().to_string();
    #[cfg(windows)]
    {
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(plain) = raw.strip_prefix(r"\\?\") {
            return plain.to_string();
        }
    }
    raw
}

/// The host resolves and authorizes explicit paths. The walker also checks
/// each discovered entry and symlink target against the same host policy.
/// Return canonical paths so aliases serialize on the same mutation lock.
pub trait FileWorkspace: Clone + Send + Sync + 'static {
    fn resolve_read(&self, path: &str) -> Result<PathBuf, String>;
    fn resolve_write(&self, path: &str) -> Result<PathBuf, String>;
    fn display_path(&self, path: &Path) -> String;
    fn excluded(&self, path: &Path) -> bool;

    fn record_read_content(&self, _resolved: &Path, _content: Option<&str>) {}
    fn record_read_window(&self, resolved: &Path, content: Option<&str>, _fully_read: bool) {
        self.record_read_content(resolved, content);
    }
    fn record_written_content(&self, _resolved: &Path, _content: &str) {}
    fn verify_existing_write(
        &self,
        _resolved: &Path,
        _current_disk_content: Option<&str>,
        _display_path: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    fn verify_existing_overwrite(
        &self,
        resolved: &Path,
        current_disk_content: Option<&str>,
        display_path: &str,
    ) -> Result<(), String> {
        self.verify_existing_write(resolved, current_disk_content, display_path)
    }
    fn take_subdirectory_instructions(&self, _resolved_file: &Path) -> Option<String> {
        None
    }
}

fn excluded_entry(workspace: &impl FileWorkspace, path: &Path, symlink: bool) -> bool {
    workspace.excluded(path)
        || (symlink
            && path
                .canonicalize()
                .map_or(true, |resolved| workspace.excluded(&resolved)))
}

const FILE_MUTATION_DIFF_MAX_LINES: usize = 80;
const MAX_LIST_ENTRIES: usize = 500;
const MAX_GLOB_RESULTS: usize = 500;
const MAX_SEARCH_MATCHES: usize = 1_000;
const MAX_SEARCH_FILE_BYTES: u64 = 1024 * 1024;
const WALK_TIMEOUT: Duration = Duration::from_secs(10);
/// Cap each emitted grep line at this many chars; longer lines get a marker.
pub const MAX_GREP_LINE_CHARS: usize = 500;
const UTF8_BOM: &str = "\u{feff}";
const DEFAULT_IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".turbo",
    ".vite",
];

static FILE_MUTATION_LOCKS: OnceLock<FileMutationLocks> = OnceLock::new();

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct WriteArgs {
    /// Target file path. Relative paths use the current working directory (project root or conversation workbench). Explicit absolute and ~/ paths can point outside it; normal OS permissions and tool approvals apply.
    pub path: String,
    /// Full text content to save
    pub content: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FileMutationResult {
    pub ok: bool,
    pub operation: String,
    pub target_touched: bool,
    pub resolved_path: Option<String>,
    pub files: Vec<FileMutationFile>,
    pub bytes_written: u64,
    pub additions: usize,
    pub removals: usize,
    pub diff: String,
    pub warnings: Vec<String>,
    pub diagnostics: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReadFileResult {
    pub path: String,
    pub resolved_path: String,
    pub content: String,
    pub total_lines: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub truncated: bool,
    pub file_size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    pub warnings: Vec<String>,
}

impl ReadFileResult {
    pub fn model_content(&self) -> String {
        if self.warnings.is_empty() {
            self.content.clone()
        } else {
            format!("{}\n\n{}", self.content, self.warnings.join("\n"))
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FileMutationFile {
    pub path: String,
    pub operation: String,
    pub bytes_written: u64,
    pub additions: usize,
    pub removals: usize,
    pub diff: String,
}

impl FileMutationResult {
    pub fn model_content(&self) -> String {
        let mut content = self.summary();
        if !self.warnings.is_empty() {
            content = format!("{}\n{}", content, self.warnings.join("\n"));
        }
        if !self.ok && !self.diff.trim().is_empty() {
            let lines: Vec<&str> = self.diff.lines().collect();
            if lines.len() > FILE_MUTATION_DIFF_MAX_LINES {
                let clipped = lines[..FILE_MUTATION_DIFF_MAX_LINES].join("\n");
                content = format!(
                    "{}\n\n{}\n[... diff clipped: showing first {FILE_MUTATION_DIFF_MAX_LINES} of {} lines ...]",
                    content,
                    clipped,
                    lines.len()
                );
            } else {
                content = format!("{}\n\n{}", content, self.diff);
            }
        }
        content
    }

    pub fn summary(&self) -> String {
        let stats = format!("+{} -{}", self.additions, self.removals);
        if let Some(file) = self.files.first().filter(|_| self.files.len() == 1) {
            return format!(
                "{} {} ({stats})",
                mutation_operation_label(&file.operation),
                file.path
            );
        }
        format!(
            "{} {} file(s) ({stats})",
            mutation_operation_label(&self.operation),
            self.files.len()
        )
    }
}

pub fn read_file(
    workspace: &impl FileWorkspace,
    arguments: &Value,
) -> Result<ReadFileResult, String> {
    let path = arguments
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "read requires path".to_string())?;
    let full = workspace.resolve_read(path)?;
    if !full.is_file() {
        return Err(format!("不是可读取的文件: {path}"));
    }
    let metadata = fs::metadata(&full).map_err(|err| format!("Read metadata failed: {err}"))?;

    let offset = arguments
        .get("offset")
        .and_then(|v| v.as_u64())
        .unwrap_or(1)
        .max(1) as usize;
    let limit = arguments
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);

    // 超过内存阈值 → 流式行窗口读，不再报错要求调用方自己传 offset/limit。
    // 输出上限两条路径一致（TOOL_OUTPUT_MAX_*），所以「整个文件多大」不再是失败条件，
    // 只决定用哪个读法（对齐 pi：read 永远给得出东西，给多少由 truncate 决定）。
    if metadata.len() > MAX_READ_FILE_BYTES {
        let mut res = read_file_window_streaming(workspace, &full, &metadata, offset, limit)?;
        let fully_read = !res.truncated && offset == 1 && limit.is_none();
        workspace.record_read_window(&full, None, fully_read);
        if let Some(note) = workspace.take_subdirectory_instructions(&full) {
            res.warnings.push(note);
        }
        return Ok(res);
    }

    let content = fs::read_to_string(&full).map_err(|err| format!("Read file failed: {err}"))?;
    let display_path = workspace.display_path(&full);
    let mut res = read_text_window(
        display_path,
        strip_windows_verbatim_display(&full),
        content.clone(),
        metadata.len(),
        offset,
        limit,
    )?;
    let fully_read = !res.truncated && offset == 1 && limit.is_none();
    workspace.record_read_window(&full, Some(&content), fully_read);
    if let Some(note) = workspace.take_subdirectory_instructions(&full) {
        res.warnings.push(note);
    }
    Ok(res)
}

/// Apply the normal read window and output limits to generated internal URLs.
pub fn read_text_content(
    path: &str,
    content: String,
    arguments: &Value,
) -> Result<ReadFileResult, String> {
    let offset = arguments
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|value| value as usize);
    let size = content.len() as u64;
    let mut result = read_text_window(
        path.to_string(),
        path.to_string(),
        content,
        size,
        offset,
        limit,
    )?;
    if result.start_line > result.end_line
        && result.next_offset == Some(result.start_line + 1)
        && result
            .warnings
            .first()
            .is_some_and(|warning| warning.contains("Use bash:"))
    {
        result.warnings = vec![format!(
            "[Line {} exceeds the {}KB limit. Use offset={} to skip it.]",
            result.start_line,
            TOOL_OUTPUT_MAX_BYTES / 1024,
            result.start_line + 1,
        )];
    }
    Ok(result)
}

fn read_text_window(
    display_path: String,
    resolved_path: String,
    content: String,
    file_size: u64,
    offset: usize,
    limit: Option<usize>,
) -> Result<ReadFileResult, String> {
    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();
    let start = offset.saturating_sub(1);
    offset_in_bounds(offset, start, total_lines)?;
    let start = start.min(total_lines);
    let requested_end = limit
        .map(|lim| start.saturating_add(lim).min(lines.len()))
        .unwrap_or(lines.len());
    let (kept, capped) = truncate_head(&lines[start..requested_end]);
    let end = start + kept;
    let truncated = end < total_lines;
    let returned_content = if offset == 1 && limit.is_none() && capped.is_none() {
        content
    } else {
        lines[start..end].join("\n")
    };
    let next_offset = truncated.then(|| next_offset_after(start, end, kept, capped));
    Ok(ReadFileResult {
        resolved_path,
        content: returned_content,
        total_lines,
        start_line: if total_lines == 0 { 0 } else { start + 1 },
        end_line: end,
        truncated,
        file_size,
        next_offset,
        warnings: continuation_notice(capped, &display_path, start, end, total_lines, next_offset),
        path: display_path,
    })
}

/// 对齐 pi：`offset` 落在文件末尾之后是调用错误，不是「读到 0 行」的空成功。
/// 空文件读 `offset=1` 仍允许（没有行也能给出 0-0 of 0）。
fn offset_in_bounds(offset: usize, start: usize, total_lines: usize) -> Result<(), String> {
    if total_lines > 0 && start >= total_lines {
        return Err(format!(
            "Offset {offset} is beyond end of file ({total_lines} lines total)"
        ));
    }
    Ok(())
}

/// 下一次续读的起始行。
///
/// 常规是 `end + 1`。唯一的例外是**怪物长行**（首行自身就超字节预算 → `kept == 0`
/// 且触顶原因是 `Bytes`）：那一行永远读不出来，`end + 1` 会把 next_offset 停在它
/// 自己身上，模型照做就是原地打转，所以跳到下一行，整行内容交给 warning 指的
/// `run_command`。
///
/// 判据必须同时看 `capped`，**不能只看 `kept == 0`**：`limit=0` 同样得到 `kept == 0`
/// 但 `capped` 是 `None`，那时必须老老实实指回 `end + 1`（= 原地），否则会静默跳过
/// 一行、且因为没触顶连 warning 都不给。
fn next_offset_after(start: usize, end: usize, kept: usize, capped: Option<TruncatedBy>) -> usize {
    if kept == 0 && capped == Some(TruncatedBy::Bytes) {
        start + 2
    } else {
        end + 1
    }
}

/// 触顶原因（照抄 pi `TruncationResult.truncatedBy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TruncatedBy {
    Lines,
    Bytes,
}

/// 从头保留完整行，直到行数到 [`TOOL_OUTPUT_MAX_LINES`] 或字节到
/// [`TOOL_OUTPUT_MAX_BYTES`]（照抄 pi `truncateHead`：谁先到算谁，绝不返回半行）。
///
/// 返回 `(保留行数, 触顶原因)`；原因为 `None` = 整段都放得下。首行自身就超字节预算
/// → `(0, Some(Bytes))`，由调用方给出 `run_command` 兜底提示（pi 那边指向 bash）。
fn truncate_head(lines: &[&str]) -> (usize, Option<TruncatedBy>) {
    let total_bytes: usize =
        lines.iter().map(|line| line.len()).sum::<usize>() + lines.len().saturating_sub(1);
    if lines.len() <= TOOL_OUTPUT_MAX_LINES && total_bytes <= TOOL_OUTPUT_MAX_BYTES {
        return (lines.len(), None);
    }
    let mut used = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        if idx >= TOOL_OUTPUT_MAX_LINES {
            return (idx, Some(TruncatedBy::Lines));
        }
        let cost = line.len() + usize::from(idx > 0);
        if used + cost > TOOL_OUTPUT_MAX_BYTES {
            return (idx, Some(TruncatedBy::Bytes));
        }
        used += cost;
    }
    (lines.len(), None)
}

/// 给模型的续读通知，照抄 pi `read.ts` 的四种句式；由 `read_file_tool_result` 贴在正文
/// **末尾**（不是头上），这样模型读完一页最后看到的就是下一步。读完了就没有通知。
///
/// - 行数顶到：`[Showing lines X-Y of Z. Use offset=N to continue.]`
/// - 字节顶到：`[Showing lines X-Y of Z (50KB limit). Use offset=N to continue.]`
/// - 自己给的 limit 停下、文件还有：`[R more lines in file. Use offset=N to continue.]`
/// - 首行单行就超预算：指去 bash 单独取那一行；`next_offset` 已跳过它，避免原地打转。
fn continuation_notice(
    capped: Option<TruncatedBy>,
    path: &str,
    start: usize,
    end: usize,
    total_lines: usize,
    next_offset: Option<usize>,
) -> Vec<String> {
    let Some(next) = next_offset else {
        return Vec::new();
    };
    let kb = TOOL_OUTPUT_MAX_BYTES / 1024;
    let first = start + 1;
    match capped {
        // 怪物长行的逃生口。`head -c` 取的是 bash 的**内联**上限而不是 50KB：超过那个数
        // bash 会把输出转存成日志文件，模型还得回头 read 它，那一行依旧超 50KB —— 兜了一圈
        // 回到原点。命令是示例（Windows 上未必有 sed），路径是真路径，模型可以直接照抄。
        Some(TruncatedBy::Bytes) if end == start => vec![format!(
            "[Line {first} exceeds the {kb}KB limit. Use bash: sed -n '{first}p' {path} | head -c {inline}. \
             Or use offset={next} to skip it.]",
            inline = super::shell::MAX_INLINE_COMMAND_OUTPUT_BYTES,
        )],
        Some(TruncatedBy::Bytes) => vec![format!(
            "[Showing lines {first}-{end} of {total_lines} ({kb}KB limit). Use offset={next} to continue.]"
        )],
        Some(TruncatedBy::Lines) => vec![format!(
            "[Showing lines {first}-{end} of {total_lines}. Use offset={next} to continue.]"
        )],
        None => vec![format!(
            "[{remaining} more lines in file. Use offset={next} to continue.]",
            remaining = total_lines.saturating_sub(end),
        )],
    }
}

/// Streams an oversized file line by line, keeping only the requested window in
/// memory. The window obeys the same [`TOOL_OUTPUT_MAX_LINES`] /
/// [`TOOL_OUTPUT_MAX_BYTES`] budget as the in-memory path.
fn read_file_window_streaming(
    workspace: &impl FileWorkspace,
    full: &Path,
    metadata: &fs::Metadata,
    offset: usize,
    limit: Option<usize>,
) -> Result<ReadFileResult, String> {
    use std::io::BufRead;

    let limit = limit
        .unwrap_or(TOOL_OUTPUT_MAX_LINES)
        .clamp(1, TOOL_OUTPUT_MAX_LINES);
    let start = offset.saturating_sub(1);
    let end = start.saturating_add(limit);

    let file = fs::File::open(full).map_err(|err| format!("Read file failed: {err}"))?;
    let reader = std::io::BufReader::new(file);
    let mut window: Vec<String> = Vec::new();
    let mut window_bytes = 0usize;
    let mut window_byte_capped = false;
    let mut total_lines = 0usize;
    for line in reader.lines() {
        let line = line.map_err(|err| format!("Read file failed: {err}"))?;
        if total_lines >= start && total_lines < end && !window_byte_capped {
            // `+1` 是 join("\n") 会补回来的换行符——不算就会比预算多发 (行数-1) 字节，
            // 和非流式路径的 truncate_head 口径对不上。
            let cost = line.len() + usize::from(!window.is_empty());
            if window_bytes + cost > TOOL_OUTPUT_MAX_BYTES {
                window_byte_capped = true;
            } else {
                window_bytes += cost;
                window.push(line);
            }
        }
        total_lines += 1;
    }

    offset_in_bounds(offset, start, total_lines)?;
    let start = start.min(total_lines);
    let kept = window.len();
    let end = (start + kept).min(total_lines);
    let truncated = end < total_lines;
    let capped = if window_byte_capped {
        Some(TruncatedBy::Bytes)
    } else if truncated && kept >= limit && limit == TOOL_OUTPUT_MAX_LINES {
        Some(TruncatedBy::Lines)
    } else {
        None
    };
    let display_path = workspace.display_path(full);
    let next_offset = truncated.then(|| next_offset_after(start, end, kept, capped));
    Ok(ReadFileResult {
        resolved_path: strip_windows_verbatim_display(full),
        content: window.join("\n"),
        total_lines,
        start_line: if total_lines == 0 { 0 } else { start + 1 },
        end_line: end,
        truncated,
        file_size: metadata.len(),
        next_offset,
        warnings: continuation_notice(capped, &display_path, start, end, total_lines, next_offset),
        path: display_path,
    })
}

pub fn write_file(
    workspace: &impl FileWorkspace,
    arguments: &WriteArgs,
) -> Result<FileMutationResult, String> {
    let path = &arguments.path;
    let content = &arguments.content;
    let full = workspace.resolve_write(path)?;
    let _guard = acquire_file_mutation_locks([full.clone()])?;
    let existed = full.is_file();
    let display_path = workspace.display_path(&full);
    // The existing content is only needed for the diff; degrade gracefully on non-UTF-8.
    let before = if existed {
        fs::read_to_string(&full).ok()
    } else {
        None
    };
    if existed {
        workspace.verify_existing_overwrite(&full, before.as_deref(), &display_path)?;
    }
    let changed = atomic_write_text(&full, content, before.as_deref())
        .map_err(|err| format!("Write file failed: {err}"))?;
    workspace.record_written_content(&full, content);
    let operation = if !changed {
        "noop"
    } else if existed {
        "overwrite"
    } else {
        "create"
    };
    let diff_omitted = existed && before.is_none();
    let file = if !changed {
        FileMutationFile {
            path: workspace.display_path(&full),
            operation: operation.to_string(),
            bytes_written: 0,
            additions: 0,
            removals: 0,
            diff: String::new(),
        }
    } else if diff_omitted {
        FileMutationFile {
            path: workspace.display_path(&full),
            operation: operation.to_string(),
            bytes_written: content.len() as u64,
            additions: 0,
            removals: 0,
            diff: String::new(),
        }
    } else {
        planned_file_result(workspace, full, operation, before.as_deref(), Some(content))?
    };
    let mut result = file_mutation_result(operation, vec![file]);
    result.target_touched = changed;
    if diff_omitted {
        result
            .warnings
            .push("Existing file content is not valid UTF-8; diff omitted.".to_string());
    }
    Ok(result)
}

pub fn edit_file(
    workspace: &impl FileWorkspace,
    arguments: &Value,
) -> Result<FileMutationResult, String> {
    let path = arguments
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "edit requires path".to_string())?;
    let edits_value = arguments
        .get("edits")
        .and_then(|v| v.as_array())
        .filter(|edits| !edits.is_empty())
        .ok_or_else(|| {
            "edit requires `edits`: a non-empty array of {old_string, new_string}".to_string()
        })?;
    // Parse the edits up front so a malformed entry fails before we touch disk.
    let parsed: Vec<(String, String)> = edits_value
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let old = e
                .get("old_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("edits[{i}] requires old_string"))?;
            let new = e
                .get("new_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("edits[{i}] requires new_string"))?;
            Ok((old.to_string(), new.to_string()))
        })
        .collect::<Result<_, String>>()?;

    let full = workspace.resolve_write(path)?;
    let _guard = acquire_file_mutation_locks([full.clone()])?;
    if !full.is_file() {
        return Err(format!("不是可编辑的文件: {path}"));
    }

    let content = fs::read_to_string(&full).map_err(|err| format!("Read file failed: {err}"))?;
    let display_path = workspace.display_path(&full);
    workspace.verify_existing_write(&full, Some(&content), &display_path)?;
    // 行尾归一后再匹配：模型给的 old_string 通常是 LF，而文件可能是 CRLF（Windows 高频），
    // 直接字面 `contains` 会 0 命中。统一归一到 LF 做匹配/替换；写回时 atomic_write_text
    // 依据原文件把 LF 还原成 CRLF（并保留 BOM），磁盘行尾风格不变。
    let normalized_content = normalize_line_endings(&content, "\n");
    // Apply edits in order through a 4-stage indentation-aware replacer ladder:
    // 1. Exact literal match
    // 2. Line-trimmed match (ignoring trailing horizontal spaces/tabs)
    // 3. Indentation-flexible match (automatically shifting `new_string` by the matched block's indent delta)
    // 4. Inline cosmetic match (NFKC + smart quotes/dashes + horizontal-only space runs, never collapsing newlines)
    let mut working = normalized_content.clone();
    let mut warnings = Vec::new();
    let mut applied = 0usize;
    for (i, (old, new)) in parsed.iter().enumerate() {
        let normalized_old = normalize_line_endings(old, "\n");
        let normalized_new = normalize_line_endings(new, "\n");
        if normalized_old == normalized_new {
            warnings.push(format!(
                "edits[{i}]: old_string and new_string are identical; skipped."
            ));
            continue;
        }
        if normalized_old.is_empty() {
            return Err(format!("edits[{i}]: old_string is empty."));
        }
        match apply_staged_replacement(&working, &normalized_old, &normalized_new) {
            Ok(replaced) => {
                working = replaced;
                applied += 1;
            }
            Err(StagedReplaceError::Ambiguous { count, lines }) => {
                let locations = if lines.is_empty() {
                    String::new()
                } else {
                    let preview: Vec<String> = lines.iter().take(6).map(usize::to_string).collect();
                    let suffix = if lines.len() > 6 { ", ..." } else { "" };
                    format!(" (matching lines: {}{suffix})", preview.join(", "))
                };
                return Err(format!(
                    "edits[{i}]: old_string appears {count} times{locations}; extend it with surrounding context \
                     so it matches exactly one location (replace_all is no longer supported — list each \
                     occurrence as its own edit)."
                ));
            }
            Err(StagedReplaceError::NotFound { candidate_lines }) => {
                let hint = if candidate_lines.is_empty() {
                    String::new()
                } else {
                    let preview: Vec<String> = candidate_lines
                        .iter()
                        .take(5)
                        .map(usize::to_string)
                        .collect();
                    format!(
                        " Hint: similar anchor line found near line(s) {}; call `read` with `offset` around there.",
                        preview.join(", ")
                    )
                };
                return Err(format!(
                    "edits[{i}]: old_string not found in file. Re-read the file and copy an exact, \
                     contiguous snippet including its surrounding context.{hint}"
                ));
            }
        }
    }

    if applied == 0 {
        if warnings.is_empty() {
            warnings.push("No edits changed the file.".to_string());
        }
        return Ok(FileMutationResult {
            ok: true,
            operation: "edit".to_string(),
            target_touched: false,
            resolved_path: Some(display_path.clone()),
            files: vec![FileMutationFile {
                path: display_path,
                operation: "noop".to_string(),
                bytes_written: content.len() as u64,
                additions: 0,
                removals: 0,
                diff: String::new(),
            }],
            bytes_written: content.len() as u64,
            additions: 0,
            removals: 0,
            diff: String::new(),
            warnings,
            diagnostics: Vec::new(),
        });
    }

    atomic_write_text(&full, &working, Some(&content))
        .map_err(|err| format!("Write file failed: {err}"))?;
    workspace.record_written_content(&full, &working);
    let mut result = file_mutation_result(
        "edit",
        vec![planned_file_result(
            workspace,
            full,
            "edit",
            Some(&normalized_content),
            Some(&working),
        )?],
    );
    result.warnings.extend(warnings);
    Ok(result)
}

struct FileMutationLocks {
    active: Mutex<HashSet<PathBuf>>,
    ready: Condvar,
}

#[derive(Debug, PartialEq, Eq)]
enum StagedReplaceError {
    NotFound { candidate_lines: Vec<usize> },
    Ambiguous { count: usize, lines: Vec<usize> },
}

fn byte_offset_to_line(text: &str, byte_offset: usize) -> usize {
    text[..byte_offset.min(text.len())]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        + 1
}

fn split_lines_preserving_ranges(text: &str) -> Vec<(&str, usize, usize)> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for segment in text.split('\n') {
        let start = offset;
        let end = start + segment.len();
        out.push((segment, start, end));
        offset = end + 1;
    }
    out
}

fn trim_horizontal_end(line: &str) -> &str {
    line.trim_end_matches([' ', '\t'])
}

fn min_common_indent_spaces(lines: &[&str]) -> Option<usize> {
    // Reject mixed space/tab leading indentation so byte-based dedenting never slices mis-aligned tabs.
    let mut seen_char: Option<u8> = None;
    for line in lines {
        let trimmed = trim_horizontal_end(line);
        if trimmed.trim_start_matches([' ', '\t']).is_empty() {
            continue;
        }
        for &b in trimmed
            .as_bytes()
            .iter()
            .take_while(|&&b| b == b' ' || b == b'\t')
        {
            if let Some(prev) = seen_char {
                if prev != b {
                    return None;
                }
            } else {
                seen_char = Some(b);
            }
        }
    }
    lines
        .iter()
        .filter(|line| {
            !trim_horizontal_end(line)
                .trim_start_matches([' ', '\t'])
                .is_empty()
        })
        .map(|line| {
            line.bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count()
        })
        .min()
}

fn leading_indent_prefix(lines: &[&str], min_len: usize) -> String {
    lines
        .iter()
        .find(|line| {
            !trim_horizontal_end(line)
                .trim_start_matches([' ', '\t'])
                .is_empty()
        })
        .map(|line| {
            line.char_indices()
                .take_while(|&(idx, ch)| idx < min_len && (ch == ' ' || ch == '\t'))
                .map(|(_, ch)| ch)
                .collect()
        })
        .unwrap_or_default()
}

fn reindent_replacement(new_text: &str, old_min_indent: usize, target_prefix: &str) -> String {
    let has_trailing_nl = new_text.ends_with('\n');
    let body = new_text.strip_suffix('\n').unwrap_or(new_text);
    if body.is_empty() {
        return new_text.to_string();
    }
    let shifted: Vec<String> = body
        .split('\n')
        .map(|line| {
            if trim_horizontal_end(line)
                .trim_start_matches([' ', '\t'])
                .is_empty()
            {
                String::new()
            } else {
                let removable = line
                    .bytes()
                    .take_while(|&b| b == b' ' || b == b'\t')
                    .count()
                    .min(old_min_indent);
                format!("{target_prefix}{}", &line[removable..])
            }
        })
        .collect();
    let mut out = shifted.join("\n");
    if has_trailing_nl {
        out.push('\n');
    }
    out
}

/// Apply the 4-stage replacement ladder without ever collapsing newlines into spaces.
fn apply_staged_replacement(
    working: &str,
    old: &str,
    new: &str,
) -> Result<String, StagedReplaceError> {
    // Stage 1: Exact match.
    let mut exact_offsets = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = working[search_from..].find(old) {
        let pos = search_from + rel;
        exact_offsets.push(pos);
        search_from = pos + old.len().max(1);
    }
    if exact_offsets.len() > 1 {
        let lines = exact_offsets
            .iter()
            .map(|&off| byte_offset_to_line(working, off))
            .collect();
        return Err(StagedReplaceError::Ambiguous {
            count: exact_offsets.len(),
            lines,
        });
    }
    if exact_offsets.len() == 1 {
        return Ok(working.replacen(old, new, 1));
    }

    let old_has_trailing_nl = old.ends_with('\n');
    let old_body = old.strip_suffix('\n').unwrap_or(old);
    let old_lines: Vec<&str> = old_body.split('\n').collect();
    let work_lines = split_lines_preserving_ranges(working);

    if !old_lines.is_empty() && work_lines.len() >= old_lines.len() {
        let win_len = old_lines.len();
        let span_range = |start_idx: usize| -> std::ops::Range<usize> {
            let byte_start = work_lines[start_idx].1;
            let last_end = work_lines[start_idx + win_len - 1].2;
            let byte_end = if old_has_trailing_nl && last_end < working.len() {
                last_end + 1
            } else {
                last_end
            };
            byte_start..byte_end
        };

        // Stage 2: Line-trimmed match (ignores trailing horizontal spaces/tabs per line).
        let mut trimmed_hits = Vec::new();
        for start_idx in 0..=(work_lines.len() - win_len) {
            let matched = (0..win_len).all(|k| {
                trim_horizontal_end(work_lines[start_idx + k].0)
                    == trim_horizontal_end(old_lines[k])
            });
            if matched {
                trimmed_hits.push(start_idx);
            }
        }
        if trimmed_hits.len() > 1 {
            return Err(StagedReplaceError::Ambiguous {
                count: trimmed_hits.len(),
                lines: trimmed_hits.iter().map(|&i| i + 1).collect(),
            });
        }
        if trimmed_hits.len() == 1 {
            let range = span_range(trimmed_hits[0]);
            let mut updated = working.to_string();
            updated.replace_range(range, new);
            return Ok(updated);
        }

        // Stage 3: Indentation-flexible match with automatic `new` re-indentation.
        if let Some(old_min_indent) = min_common_indent_spaces(&old_lines) {
            let dedented_old: Vec<&str> = old_lines
                .iter()
                .map(|line| {
                    let trimmed = trim_horizontal_end(line);
                    if trimmed.trim_start_matches([' ', '\t']).is_empty() {
                        ""
                    } else {
                        &trimmed[old_min_indent.min(trimmed.len())..]
                    }
                })
                .collect();

            let mut indent_hits: Vec<(usize, String)> = Vec::new();
            for start_idx in 0..=(work_lines.len() - win_len) {
                let window_slice: Vec<&str> = work_lines[start_idx..start_idx + win_len]
                    .iter()
                    .map(|(line, _, _)| *line)
                    .collect();
                let Some(win_min_indent) = min_common_indent_spaces(&window_slice) else {
                    continue;
                };
                let matched = (0..win_len).all(|k| {
                    let trimmed = trim_horizontal_end(window_slice[k]);
                    let dedented = if trimmed.trim_start_matches([' ', '\t']).is_empty() {
                        ""
                    } else {
                        &trimmed[win_min_indent.min(trimmed.len())..]
                    };
                    dedented == dedented_old[k]
                });
                if matched {
                    let prefix = leading_indent_prefix(&window_slice, win_min_indent);
                    indent_hits.push((start_idx, prefix));
                }
            }
            if indent_hits.len() > 1 {
                return Err(StagedReplaceError::Ambiguous {
                    count: indent_hits.len(),
                    lines: indent_hits.iter().map(|(i, _)| i + 1).collect(),
                });
            }
            if let Some((hit_idx, target_prefix)) = indent_hits.into_iter().next() {
                let range = span_range(hit_idx);
                let adjusted_new = reindent_replacement(new, old_min_indent, &target_prefix);
                let mut updated = working.to_string();
                updated.replace_range(range, &adjusted_new);
                return Ok(updated);
            }
        }
    }

    // Stage 4: Inline cosmetic match (NFKC + smart quotes/dashes + horizontal-only space runs).
    match fuzzy_find_unique_inline(working, old) {
        Ok((range, trimmed_edges)) => {
            let replacement = match trimmed_edges {
                (false, false) => new,
                (trim_start, trim_end) => {
                    let s = if trim_start {
                        new.trim_start_matches([' ', '\t'])
                    } else {
                        new
                    };
                    if trim_end {
                        s.trim_end_matches([' ', '\t'])
                    } else {
                        s
                    }
                }
            };
            let mut updated = working.to_string();
            updated.replace_range(range, replacement);
            Ok(updated)
        }
        Err(StagedReplaceError::Ambiguous { count, lines }) => {
            Err(StagedReplaceError::Ambiguous { count, lines })
        }
        Err(StagedReplaceError::NotFound { .. }) => {
            let candidate_lines = find_anchor_line_candidates(&work_lines, &old_lines);
            Err(StagedReplaceError::NotFound { candidate_lines })
        }
    }
}

fn find_anchor_line_candidates(
    work_lines: &[(&str, usize, usize)],
    old_lines: &[&str],
) -> Vec<usize> {
    let Some(anchor) = old_lines.iter().map(|l| l.trim()).find(|l| l.len() >= 4) else {
        return Vec::new();
    };
    let anchor_lower = anchor.to_lowercase();
    work_lines
        .iter()
        .enumerate()
        .filter_map(|(idx, (line, _, _))| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            let lower = trimmed.to_lowercase();
            (lower == anchor_lower || lower.contains(&anchor_lower)).then_some(idx + 1)
        })
        .take(6)
        .collect()
}

/// One normalized character produced from the original text, plus the original
/// byte range it came from. Horizontal whitespace runs collapse to a single space
/// while newlines remain hard line boundaries.
struct NormChar {
    ch: char,
    start: usize,
    end: usize,
}

fn fuzzy_normalize_char(ch: char) -> Vec<char> {
    let mapped = match ch {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' => '"',
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
        | '\u{2212}' => '-',
        other => other,
    };
    mapped.to_string().nfkc().collect()
}

/// Horizontal whitespace only — `\n` is intentionally excluded so fuzzy matching
/// never collapses distinct lines into one space!
fn is_inline_whitespace(ch: char) -> bool {
    ch != '\n' && ch != '\r' && ch.is_whitespace()
}

fn build_normalized_inline(text: &str) -> (String, Vec<NormChar>) {
    let mut norm = String::new();
    let mut table: Vec<NormChar> = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((byte_idx, ch)) = chars.next() {
        if is_inline_whitespace(ch) {
            let start = byte_idx;
            let mut end = byte_idx + ch.len_utf8();
            while let Some(&(next_idx, next_ch)) = chars.peek() {
                if is_inline_whitespace(next_ch) {
                    end = next_idx + next_ch.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            norm.push(' ');
            table.push(NormChar {
                ch: ' ',
                start,
                end,
            });
            continue;
        }
        let end = byte_idx + ch.len_utf8();
        for mapped in fuzzy_normalize_char(ch) {
            norm.push(mapped);
            table.push(NormChar {
                ch: mapped,
                start: byte_idx,
                end,
            });
        }
    }
    (norm, table)
}

fn fuzzy_find_unique_inline(
    haystack: &str,
    needle: &str,
) -> Result<(std::ops::Range<usize>, (bool, bool)), StagedReplaceError> {
    let (norm_hay, hay_table) = build_normalized_inline(haystack);
    let (norm_needle, _needle_table) = build_normalized_inline(needle);
    let needle_trimmed = norm_needle.trim_matches(' ');
    if needle_trimmed.is_empty() {
        return Err(StagedReplaceError::NotFound {
            candidate_lines: Vec::new(),
        });
    }

    let find_all = |pat: &str| -> Vec<(usize, usize)> {
        let mut hits = Vec::new();
        let mut search_from = 0usize;
        while let Some(rel) = norm_hay[search_from..].find(pat) {
            let start = search_from + rel;
            let end = start + pat.len();
            hits.push((start, end));
            let step = norm_hay[start..].chars().next().map_or(1, char::len_utf8);
            search_from = start + step;
        }
        hits
    };

    // Prefer full `norm_needle` first so leading/trailing whitespace spans align 1:1 with `new`.
    let full_hits = find_all(&norm_needle);
    let (occurrences, trimmed_edges) = if !full_hits.is_empty() || norm_needle == needle_trimmed {
        (full_hits, (false, false))
    } else {
        (
            find_all(needle_trimmed),
            (norm_needle.starts_with(' '), norm_needle.ends_with(' ')),
        )
    };

    match occurrences.len() {
        0 => Err(StagedReplaceError::NotFound {
            candidate_lines: Vec::new(),
        }),
        1 => {
            let (norm_start, norm_end) = occurrences[0];
            Ok((
                map_norm_range_to_original(&hay_table, norm_start, norm_end),
                trimmed_edges,
            ))
        }
        n => {
            let lines = occurrences
                .iter()
                .map(|&(ns, ne)| {
                    let orig = map_norm_range_to_original(&hay_table, ns, ne);
                    byte_offset_to_line(haystack, orig.start)
                })
                .collect();
            Err(StagedReplaceError::Ambiguous { count: n, lines })
        }
    }
}

/// Map a byte range in the normalized string to the spanning original byte range
/// using the per-normalized-char alignment table.
fn map_norm_range_to_original(
    table: &[NormChar],
    norm_start: usize,
    norm_end: usize,
) -> std::ops::Range<usize> {
    let mut byte = 0usize;
    let mut first: Option<usize> = None;
    let mut last: Option<usize> = None;
    for (idx, nc) in table.iter().enumerate() {
        let ch_len = nc.ch.len_utf8();
        let ch_start = byte;
        let ch_end = byte + ch_len;
        // Overlap test against [norm_start, norm_end).
        if ch_start < norm_end && ch_end > norm_start {
            if first.is_none() {
                first = Some(idx);
            }
            last = Some(idx);
        }
        byte = ch_end;
        if byte >= norm_end {
            break;
        }
    }
    match (first, last) {
        (Some(f), Some(l)) => table[f].start..table[l].end,
        // Should not happen for a non-empty match; fall back to a no-op range.
        _ => 0..0,
    }
}

struct FileMutationLockGuard {
    paths: Vec<PathBuf>,
}

impl Drop for FileMutationLockGuard {
    fn drop(&mut self) {
        let Some(locks) = FILE_MUTATION_LOCKS.get() else {
            return;
        };
        let Ok(mut active) = locks.active.lock() else {
            return;
        };
        for path in &self.paths {
            active.remove(path);
        }
        locks.ready.notify_all();
    }
}

fn acquire_file_mutation_locks<I>(paths: I) -> Result<FileMutationLockGuard, String>
where
    I: IntoIterator<Item = PathBuf>,
{
    let locks = FILE_MUTATION_LOCKS.get_or_init(|| FileMutationLocks {
        active: Mutex::new(HashSet::new()),
        ready: Condvar::new(),
    });
    let mut paths = paths.into_iter().collect::<Vec<_>>();
    paths.sort();
    paths.dedup();
    let mut active = locks
        .active
        .lock()
        .map_err(|_| "File mutation lock is unavailable".to_string())?;
    while paths.iter().any(|path| active.contains(path)) {
        active = locks
            .ready
            .wait(active)
            .map_err(|_| "File mutation lock is unavailable".to_string())?;
    }
    for path in &paths {
        active.insert(path.clone());
    }
    Ok(FileMutationLockGuard { paths })
}

fn file_mutation_result(operation: &str, files: Vec<FileMutationFile>) -> FileMutationResult {
    let resolved_path = files
        .first()
        .filter(|_| files.len() == 1)
        .map(|file| file.path.clone());
    let bytes_written = files.iter().map(|file| file.bytes_written).sum();
    let additions = files.iter().map(|file| file.additions).sum();
    let removals = files.iter().map(|file| file.removals).sum();
    let diff = files
        .iter()
        .map(|file| file.diff.as_str())
        .filter(|diff| !diff.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    FileMutationResult {
        ok: true,
        operation: operation.to_string(),
        target_touched: true,
        resolved_path,
        files,
        bytes_written,
        additions,
        removals,
        diff,
        warnings: Vec::new(),
        diagnostics: Vec::new(),
    }
}

fn atomic_write_text(
    target: &Path,
    content: &str,
    existing_text: Option<&str>,
) -> Result<bool, String> {
    let mut text = content.to_string();
    if let Some(existing) = existing_text {
        if existing.contains("\r\n") {
            text = normalize_line_endings(&text, "\r\n");
        }
        if existing.starts_with(UTF8_BOM) && !text.starts_with(UTF8_BOM) {
            text = format!("{UTF8_BOM}{text}");
        }
    }
    if existing_text == Some(text.as_str()) {
        return Ok(false);
    }
    atomic_write_bytes(target, text.as_bytes(), existing_text)?;
    Ok(true)
}

fn normalize_line_endings(content: &str, target: &str) -> String {
    let lf = content.replace("\r\n", "\n").replace('\r', "\n");
    if target == "\r\n" {
        lf.replace('\n', "\r\n")
    } else {
        lf
    }
}

fn atomic_write_bytes(
    target: &Path,
    bytes: &[u8],
    existing_text: Option<&str>,
) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "Target path has no parent directory".to_string())?;
    fs::create_dir_all(parent).map_err(|err| format!("Create parent dirs failed: {err}"))?;
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let tmp = parent.join(format!(
        ".kivio-tmp-{}-{file_name}",
        Uuid::new_v4().simple()
    ));
    {
        let mut file =
            fs::File::create_new(&tmp).map_err(|err| format!("Create temp file failed: {err}"))?;
        file.write_all(bytes)
            .map_err(|err| format!("Write temp file failed: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("Sync temp file failed: {err}"))?;
    }
    #[cfg(unix)]
    if target.exists() {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(target) {
            let _ = fs::set_permissions(
                &tmp,
                fs::Permissions::from_mode(metadata.permissions().mode()),
            );
        }
    }
    // rename replaces existing files on Windows and Unix. Never unlink the
    // target first: failed commits must leave the previous content intact.
    for attempt in 0..3 {
        if let Some(expected) = existing_text {
            if !matches!(fs::read_to_string(target), Ok(actual) if actual == expected) {
                let _ = fs::remove_file(&tmp);
                return Err("Target changed during editing. Re-read it before retrying.".into());
            }
        }
        match fs::rename(&tmp, target) {
            Ok(()) => return Ok(()),
            Err(err) => {
                // Windows antivirus/open handles can briefly deny replacement.
                // Retry only those errors, using the same fully synced file.
                let retryable = matches!(
                    err.kind(),
                    std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock
                ) || (cfg!(windows)
                    && matches!(err.raw_os_error(), Some(5 | 32 | 33)));
                if retryable && attempt < 2 {
                    std::thread::sleep(std::time::Duration::from_millis(20 * (attempt + 1)));
                    continue;
                }
                return Err(format!(
                    "Replace file failed: {err}. Replacement content retained at {}",
                    tmp.display()
                ));
            }
        }
    }
    unreachable!()
}

fn planned_file_result(
    workspace: &impl FileWorkspace,
    path: PathBuf,
    operation: &str,
    before: Option<&str>,
    after: Option<&str>,
) -> Result<FileMutationFile, String> {
    let display_path = workspace.display_path(&path);
    let (diff, additions, removals) = unified_diff(&display_path, before, after);
    Ok(FileMutationFile {
        path: display_path,
        operation: operation.to_string(),
        bytes_written: after.map(|content| content.len() as u64).unwrap_or(0),
        additions,
        removals,
        diff,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffOpKind {
    Equal,
    Remove,
    Add,
}

#[derive(Debug)]
struct DiffOp<'a> {
    kind: DiffOpKind,
    text: &'a str,
}

fn unified_diff(path: &str, before: Option<&str>, after: Option<&str>) -> (String, usize, usize) {
    let old_lines = diff_lines(before.unwrap_or(""));
    let new_lines = diff_lines(after.unwrap_or(""));
    if old_lines == new_lines {
        return (String::new(), 0, 0);
    }

    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }

    let ops = build_diff_ops(&old_lines, &new_lines, prefix, old_end, new_end);

    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| op.kind != DiffOpKind::Equal)
        .map(|(idx, _)| idx)
        .collect();
    if changed.is_empty() {
        return (String::new(), 0, 0);
    }

    // Prefix sums of old/new lines consumed before each op index.
    let mut old_consumed = vec![0usize; ops.len() + 1];
    let mut new_consumed = vec![0usize; ops.len() + 1];
    for (idx, op) in ops.iter().enumerate() {
        old_consumed[idx + 1] = old_consumed[idx]
            + usize::from(matches!(op.kind, DiffOpKind::Equal | DiffOpKind::Remove));
        new_consumed[idx + 1] =
            new_consumed[idx] + usize::from(matches!(op.kind, DiffOpKind::Equal | DiffOpKind::Add));
    }

    // Group changed ops into hunks: runs separated by 7+ unchanged lines split.
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut group_start = changed[0];
    let mut group_last = changed[0];
    for &idx in &changed[1..] {
        if idx - group_last - 1 >= 7 {
            groups.push((group_start, group_last));
            group_start = idx;
        }
        group_last = idx;
    }
    groups.push((group_start, group_last));

    let old_header = if before.is_none() {
        "/dev/null".to_string()
    } else {
        format!("a/{path}")
    };
    let new_header = if after.is_none() {
        "/dev/null".to_string()
    } else {
        format!("b/{path}")
    };
    let mut out = String::new();
    out.push_str(&format!("--- {old_header}\n+++ {new_header}\n"));
    let mut additions = 0usize;
    let mut removals = 0usize;
    for (first, last) in groups {
        let hunk_start = first.saturating_sub(3);
        let hunk_end = (last + 4).min(ops.len());
        let old_count = old_consumed[hunk_end] - old_consumed[hunk_start];
        let new_count = new_consumed[hunk_end] - new_consumed[hunk_start];
        let old_start = if old_count == 0 {
            old_consumed[hunk_start]
        } else {
            old_consumed[hunk_start] + 1
        };
        let new_start = if new_count == 0 {
            new_consumed[hunk_start]
        } else {
            new_consumed[hunk_start] + 1
        };
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for op in &ops[hunk_start..hunk_end] {
            match op.kind {
                DiffOpKind::Equal => out.push_str(&format!(" {}\n", op.text)),
                DiffOpKind::Remove => {
                    removals += 1;
                    out.push_str(&format!("-{}\n", op.text));
                }
                DiffOpKind::Add => {
                    additions += 1;
                    out.push_str(&format!("+{}\n", op.text));
                }
            }
        }
    }
    (out, additions, removals)
}

fn build_diff_ops<'a>(
    old_lines: &'a [String],
    new_lines: &'a [String],
    prefix: usize,
    old_end: usize,
    new_end: usize,
) -> Vec<DiffOp<'a>> {
    let mut ops = Vec::with_capacity(old_lines.len() + new_lines.len());
    for line in &old_lines[..prefix] {
        ops.push(DiffOp {
            kind: DiffOpKind::Equal,
            text: line,
        });
    }
    let middle_old = &old_lines[prefix..old_end];
    let middle_new = &new_lines[prefix..new_end];
    // A disjoint rewrite has no common lines: emit its exact result directly.
    // Otherwise Myers preserves unchanged islands without allocating an N*M table.
    let old_set: HashSet<&str> = middle_old.iter().map(String::as_str).collect();
    if !middle_new
        .iter()
        .any(|line| old_set.contains(line.as_str()))
    {
        ops.extend(middle_old.iter().map(|text| DiffOp {
            kind: DiffOpKind::Remove,
            text,
        }));
        ops.extend(middle_new.iter().map(|text| DiffOp {
            kind: DiffOpKind::Add,
            text,
        }));
    } else {
        for change in
            similar::capture_diff_slices(similar::Algorithm::Myers, middle_old, middle_new)
        {
            if change.tag() == similar::DiffTag::Equal {
                ops.extend(middle_old[change.old_range()].iter().map(|text| DiffOp {
                    kind: DiffOpKind::Equal,
                    text,
                }));
            } else {
                ops.extend(middle_old[change.old_range()].iter().map(|text| DiffOp {
                    kind: DiffOpKind::Remove,
                    text,
                }));
                ops.extend(middle_new[change.new_range()].iter().map(|text| DiffOp {
                    kind: DiffOpKind::Add,
                    text,
                }));
            }
        }
    }
    for line in &old_lines[old_end..] {
        ops.push(DiffOp {
            kind: DiffOpKind::Equal,
            text: line,
        });
    }
    ops
}

fn diff_lines(content: &str) -> Vec<String> {
    if content.is_empty() {
        return Vec::new();
    }
    let normalized = content.replace("\r\n", "\n");
    let mut lines = normalized
        .split('\n')
        .map(str::to_string)
        .collect::<Vec<_>>();
    if normalized.ends_with('\n') {
        lines.pop();
    }
    lines
}

fn mutation_operation_label(operation: &str) -> &'static str {
    match operation {
        "create" => "Created",
        "overwrite" => "Overwrote",
        "edit" => "Updated",
        "delete" => "Deleted",
        "noop" => "No changes",
        _ => "Changed",
    }
}

pub fn list_dir(workspace: &impl FileWorkspace, arguments: &Value) -> Result<String, String> {
    let path = arguments
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or(".");
    let include_hidden = arguments
        .get("include_hidden")
        .or_else(|| arguments.get("includeHidden"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_entries = arguments
        .get("max_entries")
        .or_else(|| arguments.get("maxEntries"))
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(200)
        .clamp(1, MAX_LIST_ENTRIES);

    let dir = workspace.resolve_read(path)?;
    if !dir.is_dir() {
        return Err(format!("不是可列出的文件夹: {path}"));
    }

    let mut entries = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|err| format!("Read directory failed: {err}"))? {
        let entry = entry.map_err(|err| format!("Read directory entry failed: {err}"))?;
        let path = entry.path();
        if (!include_hidden && is_hidden_path(&path))
            || excluded_entry(
                workspace,
                &path,
                entry.file_type().map_or(true, |kind| kind.is_symlink()),
            )
        {
            continue;
        }
        let metadata = entry
            .metadata()
            .map_err(|err| format!("Read entry metadata failed: {err}"))?;
        entries.push(path_info(workspace, &path, &metadata)?);
    }

    entries.sort_by(|a, b| {
        a.get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .cmp(b.get("type").and_then(|v| v.as_str()).unwrap_or(""))
            .then_with(|| {
                a.get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .cmp(b.get("path").and_then(|v| v.as_str()).unwrap_or(""))
            })
    });
    let truncated = entries.len() > max_entries;
    entries.truncate(max_entries);

    format_json(json!({
        "path": workspace.display_path(&dir),
        "entries": entries,
        "truncated": truncated
    }))
}

pub fn glob_files(workspace: &impl FileWorkspace, arguments: &Value) -> Result<String, String> {
    let pattern = required_string(arguments, "pattern")?;
    validate_glob_pattern(pattern)?;
    let include_hidden = arguments
        .get("include_hidden")
        .or_else(|| arguments.get("includeHidden"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_results = arguments
        .get("max_results")
        .or_else(|| arguments.get("maxResults"))
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(200)
        .clamp(1, MAX_GLOB_RESULTS);
    let root = workspace.resolve_read(
        arguments
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("."),
    )?;
    if !root.is_dir() {
        return Err("glob_files path must be a directory".to_string());
    }

    let mut matched_paths = Vec::new();
    let (paths, walk_timed_out) = walk_paths_parallel(workspace, &root, true, include_hidden)?;
    for (path, mtime) in paths {
        let rel = relative_slash_path(&root, &path);
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if glob_match(pattern, &rel) || (!pattern.contains('/') && glob_match(pattern, file_name)) {
            matched_paths.push((path, mtime));
        }
    }
    let total_matched = matched_paths.len();
    let mut matches = Vec::new();
    for (path, _) in matched_paths.into_iter().take(max_results) {
        if let Ok(metadata) = fs::metadata(&path) {
            matches.push(path_info(workspace, &path, &metadata)?);
        }
    }

    format_json(json!({
        "pattern": pattern,
        "matches": matches,
        "truncated": total_matched > max_results || walk_timed_out
    }))
}

pub fn search_files(workspace: &impl FileWorkspace, arguments: &Value) -> Result<String, String> {
    // `query` 为主名；接受 `pattern` 作为别名——模型常受 grep/Claude Code 的 Grep 习惯影响
    // 传 `pattern`，否则要白白浪费一轮重试（和已有的 caseSensitive/maxResults 别名一致）。
    let query = arguments
        .get("query")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            arguments
                .get("pattern")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| "search_files requires query (or its alias pattern)".to_string())?;
    let search_root = workspace.resolve_read(
        arguments
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("."),
    )?;
    if !search_root.exists() {
        let display = arguments
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or(".");
        return Err(format!("search_files path not found: {display}"));
    }
    let case_sensitive = arguments
        .get("case_sensitive")
        .or_else(|| arguments.get("caseSensitive"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let include_hidden = arguments
        .get("include_hidden")
        .or_else(|| arguments.get("includeHidden"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let use_regex = arguments
        .get("regex")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_results = arguments
        .get("max_results")
        .or_else(|| arguments.get("maxResults"))
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(100)
        .clamp(1, MAX_SEARCH_MATCHES);
    let output_mode = arguments
        .get("output_mode")
        .or_else(|| arguments.get("outputMode"))
        .and_then(|v| v.as_str())
        .unwrap_or("content");
    if !matches!(output_mode, "content" | "files_with_matches" | "count") {
        return Err("output_mode must be one of: content, files_with_matches, count".to_string());
    }
    // Optional context lines emitted before/after each content match (default 0).
    let context = arguments
        .get("context")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(0);
    let glob = arguments
        .get("glob")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|g| !g.is_empty());
    // `*.{py,ts}` 花括号展开：把单个 glob 展开成多个候选 patterns，每个文件满足任一即通过。
    let glob_patterns: Vec<String> = glob.map(expand_glob_braces).unwrap_or_default();

    // 匹配器：regex 为可选（默认 false 走字面量子串，保持向后兼容的旧行为）。
    enum Matcher {
        Regex(regex::Regex),
        Literal(String),
    }
    let matcher = if use_regex {
        let re = regex::RegexBuilder::new(query)
            .case_insensitive(!case_sensitive)
            .build()
            .map_err(|err| format!("Invalid regex: {err}"))?;
        Matcher::Regex(re)
    } else if case_sensitive {
        Matcher::Literal(query.to_string())
    } else {
        Matcher::Literal(query.to_lowercase())
    };
    let is_match = |line: &str| -> bool {
        match &matcher {
            Matcher::Regex(re) => re.is_match(line),
            Matcher::Literal(needle) if case_sensitive => line.contains(needle.as_str()),
            Matcher::Literal(needle) => line.to_lowercase().contains(needle.as_str()),
        }
    };

    let (scan_root, paths, walk_truncated) = if search_root.is_dir() {
        let (walked, timed_out) =
            walk_paths_parallel(workspace, &search_root, true, include_hidden)?;
        (
            search_root.clone(),
            walked.into_iter().map(|(p, _)| p).collect::<Vec<_>>(),
            timed_out,
        )
    } else if search_root.is_file() {
        let scan_root = search_root
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        (scan_root, vec![search_root.clone()], false)
    } else {
        let display = workspace.display_path(&search_root);
        return Err(format!(
            "search_files path is neither a file nor a directory: {display}"
        ));
    };
    let mut files_scanned = 0usize;
    let mut content_matches = Vec::new();
    let mut files_with_matches = Vec::new();
    let mut counts = Vec::new();
    let mut limit_hit = false;

    'outer: for path in paths {
        if !path.is_file() {
            continue;
        }
        if !glob_patterns.is_empty() {
            let rel = relative_slash_path(&scan_root, &path);
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            let matches_any = glob_patterns
                .iter()
                .any(|p| glob_match(p, &rel) || (!p.contains('/') && glob_match(p, file_name)));
            if !matches_any {
                continue;
            }
        }
        let metadata = fs::metadata(&path).map_err(|err| format!("Read metadata failed: {err}"))?;
        if metadata.len() > MAX_SEARCH_FILE_BYTES {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        files_scanned += 1;
        let display = workspace.display_path(&path);
        let mut file_count = 0usize;
        let lines: Vec<&str> = content.lines().collect();
        for (idx, line) in lines.iter().enumerate() {
            if !is_match(line) {
                continue;
            }
            file_count += 1;
            if output_mode == "content" {
                let mut entry = json!({
                    "path": display,
                    "line": idx + 1,
                    "text": cap_grep_line(line),
                });
                if context > 0 {
                    let before_start = idx.saturating_sub(context);
                    let after_end = (idx + 1).saturating_add(context).min(lines.len());
                    let before: Vec<Value> = (before_start..idx)
                        .map(|i| json!({ "line": i + 1, "text": cap_grep_line(lines[i]) }))
                        .collect();
                    let after: Vec<Value> = ((idx + 1)..after_end)
                        .map(|i| json!({ "line": i + 1, "text": cap_grep_line(lines[i]) }))
                        .collect();
                    entry["before"] = json!(before);
                    entry["after"] = json!(after);
                }
                content_matches.push(entry);
                if content_matches.len() >= max_results {
                    limit_hit = true;
                    break 'outer;
                }
            }
        }
        if file_count > 0 {
            match output_mode {
                "files_with_matches" => {
                    files_with_matches.push(json!(display));
                    if files_with_matches.len() >= max_results {
                        limit_hit = true;
                        break 'outer;
                    }
                }
                "count" => {
                    counts.push(json!({ "path": display, "count": file_count }));
                    if counts.len() >= max_results {
                        limit_hit = true;
                        break 'outer;
                    }
                }
                _ => {}
            }
        }
    }

    let mut out = json!({
        "query": query,
        "regex": use_regex,
        "mode": output_mode,
        "files_scanned": files_scanned,
        "truncated": limit_hit,
        "walk_truncated": walk_truncated,
    });
    match output_mode {
        "files_with_matches" => {
            out["files"] = json!(files_with_matches);
        }
        "count" => {
            let total: u64 = counts.iter().filter_map(|c| c["count"].as_u64()).sum();
            out["counts"] = json!(counts);
            out["total"] = json!(total);
        }
        _ => {
            out["matches"] = json!(content_matches);
        }
    }
    format_json(out)
}

/// Cap a single grep output line at MAX_GREP_LINE_CHARS chars, appending a marker
/// when truncated. Counts by chars (not bytes) and respects char boundaries.
fn cap_grep_line(line: &str) -> String {
    if line.chars().count() <= MAX_GREP_LINE_CHARS {
        return line.to_string();
    }
    let truncated: String = line.chars().take(MAX_GREP_LINE_CHARS).collect();
    format!("{truncated}... [line truncated to {MAX_GREP_LINE_CHARS} chars]")
}

fn required_string<'a>(arguments: &'a Value, key: &str) -> Result<&'a str, String> {
    arguments
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{key} is required"))
}

fn format_json(value: Value) -> Result<String, String> {
    serde_json::to_string_pretty(&value)
        .map_err(|err| format!("Serialize tool result failed: {err}"))
}

fn validate_glob_pattern(pattern: &str) -> Result<(), String> {
    let pattern_path = Path::new(pattern);
    if pattern_path.is_absolute() {
        return Err(
            "glob_files pattern must be relative to the search path; put the directory in path instead."
                .to_string(),
        );
    }
    if pattern_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("glob_files pattern cannot contain '..'.".to_string());
    }
    Ok(())
}

fn path_info(
    workspace: &impl FileWorkspace,
    path: &Path,
    metadata: &fs::Metadata,
) -> Result<Value, String> {
    let kind = if metadata.is_dir() {
        "directory"
    } else if metadata.is_file() {
        "file"
    } else {
        "other"
    };
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs());
    Ok(json!({
        "path": workspace.display_path(path),
        "type": kind,
        "sizeBytes": metadata.len(),
        "modifiedAt": modified
    }))
}

fn is_hidden_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.starts_with('.'))
        .unwrap_or(false)
}

/// Walk a directory tree, honoring `.gitignore` (and `.ignore`, global gitignore,
/// parent ignores) via the `ignore` crate — the same engine ripgrep uses — so
/// grep/find skip `node_modules`, `target`, `dist`, etc. automatically. A small
/// hardcoded floor (`DEFAULT_IGNORED_DIRS`) is always skipped too, so repos with
/// no `.gitignore` still avoid the obvious noise. `include_hidden` toggles
/// dotfile visibility (gitignore is still respected either way, like `rg --hidden`).
/// Multi-threaded `.gitignore`-aware directory walk without the legacy 5,000-file
/// silent cutoff. Results are sorted by `(mtime DESC, path ASC)` so active files
/// surface first, and bounded by [`WALK_TIMEOUT`] to guard slow network mounts.
fn walk_paths_parallel(
    workspace: &impl FileWorkspace,
    root: &Path,
    recursive: bool,
    include_hidden: bool,
) -> Result<(Vec<(PathBuf, SystemTime)>, bool), String> {
    use std::sync::atomic::{AtomicBool, Ordering};

    let workspace = workspace.clone();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 4))
        .unwrap_or(2);
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(!include_hidden)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .require_git(false)
        .threads(threads)
        .max_depth(if recursive { None } else { Some(1) })
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            if excluded_entry(&workspace, entry.path(), entry.path_is_symlink()) {
                return false;
            }
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            if !is_dir {
                return true;
            }
            entry
                .file_name()
                .to_str()
                .map(|name| !DEFAULT_IGNORED_DIRS.contains(&name))
                .unwrap_or(true)
        });

    let started = Instant::now();
    let timed_out = Arc::new(AtomicBool::new(false));
    let collected: Arc<Mutex<Vec<(PathBuf, SystemTime)>>> = Arc::new(Mutex::new(Vec::new()));

    struct ThreadBatchFlush {
        target: Arc<Mutex<Vec<(PathBuf, SystemTime)>>>,
        items: Vec<(PathBuf, SystemTime)>,
    }
    impl ThreadBatchFlush {
        fn push(&mut self, item: (PathBuf, SystemTime)) {
            self.items.push(item);
            if self.items.len() >= 64 {
                self.flush();
            }
        }
        fn flush(&mut self) {
            if !self.items.is_empty() {
                if let Ok(mut out) = self.target.lock() {
                    out.append(&mut self.items);
                }
            }
        }
    }
    impl Drop for ThreadBatchFlush {
        fn drop(&mut self) {
            self.flush();
        }
    }

    builder.build_parallel().run(|| {
        let timed_out = timed_out.clone();
        let mut batch = ThreadBatchFlush {
            target: collected.clone(),
            items: Vec::with_capacity(64),
        };
        Box::new(move |result| {
            if started.elapsed() >= WALK_TIMEOUT {
                timed_out.store(true, Ordering::Relaxed);
                batch.flush();
                return ignore::WalkState::Quit;
            }
            let Ok(entry) = result else {
                return ignore::WalkState::Continue;
            };
            if entry.depth() == 0 {
                return ignore::WalkState::Continue;
            }
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(UNIX_EPOCH);
            batch.push((entry.into_path(), mtime));
            ignore::WalkState::Continue
        })
    });

    let mut out = match Arc::try_unwrap(collected) {
        Ok(mutex) => mutex.into_inner().unwrap_or_default(),
        Err(arc) => arc
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default(),
    };
    out.sort_by(|(pa, ma), (pb, mb)| mb.cmp(ma).then_with(|| pa.cmp(pb)));
    Ok((out, timed_out.load(Ordering::Relaxed)))
}

fn relative_slash_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// 展开 glob 花括号语法：`*.{py,ts}` → `["*.py", "*.ts"]`，`{a,b}/*.rs` → `["a/*.rs", "b/*.rs"]`。
/// 无花括号时直接返回单元素 Vec。嵌套花括号不支持（返回原始 pattern）。
fn expand_glob_braces(pattern: &str) -> Vec<String> {
    if let Some(open) = pattern.find('{') {
        if let Some(close) = pattern[open..].find('}') {
            let close = open + close;
            let prefix = &pattern[..open];
            let suffix = &pattern[close + 1..];
            let alternatives = &pattern[open + 1..close];
            return alternatives
                .split(',')
                .map(|alt| format!("{}{}{}", prefix, alt.trim(), suffix))
                .collect();
        }
    }
    vec![pattern.to_string()]
}

fn glob_match(pattern: &str, value: &str) -> bool {
    let pattern_parts: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let value_parts: Vec<&str> = value.split('/').filter(|part| !part.is_empty()).collect();
    glob_match_parts(&pattern_parts, &value_parts)
}

fn glob_match_parts(pattern: &[&str], value: &[&str]) -> bool {
    if pattern.is_empty() {
        return value.is_empty();
    }
    if pattern[0] == "**" {
        return glob_match_parts(&pattern[1..], value)
            || (!value.is_empty() && glob_match_parts(pattern, &value[1..]));
    }
    if value.is_empty() {
        return false;
    }
    segment_match(pattern[0], value[0]) && glob_match_parts(&pattern[1..], &value[1..])
}

fn segment_match(pattern: &str, value: &str) -> bool {
    let p = pattern.as_bytes();
    let v = value.as_bytes();
    let (mut pi, mut vi) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_match = 0usize;
    while vi < v.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == v[vi]) {
            pi += 1;
            vi += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            star_match = vi;
            pi += 1;
        } else if let Some(star_idx) = star {
            pi = star_idx + 1;
            star_match += 1;
            vi = star_match;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_edit_preserves_external_write() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("source");
        fs::write(&target, "changed by user").unwrap();
        assert!(atomic_write_bytes(&target, b"new", Some("stale"))
            .unwrap_err()
            .contains("changed"));
        assert_eq!(fs::read_to_string(target).unwrap(), "changed by user");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn truncate_head_matches_pi_semantics() {
        // Fits → untouched.
        assert_eq!(truncate_head(&["a", "b"]), (2, None));
        // Line budget wins when lines are short.
        let short: Vec<&str> = vec!["a"; TOOL_OUTPUT_MAX_LINES + 10];
        assert_eq!(
            truncate_head(&short),
            (TOOL_OUTPUT_MAX_LINES, Some(TruncatedBy::Lines))
        );
        // Byte budget wins when lines are long, and only whole lines come back.
        let long = "q".repeat(30 * 1024);
        let fat: Vec<&str> = vec![long.as_str(); 5];
        assert_eq!(truncate_head(&fat), (1, Some(TruncatedBy::Bytes)));
        // First line alone over budget → nothing kept.
        let huge = "q".repeat(TOOL_OUTPUT_MAX_BYTES + 1);
        assert_eq!(
            truncate_head(&[huge.as_str(), "tail"]),
            (0, Some(TruncatedBy::Bytes))
        );
        assert_eq!(truncate_head(&[]), (0, None));
    }

    #[test]
    fn cap_grep_line_truncates_long_lines() {
        let short = "abc";
        assert_eq!(cap_grep_line(short), short);
        let long: String = "x".repeat(MAX_GREP_LINE_CHARS + 50);
        let capped = cap_grep_line(&long);
        assert!(capped.starts_with(&"x".repeat(MAX_GREP_LINE_CHARS)));
        assert!(capped.contains("line truncated"));
        assert_eq!(
            capped.chars().filter(|c| *c == 'x').count(),
            MAX_GREP_LINE_CHARS
        );
    }

    #[test]
    fn expand_glob_braces_splits_alternatives() {
        assert_eq!(
            expand_glob_braces("*.{py,ts}"),
            vec!["*.py".to_string(), "*.ts".to_string()]
        );
        assert_eq!(
            expand_glob_braces("src/{a,b,c}.rs"),
            vec![
                "src/a.rs".to_string(),
                "src/b.rs".to_string(),
                "src/c.rs".to_string()
            ]
        );
        assert_eq!(expand_glob_braces("*.rs"), vec!["*.rs".to_string()]);
        assert_eq!(expand_glob_braces("*.{rs}"), vec!["*.rs".to_string()]);
    }

    #[test]
    fn diff_counts_match_lcs_for_repeated_lines_and_empty_files() {
        // Independent small-input oracle, including ambiguous repeated lines.
        let sequences: Vec<String> = (0..=5)
            .flat_map(|len| {
                (0..(1usize << len)).map(move |bits| {
                    (0..len)
                        .map(|i| if bits & (1 << i) == 0 { "a\n" } else { "b\n" })
                        .collect()
                })
            })
            .collect();
        for old in &sequences {
            for new in &sequences {
                let a: Vec<_> = old.lines().collect();
                let b: Vec<_> = new.lines().collect();
                let mut lcs = vec![vec![0usize; b.len() + 1]; a.len() + 1];
                for i in 0..a.len() {
                    for j in 0..b.len() {
                        lcs[i + 1][j + 1] = if a[i] == b[j] {
                            lcs[i][j] + 1
                        } else {
                            lcs[i][j + 1].max(lcs[i + 1][j])
                        };
                    }
                }
                let (_, additions, removals) = unified_diff("repeat.txt", Some(old), Some(new));
                let common = lcs[a.len()][b.len()];
                assert_eq!(
                    (additions, removals),
                    (b.len() - common, a.len() - common),
                    "{old:?} -> {new:?}"
                );
            }
        }
    }

    #[test]
    fn diff_large_disjoint_rewrite_has_exact_counts() {
        let old = (0..10_000)
            .map(|i| format!("old {i}\n"))
            .collect::<String>();
        let new = (0..10_000)
            .map(|i| format!("new {i}\n"))
            .collect::<String>();
        let (diff, additions, removals) = unified_diff("rewrite.txt", Some(&old), Some(&new));
        assert_eq!((additions, removals), (10_000, 10_000));
        assert_eq!(diff.matches("@@ -").count(), 1);
        assert!(diff.contains("-old 9999\n") && diff.contains("+new 9999\n"));
    }

    #[test]
    fn failed_file_commit_preserves_target_and_reports_recovery_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), "original").unwrap();
        let error = atomic_write_bytes(&target, b"replacement", None).unwrap_err();
        assert_eq!(fs::read_to_string(target.join("keep")).unwrap(), "original");
        let recovery = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".kivio-tmp-")
            })
            .expect("failed commit must retain the complete replacement");
        assert_eq!(fs::read(recovery.path()).unwrap(), b"replacement");
        assert!(error.contains(recovery.path().to_string_lossy().as_ref()));
    }

    #[derive(Clone)]
    struct TrackedTestWorkspace {
        root: PathBuf,
        tracker: Arc<FileReadTracker>,
    }

    impl FileWorkspace for TrackedTestWorkspace {
        fn resolve_read(&self, path: &str) -> Result<PathBuf, String> {
            let p = self.root.join(path);
            fs::canonicalize(&p).map_err(|e| e.to_string())
        }
        fn resolve_write(&self, path: &str) -> Result<PathBuf, String> {
            let p = self.root.join(path);
            if p.exists() {
                fs::canonicalize(&p).map_err(|e| e.to_string())
            } else {
                Ok(p)
            }
        }
        fn display_path(&self, path: &Path) -> String {
            path.strip_prefix(&self.root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/")
        }
        fn excluded(&self, _path: &Path) -> bool {
            false
        }
        fn record_read_content(&self, resolved: &Path, content: Option<&str>) {
            self.record_read_window(resolved, content, true);
        }
        fn record_read_window(&self, resolved: &Path, content: Option<&str>, fully_read: bool) {
            match content {
                Some(text) => self
                    .tracker
                    .record_content_window(resolved, text, fully_read),
                None => self.tracker.record_disk_file_window(resolved, fully_read),
            }
        }
        fn record_written_content(&self, resolved: &Path, content: &str) {
            self.tracker.record_content(resolved, content);
        }
        fn verify_existing_write(
            &self,
            resolved: &Path,
            current_disk_content: Option<&str>,
            display_path: &str,
        ) -> Result<(), String> {
            self.tracker.verify_existing_write_mode(
                resolved,
                current_disk_content,
                display_path,
                false,
            )
        }
        fn verify_existing_overwrite(
            &self,
            resolved: &Path,
            current_disk_content: Option<&str>,
            display_path: &str,
        ) -> Result<(), String> {
            self.tracker.verify_existing_write_mode(
                resolved,
                current_disk_content,
                display_path,
                true,
            )
        }
        fn take_subdirectory_instructions(&self, resolved_file: &Path) -> Option<String> {
            self.tracker.take_subdirectory_instructions(resolved_file)
        }
    }

    #[test]
    fn file_read_tracker_blocks_unread_or_externally_modified_overwrites_and_loads_subdir_agents_md(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("AGENTS.md"), "Subrule: keep handlers pure.").unwrap();
        fs::write(sub.join("mod.rs"), "pub fn v1() {}\n").unwrap();

        let ws = TrackedTestWorkspace {
            root: root.clone(),
            tracker: FileReadTracker::new(Some(root.clone())),
        };

        // 1. Editing or overwriting an existing unread file is rejected.
        let err = edit_file(
            &ws,
            &json!({"path": "sub/mod.rs", "edits": [{"old_string": "v1", "new_string": "v2"}]}),
        )
        .unwrap_err();
        assert!(err.contains("has not been read in this session"), "{err}");

        // 2. Reading records freshness AND surfaces subdirectory AGENTS.md once.
        let first_read = read_file(&ws, &json!({"path": "sub/mod.rs"})).unwrap();
        assert!(first_read
            .warnings
            .iter()
            .any(|w| w.contains("Subrule: keep handlers pure.")));
        let second_read = read_file(&ws, &json!({"path": "sub/mod.rs"})).unwrap();
        assert!(second_read.warnings.is_empty());

        // 3. Edit now succeeds and updates the tracker hash.
        edit_file(
            &ws,
            &json!({"path": "sub/mod.rs", "edits": [{"old_string": "v1", "new_string": "v2"}]}),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(sub.join("mod.rs")).unwrap(),
            "pub fn v2() {}\n"
        );

        // 4. External modification invalidates the session stamp until re-read.
        fs::write(sub.join("mod.rs"), "pub fn external_user_change() {}\n").unwrap();
        let stale_err = write_file(
            &ws,
            &WriteArgs {
                path: "sub/mod.rs".into(),
                content: "pub fn clobber() {}\n".into(),
            },
        )
        .unwrap_err();
        assert!(stale_err.contains("modified externally"), "{stale_err}");
    }

    #[test]
    fn staged_replacer_reindents_replacement_and_reports_anchor_line_hints() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let file = root.join("sample.py");
        let original = "class Worker:\n    def run(self):\n        value = compute()\n        return value + 1\n";
        fs::write(&file, original).unwrap();
        let ws = TrackedTestWorkspace {
            root: root.clone(),
            tracker: FileReadTracker::new(None),
        };
        read_file(&ws, &json!({"path": "sample.py"})).unwrap();

        // Model omits the 4-space class indentation in both old_string and new_string.
        edit_file(
            &ws,
            &json!({
                "path": "sample.py",
                "edits": [{
                    "old_string": "def run(self):\n    value = compute()\n    return value + 1",
                    "new_string": "def run(self):\n    value = compute()\n    if value < 0:\n        return 0\n    return value + 2"
                }]
            }),
        )
        .unwrap();

        let updated = fs::read_to_string(&file).unwrap();
        assert_eq!(
            updated,
            "class Worker:\n    def run(self):\n        value = compute()\n        if value < 0:\n            return 0\n        return value + 2\n"
        );

        // Mismatched tail should report anchor line hint around line 2 ("def run(self):").
        let miss = edit_file(
            &ws,
            &json!({
                "path": "sample.py",
                "edits": [{
                    "old_string": "def run(self):\n    nonexistent_call()",
                    "new_string": "def run(self):\n    pass"
                }]
            }),
        )
        .unwrap_err();
        assert!(miss.contains("near line(s) 2"), "{miss}");
    }

    #[test]
    fn parallel_glob_scans_beyond_five_thousand_files_without_silent_cutoff() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        for bucket in 0..52 {
            let sub = root.join(format!("b{bucket:02}"));
            fs::create_dir_all(&sub).unwrap();
            for item in 0..100 {
                fs::write(sub.join(format!("f{item:02}.txt")), "needle").unwrap();
            }
        }
        fs::write(root.join("z_special_target.rs"), "fn target_hit() {}\n").unwrap();
        let ws = TrackedTestWorkspace {
            root: root.clone(),
            tracker: FileReadTracker::new(None),
        };
        let glob = glob_files(&ws, &json!({"pattern": "*.rs"})).unwrap();
        assert!(
            glob.contains("z_special_target.rs"),
            "file past 5,200 siblings must not be silently dropped: {glob}"
        );
    }

    #[test]
    fn stage_four_cosmetic_replace_preserves_leading_indentation_and_partial_read_blocks_full_overwrite(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let py = root.join("greet.py");
        fs::write(
            &py,
            "def greet():\n    msg = \u{201C}hello\u{201D}\n    return msg\n",
        )
        .unwrap();
        let ws = TrackedTestWorkspace {
            root: root.clone(),
            tracker: FileReadTracker::new(None),
        };
        // Partial window read (limit=2) allows targeted `edit` but blocks blind full-file `write`.
        let partial =
            read_file(&ws, &json!({"path": "greet.py", "offset": 1, "limit": 2})).unwrap();
        assert!(!partial.resolved_path.starts_with(r"\\?\"));

        let overwrite_err = write_file(
            &ws,
            &WriteArgs {
                path: "greet.py".into(),
                content: "def greet():\n    return 'wiped'\n".into(),
            },
        )
        .unwrap_err();
        assert!(
            overwrite_err.contains("partially read") || overwrite_err.contains("has not been read"),
            "expected partial-read overwrite guard, got: {overwrite_err}"
        );

        // Stage 4 smart-quote cosmetic match must NOT double the 4-space indentation!
        edit_file(
            &ws,
            &json!({
                "path": "greet.py",
                "edits": [{
                    "old_string": "    msg = \"hello\"",
                    "new_string": "    msg = \"goodbye\""
                }]
            }),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&py).unwrap(),
            "def greet():\n    msg = \"goodbye\"\n    return msg\n"
        );
    }
}
