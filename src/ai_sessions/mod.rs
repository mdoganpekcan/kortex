//! Lightweight local AI coding session watcher (Antigravity, Claude Code, Codex, Copilot).
//!
//! Reads only session metadata and status from local transcript files — prompts,
//! replies, thinking blocks, and tool arguments are never retained or displayed.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::events::{AppEvent, EventSender};

const POLL_SECS: u64 = 4;
const QUOTA_OK_TICKS: u64 = 30; // 120 seconds
const QUOTA_FAIL_TICKS: u64 = 225; // 15 minutes
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_AGE_SECS: u64 = 3 * 3600;
const AGY_BUSY_AGE_SECS: u64 = 180;
const OTHER_BUSY_AGE_SECS: u64 = 20;
const MAX_SESSIONS: usize = 12;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_TAIL_BYTES: usize = 64 * 1024;
const MAX_ANNOTATION_BYTES: u64 = 64 * 1024;
const MAX_TITLE_CHARS: usize = 60;

const GLYPH_AI: char = '\u{E99A}';
const GLYPH_ERR: char = '\u{E783}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Busy,
    Done,
    Failed,
    Idle,
}

impl SessionStatus {
    pub fn is_busy(self) -> bool {
        self == SessionStatus::Busy
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiSession {
    pub id: String,
    pub tool: String,
    pub title: String,
    pub model: Option<String>,
    pub last_tool: Option<String>,
    pub status: SessionStatus,
    pub updated_unix: u64,
}

impl AiSession {
    pub fn badge(&self) -> &'static str {
        match self.tool.as_str() {
            "antigravity" => "AGY",
            "claude" => "CLD",
            "codex" => "CDX",
            "copilot" => "CPL",
            _ => "AI",
        }
    }
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

fn mtime_unix(meta: &fs::Metadata) -> Option<u64> {
    meta.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn sanitize_label(raw: &str, max_chars: usize) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Scans all supported local AI coding tool session folders under the user's home directory.
pub fn scan_sessions() -> Vec<AiSession> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    scan_sessions_in(&home, now_unix())
}

/// Pure testable scanner given a `home` directory and current Unix timestamp.
pub fn scan_sessions_in(home: &Path, now: u64) -> Vec<AiSession> {
    let cutoff = now.saturating_sub(MAX_AGE_SECS);
    let mut out = Vec::new();

    collect_antigravity(&home.join(".gemini").join("antigravity"), cutoff, now, &mut out);
    collect_antigravity(&home.join(".gemini").join("antigravity-cli"), cutoff, now, &mut out);
    collect_claude(&home.join(".claude").join("projects"), cutoff, now, &mut out);
    collect_codex(&home.join(".codex").join("sessions"), cutoff, now, &mut out);
    collect_copilot(&home.join(".copilot").join("session-state"), cutoff, now, &mut out);

    // Deduplicate by id keeping the freshest entry.
    out.sort_by(|a, b| b.updated_unix.cmp(&a.updated_unix));
    let mut seen = std::collections::HashSet::new();
    out.retain(|s| seen.insert(s.id.clone()));

    // Sort Busy first, then newest first.
    out.sort_by(|a, b| b.status.is_busy().cmp(&a.status.is_busy()).then_with(|| b.updated_unix.cmp(&a.updated_unix)));
    out.truncate(MAX_SESSIONS);
    out
}

fn collect_antigravity(root: &Path, cutoff: u64, now: u64, out: &mut Vec<AiSession>) {
    let brain = root.join("brain");
    let Ok(dirs) = fs::read_dir(&brain) else {
        return;
    };
    for entry in dirs.flatten() {
        let conv_id = entry.file_name().to_string_lossy().to_string();
        if conv_id.is_empty() || conv_id.starts_with('.') {
            continue;
        }
        let transcript = entry.path().join(".system_generated").join("logs").join("transcript.jsonl");
        let Ok(meta) = fs::metadata(&transcript) else {
            continue;
        };
        let Some(updated) = mtime_unix(&meta) else {
            continue;
        };
        if updated <= cutoff {
            continue;
        }
        if !is_agy_user_conversation(&transcript) {
            continue;
        }
        let ann_path = root.join("annotations").join(format!("{conv_id}.pbtxt"));
        let (archived, ann_title) = read_pbtxt_annotation(&ann_path);
        if archived {
            continue;
        }
        let details = parse_agy_tail(&transcript, meta.len());
        let age = now.saturating_sub(updated);
        let status = if details.in_flight && age < AGY_BUSY_AGE_SECS {
            SessionStatus::Busy
        } else if details.outcome == Some(AgyOutcome::Failed) {
            SessionStatus::Failed
        } else if details.outcome == Some(AgyOutcome::Done) {
            SessionStatus::Done
        } else {
            SessionStatus::Idle
        };
        let short_id: String = conv_id.chars().take(6).collect();
        let title = ann_title.unwrap_or_else(|| format!("antigravity-{short_id}"));
        out.push(AiSession {
            id: format!("antigravity:{conv_id}"),
            tool: "antigravity".to_string(),
            title,
            model: details.model,
            last_tool: details.last_tool,
            status,
            updated_unix: updated,
        });
    }
}

fn read_first_line(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    while buf.len() < MAX_HEADER_BYTES {
        let n = f.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        if let Some(pos) = chunk[..n].iter().position(|&b| b == b'\n') {
            buf.extend_from_slice(&chunk[..pos]);
            let s = String::from_utf8_lossy(&buf);
            return Some(s.trim_start_matches('\u{FEFF}').to_string());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    None
}

fn is_agy_user_conversation(path: &Path) -> bool {
    let Some(line) = read_first_line(path) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<Value>(&line) else {
        return false;
    };
    v.get("type").and_then(Value::as_str) == Some("USER_INPUT")
        || v.get("source").and_then(Value::as_str) == Some("USER_EXPLICIT")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgyOutcome {
    Done,
    Failed,
}

#[derive(Default)]
struct AgyDetails {
    model: Option<String>,
    last_tool: Option<String>,
    in_flight: bool,
    outcome: Option<AgyOutcome>,
}

fn parse_agy_tail(path: &Path, len: u64) -> AgyDetails {
    let Ok(mut f) = File::open(path) else {
        return AgyDetails::default();
    };
    let start = len.saturating_sub(MAX_TAIL_BYTES as u64);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return AgyDetails::default();
    }
    let mut buf = Vec::with_capacity((len - start) as usize);
    if f.read_to_end(&mut buf).is_err() || buf.is_empty() {
        return AgyDetails::default();
    }

    let last_nl = match buf.iter().rposition(|&b| b == b'\n') {
        Some(pos) => pos,
        None => {
            return AgyDetails { in_flight: true, ..Default::default() };
        }
    };
    let has_trailing_partial = last_nl + 1 < buf.len();
    let parse_from = if start > 0 {
        buf[..=last_nl].iter().position(|&b| b == b'\n').map(|p| p + 1).unwrap_or(0)
    } else {
        0
    };

    let mut details = AgyDetails::default();
    let slice = &buf[parse_from..last_nl];
    for raw_line in slice.split(|&b| b == b'\n') {
        if raw_line.is_empty() {
            continue;
        }
        let line = if parse_from == 0 && start == 0 {
            raw_line.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw_line)
        } else {
            raw_line
        };
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("USER_INPUT") => {
                details.in_flight = true;
                details.outcome = None;
            }
            Some("PLANNER_RESPONSE") => {
                if let Some(m) = v.get("model").and_then(Value::as_str).and_then(|s| sanitize_label(s, 40)) {
                    details.model = Some(m);
                }
                let mut has_tool_calls = false;
                if let Some(arr) = v.get("tool_calls").and_then(Value::as_array) {
                    if !arr.is_empty() {
                        has_tool_calls = true;
                        for tc in arr {
                            if let Some(name) = tc.get("name").and_then(Value::as_str).and_then(|s| sanitize_label(s, 40)) {
                                details.last_tool = Some(name);
                            }
                        }
                    }
                }
                match v.get("status").and_then(Value::as_str) {
                    Some("ERROR") => {
                        details.in_flight = false;
                        details.outcome = Some(AgyOutcome::Failed);
                    }
                    Some("RUNNING") => {
                        details.in_flight = true;
                        details.outcome = None;
                    }
                    _ if has_tool_calls => {
                        details.in_flight = true;
                        details.outcome = None;
                    }
                    _ => {
                        details.in_flight = false;
                        details.outcome = Some(AgyOutcome::Done);
                    }
                }
            }
            Some("ERROR_MESSAGE") => {
                details.in_flight = false;
                details.outcome = Some(AgyOutcome::Failed);
            }
            _ => {}
        }
    }

    if has_trailing_partial {
        details.in_flight = true;
        details.outcome = None;
    }
    details
}

fn read_pbtxt_annotation(path: &Path) -> (bool, Option<String>) {
    let Ok(meta) = fs::metadata(path) else {
        return (false, None);
    };
    if meta.len() == 0 || meta.len() > MAX_ANNOTATION_BYTES {
        return (false, None);
    }
    let Ok(text) = fs::read_to_string(path) else {
        return (false, None);
    };
    parse_pbtxt_annotation(&text)
}

/// Scans top-level protobuf text fields while skipping quoted strings and nested messages.
fn parse_pbtxt_annotation(text: &str) -> (bool, Option<String>) {
    let s = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut depth = 0usize;
    let mut archived = false;
    let mut title: Option<String> = None;

    let skip_ws_comments = |idx: &mut usize| {
        while *idx < chars.len() {
            if chars[*idx].is_whitespace() {
                *idx += 1;
            } else if chars[*idx] == '#' {
                while *idx < chars.len() && chars[*idx] != '\n' {
                    *idx += 1;
                }
            } else {
                break;
            }
        }
    };

    let read_quoted = |idx: &mut usize, decode: bool| -> Option<String> {
        let q = chars[*idx];
        *idx += 1;
        let mut out = if decode { Some(String::new()) } else { None };
        while *idx < chars.len() {
            let c = chars[*idx];
            *idx += 1;
            if c == q {
                return out;
            }
            if c == '\\' && *idx < chars.len() {
                let esc = chars[*idx];
                *idx += 1;
                if let Some(buf) = out.as_mut() {
                    match esc {
                        'n' => buf.push('\n'),
                        'r' => buf.push('\r'),
                        't' => buf.push('\t'),
                        '\\' => buf.push('\\'),
                        '"' => buf.push('"'),
                        '\'' => buf.push('\''),
                        other => buf.push(other),
                    }
                }
            } else if let Some(buf) = out.as_mut() {
                buf.push(c);
            }
        }
        out
    };

    while i < chars.len() {
        skip_ws_comments(&mut i);
        if i >= chars.len() {
            break;
        }
        let c = chars[i];
        if c == '{' {
            depth += 1;
            i += 1;
            continue;
        }
        if c == '}' {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            let _ = read_quoted(&mut i, false);
            continue;
        }
        if depth == 0 && (c.is_ascii_alphabetic() || c == '_') {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let key: String = chars[start..i].iter().collect();
            skip_ws_comments(&mut i);
            if i < chars.len() && chars[i] == ':' {
                i += 1;
                skip_ws_comments(&mut i);
                if i < chars.len() && chars[i] == '{' {
                    depth += 1;
                    i += 1;
                } else if key == "archived" && i < chars.len() {
                    let vs = i;
                    while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                        i += 1;
                    }
                    let val: String = chars[vs..i].iter().collect();
                    if val.eq_ignore_ascii_case("true") || val == "1" {
                        archived = true;
                    } else if val.eq_ignore_ascii_case("false") || val == "0" {
                        archived = false;
                    }
                } else if key == "title" && i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
                    let mut combined = String::new();
                    while i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
                        if let Some(part) = read_quoted(&mut i, true) {
                            combined.push_str(&part);
                        }
                        skip_ws_comments(&mut i);
                    }
                    if let Some(clean) = sanitize_label(&combined, MAX_TITLE_CHARS) {
                        title = Some(clean);
                    }
                }
            }
            continue;
        }
        i += 1;
    }

    (archived, title)
}

fn collect_claude(projects_dir: &Path, cutoff: u64, now: u64, out: &mut Vec<AiSession>) {
    let Ok(projects) = fs::read_dir(projects_dir) else {
        return;
    };
    for proj in projects.flatten() {
        let proj_name = proj.file_name().to_string_lossy().to_string();
        let Ok(files) = fs::read_dir(proj.path()) else {
            continue;
        };
        for f in files.flatten() {
            let p = f.path();
            if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(meta) = f.metadata() else {
                continue;
            };
            let Some(updated) = mtime_unix(&meta) else {
                continue;
            };
            if updated <= cutoff {
                continue;
            }
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("session");
            let short: String = stem.chars().take(6).collect();
            let status = if now.saturating_sub(updated) < OTHER_BUSY_AGE_SECS {
                SessionStatus::Busy
            } else {
                SessionStatus::Idle
            };
            out.push(AiSession {
                id: format!("claude:{stem}"),
                tool: "claude".to_string(),
                title: format!("{} ({short})", sanitize_label(&proj_name, 30).unwrap_or_else(|| "claude".into())),
                model: None,
                last_tool: None,
                status,
                updated_unix: updated,
            });
        }
    }
}

fn collect_codex(dir: &Path, cutoff: u64, now: u64, out: &mut Vec<AiSession>) {
    walk_jsonl(dir, 0, 4, cutoff, now, "codex", out);
}

fn walk_jsonl(dir: &Path, depth: u8, max_depth: u8, cutoff: u64, now: u64, tool: &str, out: &mut Vec<AiSession>) {
    if depth > max_depth {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk_jsonl(&p, depth + 1, max_depth, cutoff, now, tool, out);
        } else if ft.is_file() && p.extension().and_then(|x| x.to_str()) == Some("jsonl") {
            let Ok(meta) = e.metadata() else {
                continue;
            };
            let Some(updated) = mtime_unix(&meta) else {
                continue;
            };
            if updated <= cutoff {
                continue;
            }
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("session");
            let short: String = stem.chars().take(12).collect();
            let status = if now.saturating_sub(updated) < OTHER_BUSY_AGE_SECS {
                SessionStatus::Busy
            } else {
                SessionStatus::Idle
            };
            out.push(AiSession {
                id: format!("{tool}:{stem}"),
                tool: tool.to_string(),
                title: format!("{tool}-{short}"),
                model: None,
                last_tool: None,
                status,
                updated_unix: updated,
            });
        }
    }
}

fn collect_copilot(dir: &Path, cutoff: u64, now: u64, out: &mut Vec<AiSession>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let events = e.path().join("events.jsonl");
        let Ok(meta) = fs::metadata(&events) else {
            continue;
        };
        let Some(updated) = mtime_unix(&meta) else {
            continue;
        };
        if updated <= cutoff {
            continue;
        }
        let short: String = name.chars().take(10).collect();
        let status = if now.saturating_sub(updated) < OTHER_BUSY_AGE_SECS {
            SessionStatus::Busy
        } else {
            SessionStatus::Idle
        };
        out.push(AiSession {
            id: format!("copilot:{name}"),
            tool: "copilot".to_string(),
            title: format!("copilot-{short}"),
            model: None,
            last_tool: None,
            status,
            updated_unix: updated,
        });
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaBucket {
    /// Short label e.g. "Gemini 5h", "Gemini 7d", "Claude/GPT 5h", "Claude/GPT 7d".
    pub label: String,
    /// Remaining quota percentage (0..=100).
    pub remaining_pct: u8,
    /// Optional UTC Unix timestamp when this bucket resets (epoch/1970 ignored).
    pub reset_unix: Option<i64>,
}

/// Formats a reset countdown relative to `now_unix` (e.g. `"3h 34m"`, `"5d 17h"`, `"12m"`).
pub fn format_reset_in(reset_unix: i64, now_unix: i64) -> Option<String> {
    let diff = reset_unix - now_unix;
    if diff <= 0 {
        return None;
    }
    if diff >= 86_400 {
        Some(format!("{}d {}h", diff / 86_400, (diff % 86_400) / 3600))
    } else if diff >= 3600 {
        Some(format!("{}h {}m", diff / 3600, (diff % 3600) / 60))
    } else {
        Some(format!("{}m", (diff / 60).max(1)))
    }
}

/// Parses an `agy --version` string (e.g. `"1.5.19"` or `"v1.5.22"`) into `(major, minor, patch)`.
pub fn parse_agy_version(text: &str) -> Option<(u32, u32, u32)> {
    let clean = text.trim().trim_start_matches('v').trim_start_matches('V');
    let first = clean.split_whitespace().next()?;
    let mut parts = first.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
    Some((major, minor, patch))
}

pub(crate) fn find_agy_cli() -> Option<PathBuf> {
    if let Some(home) = home_dir() {
        let p = home.join(".gemini").join("bin").join("agy.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(local).join("agy").join("bin").join("agy.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let p = dir.join("agy.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Parses the JSON output of `agy -p /usage --output-format json` or `agy usage --json`.
pub fn parse_agy_usage_json(json: &str) -> Option<Vec<QuotaBucket>> {
    let trimmed = json.trim();
    if trimmed.is_empty() || trimmed.len() > 1 << 20 || !trimmed.starts_with('{') {
        return None;
    }
    let root: Value = serde_json::from_str(trimmed).ok()?;
    if root.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        return None;
    }
    let cmd = root.get("command")?;
    if cmd.get("name").and_then(Value::as_str) != Some("usage") {
        return None;
    }
    let groups = cmd
        .get("data")
        .and_then(|d| d.get("groups"))
        .or_else(|| root.get("response").and_then(|r| r.get("groups")))
        .or_else(|| root.get("groups"))
        .and_then(Value::as_array)?;

    let mut entries: Vec<(u8, u8, QuotaBucket)> = Vec::new();
    for g in groups {
        let group_name = g
            .get("displayName")
            .or_else(|| g.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let lower = group_name.to_ascii_lowercase();
        let (group_prefix, group_rank) = if lower.contains("gemini") {
            ("Gemini", 0u8)
        } else if lower.contains("claude") || lower.contains("gpt") {
            ("Claude/GPT", 1u8)
        } else {
            (group_name, 2u8)
        };

        let Some(buckets) = g.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for b in buckets {
            if b.get("disabled").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let rem = b
                .get("remaining")
                .and_then(|r| r.get("remainingFraction"))
                .or_else(|| b.get("remainingFraction"))
                .or_else(|| b.get("remaining_fraction"))
                .and_then(Value::as_f64);
            let Some(rem) = rem.filter(|&r| (0.0..=1.0).contains(&r)) else {
                continue;
            };
            let remaining_pct = (rem * 100.0).round().clamp(0.0, 100.0) as u8;

            let bucket_id = b
                .get("bucketId")
                .or_else(|| b.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let window = b.get("window").and_then(Value::as_str).unwrap_or("");
            let id_lower = bucket_id.to_ascii_lowercase();
            let (suffix, win_rank) = if window == "5h" || id_lower.contains("5h") {
                ("5h", 0u8)
            } else if window == "weekly" || id_lower.contains("weekly") {
                ("7d", 1u8)
            } else {
                (
                    b.get("displayName")
                        .or_else(|| b.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or(bucket_id),
                    2u8,
                )
            };
            let label = if group_prefix.is_empty() {
                suffix.to_string()
            } else {
                format!("{group_prefix} {suffix}")
            };

            let reset_unix = b
                .get("reset_time")
                .or_else(|| b.get("resetTime"))
                .and_then(Value::as_str)
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp())
                .filter(|&ts| ts > 86_400);

            entries.push((group_rank, win_rank, QuotaBucket { label, remaining_pct, reset_unix }));
        }
    }

    entries.sort_by_key(|(gr, wr, _)| (*gr, *wr));
    let out: Vec<QuotaBucket> = entries.into_iter().map(|(_, _, b)| b).collect();
    (!out.is_empty()).then_some(out)
}

/// Queries the local `agy` CLI for Antigravity usage quotas (zero network API keys needed).
pub fn fetch_agy_quotas() -> Option<Vec<QuotaBucket>> {
    let agy = find_agy_cli()?;
    let ver_out = Command::new(&agy)
        .arg("--version")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("BROWSER", "false")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !ver_out.status.success() {
        return None;
    }
    let ver = parse_agy_version(&String::from_utf8_lossy(&ver_out.stdout))?;
    if ver < (1, 1, 11) {
        return None;
    }
    let mut cmd = Command::new(&agy);
    if ver >= (1, 5, 22) {
        cmd.args(["usage", "--json"]);
    } else {
        cmd.args(["-p", "/usage", "--output-format", "json", "--print-timeout", "15s"]);
    }
    let out = cmd
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("BROWSER", "false")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_agy_usage_json(&stdout)
}

/// Spawns a lightweight background watcher that polls local AI session files every 4 seconds
/// and refreshes Antigravity quotas every 2 minutes (or every 15 minutes after a failure).
pub fn start_watcher(tx: EventSender, notify_on_done: bool) {
    let spawned = std::thread::Builder::new().name("kortex-ai-watch".into()).spawn(move || {
        let mut last: Vec<AiSession> = Vec::new();
        let mut last_quotas: Option<Vec<QuotaBucket>> = None;
        let mut busy: HashMap<String, String> = HashMap::new();
        let mut first = true;
        let mut tick: u64 = 0;
        let mut next_quota_tick: u64 = 0;
        loop {
            let current = scan_sessions();
            if !first && notify_on_done {
                for (id, title) in &busy {
                    if let Some(s) = current.iter().find(|s| &s.id == id) {
                        match s.status {
                            SessionStatus::Done => tx.send(AppEvent::Notify {
                                glyph: GLYPH_AI,
                                title: format!("{} · {}", s.badge(), title),
                                detail: "Session finished".to_string(),
                            }),
                            SessionStatus::Failed => tx.send(AppEvent::Notify {
                                glyph: GLYPH_ERR,
                                title: format!("{} · {}", s.badge(), title),
                                detail: "Session failed".to_string(),
                            }),
                            _ => {}
                        }
                    }
                }
            }
            busy = current
                .iter()
                .filter(|s| s.status == SessionStatus::Busy)
                .map(|s| (s.id.clone(), s.title.clone()))
                .collect();
            if current != last || first {
                last = current.clone();
                tx.send(AppEvent::AiSessions(current));
            }
            if tick >= next_quota_tick {
                match fetch_agy_quotas() {
                    Some(q) => {
                        if last_quotas.as_ref() != Some(&q) {
                            last_quotas = Some(q.clone());
                            tx.send(AppEvent::AiQuotas(q));
                        }
                        next_quota_tick = tick.saturating_add(QUOTA_OK_TICKS);
                    }
                    None => {
                        next_quota_tick = tick.saturating_add(QUOTA_FAIL_TICKS);
                    }
                }
            }
            first = false;
            tick = tick.saturating_add(1);
            std::thread::sleep(Duration::from_secs(POLL_SECS));
        }
    });
    if let Err(e) = spawned {
        crate::log::debug(&format!("ai sessions watcher failed: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kortex-ai-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_agy(home: &Path, conv_id: &str, lines: &[&str], ann: Option<&str>) {
        let root = home.join(".gemini").join("antigravity");
        let log_dir = root.join("brain").join(conv_id).join(".system_generated").join("logs");
        fs::create_dir_all(&log_dir).unwrap();
        let mut content = lines.join("\n");
        content.push('\n');
        fs::write(log_dir.join("transcript.jsonl"), content).unwrap();
        if let Some(a) = ann {
            let ann_dir = root.join("annotations");
            fs::create_dir_all(&ann_dir).unwrap();
            fs::write(ann_dir.join(format!("{conv_id}.pbtxt")), a).unwrap();
        }
    }

    #[test]
    fn parses_agy_states_and_skips_subagents_and_archived() {
        let home = temp_home("agy");
        let now = now_unix();

        write_agy(
            &home,
            "busy1234",
            &[
                r#"{"type":"USER_INPUT","source":"USER_EXPLICIT"}"#,
                r#"{"type":"PLANNER_RESPONSE","model":"gemini-pro","tool_calls":[{"name":"read_file"}],"status":"RUNNING"}"#,
            ],
            Some("title: \"Fix Build\"\narchived: false\n"),
        );
        write_agy(
            &home,
            "done5678",
            &[
                r#"{"type":"USER_INPUT","source":"USER_EXPLICIT"}"#,
                r#"{"type":"PLANNER_RESPONSE","model":"gemini-flash","status":"DONE"}"#,
            ],
            Some("title: \"Done Task\"\n"),
        );
        write_agy(
            &home,
            "fail9999",
            &[
                r#"{"type":"USER_INPUT","source":"USER_EXPLICIT"}"#,
                r#"{"type":"PLANNER_RESPONSE","model":"gemini-flash","status":"ERROR"}"#,
            ],
            None,
        );
        write_agy(
            &home,
            "sub0000",
            &[r#"{"type":"SYSTEM_MESSAGE","source":"SYSTEM"}"#],
            None,
        );
        write_agy(
            &home,
            "arch0000",
            &[r#"{"type":"USER_INPUT","source":"USER_EXPLICIT"}"#],
            Some("title: \"Old\"\narchived: true\n"),
        );

        let sessions = scan_sessions_in(&home, now);
        let _ = fs::remove_dir_all(&home);

        assert_eq!(sessions.len(), 3);
        assert_eq!(sessions[0].id, "antigravity:busy1234");
        assert_eq!(sessions[0].status, SessionStatus::Busy);
        assert_eq!(sessions[0].title, "Fix Build");
        assert_eq!(sessions[0].last_tool.as_deref(), Some("read_file"));

        let done = sessions.iter().find(|s| s.id == "antigravity:done5678").unwrap();
        assert_eq!(done.status, SessionStatus::Done);
        assert_eq!(done.title, "Done Task");

        let fail = sessions.iter().find(|s| s.id == "antigravity:fail9999").unwrap();
        assert_eq!(fail.status, SessionStatus::Failed);
    }

    #[test]
    fn pbtxt_ignores_archived_inside_title_and_nested_blocks() {
        let (arch, title) = parse_pbtxt_annotation("title: \"check archived:true\" meta { archived: true }");
        assert!(!arch);
        assert_eq!(title.as_deref(), Some("check archived:true"));
    }

    #[test]
    fn parses_agy_usage_json_and_version_and_countdown() {
        assert_eq!(parse_agy_version("1.5.19"), Some((1, 5, 19)));
        assert_eq!(parse_agy_version("v1.5.22\n"), Some((1, 5, 22)));
        assert_eq!(parse_agy_version("bad"), None);

        let sample = r#"{
            "status":"SUCCESS",
            "command":{"name":"usage","data":{"groups":[
                {"name":"Claude and GPT models","buckets":[
                    {"id":"3p-weekly","window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},
                    {"id":"3p-5h","window":"5h","remaining_fraction":0.92,"reset_time":"2026-12-24T01:00:00Z"},
                    {"id":"disabled-b","window":"5h","remaining_fraction":0.5,"disabled":true}
                ]},
                {"name":"Gemini Models","buckets":[
                    {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.8462,"reset_time":"2026-12-29T14:21:59Z"},
                    {"id":"gemini-5h","window":"5h","remaining_fraction":0.4478,"reset_time":"2026-12-24T00:35:54Z"}
                ]}
            ]}}
        }"#;
        let q = parse_agy_usage_json(sample).expect("parsed quotas");
        assert_eq!(q.len(), 4);
        assert_eq!(q[0].label, "Gemini 5h");
        assert_eq!(q[0].remaining_pct, 45);
        assert!(q[0].reset_unix.is_some());
        assert_eq!(q[1].label, "Gemini 7d");
        assert_eq!(q[1].remaining_pct, 85);
        assert_eq!(q[2].label, "Claude/GPT 5h");
        assert_eq!(q[2].remaining_pct, 92);
        assert_eq!(q[3].label, "Claude/GPT 7d");
        assert_eq!(q[3].remaining_pct, 100);
        assert_eq!(q[3].reset_unix, None);

        assert_eq!(format_reset_in(10_000, 10_000), None);
        assert_eq!(format_reset_in(10_720, 10_000).as_deref(), Some("12m"));
        assert_eq!(format_reset_in(22_840, 10_000).as_deref(), Some("3h 34m"));
        assert_eq!(format_reset_in(10_000 + 5 * 86_400 + 17 * 3600, 10_000).as_deref(), Some("5d 17h"));
    }
}
