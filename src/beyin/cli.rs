//! Subprocess bridge to Avenox Beyin V3 (`beyin.py`) with `CREATE_NO_WINDOW`.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DoctorSummary {
    pub status: String,
    pub indexed: u64,
    pub tracked_notes: u64,
    pub db_bytes: u64,
    pub antigravity_status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub id: String,
    pub source: String,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptItem {
    pub created_at: String,
    pub summary: String,
    pub source: String,
    pub refs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteFile {
    pub name: String,
    pub path: PathBuf,
    pub content: String,
}

#[derive(Clone, Debug, Default)]
pub struct VaultSnapshot {
    pub core: String,
    pub last_session: String,
    pub threads: String,
    pub rules: String,
    pub notes: Vec<NoteFile>,
    pub tasks: Vec<NoteFile>,
}

fn beyin_script(vault: &str) -> Result<PathBuf, String> {
    if vault.trim().is_empty() {
        return Err("Beyin vault path is not configured".into());
    }
    let script = Path::new(vault).join("beyin.py");
    if !script.is_file() {
        return Err(format!("beyin.py not found in {}", vault));
    }
    Ok(script)
}

fn run_python(args: &[&str], cwd: Option<&str>) -> Result<String, String> {
    let mut cmd = Command::new("python");
    cmd.args(args)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let out = cmd.output().map_err(|e| format!("Failed to run python: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() && stdout.trim().is_empty() {
        return Err(stderr.lines().next().unwrap_or("beyin.py command failed").to_string());
    }
    Ok(stdout)
}

pub fn parse_doctor_json(raw: &str) -> Result<DoctorSummary, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("Invalid doctor JSON: {e}"))?;
    Ok(DoctorSummary {
        status: v.get("status").and_then(|s| s.as_str()).unwrap_or("unknown").to_string(),
        indexed: v.pointer("/hook-health.json/sync/indexed").and_then(|n| n.as_u64()).unwrap_or(0),
        tracked_notes: v.pointer("/note_usage/tracked").and_then(|n| n.as_u64()).unwrap_or(0),
        db_bytes: v.pointer("/state_storage/database_bytes").and_then(|n| n.as_u64()).unwrap_or(0),
        antigravity_status: v.pointer("/lifecycle/antigravity/status").and_then(|s| s.as_str()).unwrap_or("unknown").to_string(),
    })
}

pub fn parse_context_json(raw: &str) -> Result<Vec<SearchHit>, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("Invalid context JSON: {e}"))?;
    let Some(records) = v.get("records").and_then(|r| r.as_array()) else {
        return Ok(Vec::new());
    };
    Ok(records
        .iter()
        .map(|r| {
            let source = r.get("source").and_then(|s| s.as_str()).unwrap_or("").to_string();
            let title = r
                .get("title")
                .and_then(|s| s.as_str())
                .map(ToString::to_string)
                .unwrap_or_else(|| source.clone());
            SearchHit {
                id: r.get("id").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                source,
                title,
                text: r.get("text").and_then(|s| s.as_str()).unwrap_or("").to_string(),
            }
        })
        .collect())
}

pub fn parse_recap_json(raw: &str) -> Result<Vec<ReceiptItem>, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("Invalid recap JSON: {e}"))?;
    let Some(items) = v.get("items").and_then(|r| r.as_array()) else {
        return Ok(Vec::new());
    };
    Ok(items
        .iter()
        .map(|it| ReceiptItem {
            created_at: it.get("created_at").and_then(|s| s.as_str()).unwrap_or("").to_string(),
            summary: it.get("summary").and_then(|s| s.as_str()).unwrap_or("").trim().to_string(),
            source: it.get("source").and_then(|s| s.as_str()).unwrap_or("").to_string(),
            refs: it
                .get("refs")
                .and_then(|r| r.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
                .unwrap_or_default(),
        })
        .collect())
}

pub fn slugify(title: &str) -> String {
    let mut out = String::new();
    for ch in title.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == ' ' || ch == '-' || ch == '_') && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() { "task".to_string() } else { trimmed.chars().take(40).collect() }
}

pub fn doctor(vault: &str) -> Result<DoctorSummary, String> {
    let script = beyin_script(vault)?;
    let s = script.to_string_lossy();
    let raw = run_python(&[&s, "--vault", vault, "doctor", "--json"], None)?;
    parse_doctor_json(&raw)
}

pub fn search(vault: &str, query: &str) -> Result<Vec<SearchHit>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let script = beyin_script(vault)?;
    let s = script.to_string_lossy();
    let raw = run_python(&[&s, "--vault", vault, "context", q, "--compact-json"], None)?;
    parse_context_json(&raw)
}

pub fn recap(vault: &str) -> Result<Vec<ReceiptItem>, String> {
    let script = beyin_script(vault)?;
    let s = script.to_string_lossy();
    let raw = run_python(&[&s, "--vault", vault, "recap", "--json"], None)?;
    parse_recap_json(&raw)
}

pub fn capture(vault: &str, text: &str) -> Result<String, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("Capture text is empty".into());
    }
    let script = beyin_script(vault)?;
    let s = script.to_string_lossy();
    let _raw = run_python(&[&s, "yakala", "ekle", t, "--json"], Some(vault))?;
    Ok(format!("Captured: {}", t.chars().take(48).collect::<String>()))
}

pub fn sync(vault: &str) -> Result<String, String> {
    let script = beyin_script(vault)?;
    let s = script.to_string_lossy();
    let _raw = run_python(&[&s, "--vault", vault, "sync", "--json"], None)?;
    Ok("Beyin vault synced".into())
}

pub fn create_task(vault: &str, title: &str) -> Result<String, String> {
    let t = title.trim();
    if t.is_empty() {
        return Err("Task title is empty".into());
    }
    let script = beyin_script(vault)?;
    let slug = slugify(t);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let id = format!("{slug}-{ts}");
    let spec = serde_json::json!({
        "source": format!("tasks/{id}.md"),
        "text": format!("# {t}\n"),
        "metadata": {
            "id": id,
            "status": "open",
            "owner": "dogan"
        }
    });
    let tmp = std::env::temp_dir().join(format!("kortex-task-{ts}.json"));
    std::fs::write(&tmp, spec.to_string()).map_err(|e| e.to_string())?;
    let s = script.to_string_lossy();
    let tmp_s = tmp.to_string_lossy().to_string();
    let res = run_python(&[&s, "--vault", vault, "task-create", "--file", &tmp_s, "--json"], None);
    let _ = std::fs::remove_file(&tmp);
    res.map(|_| format!("Task created: {}", t.chars().take(40).collect::<String>()))
}

pub fn open_web_ui(vault: &str) {
    if let Ok(script) = beyin_script(vault) {
        let _ = Command::new("python")
            .args([script.to_string_lossy().as_ref(), "--vault", vault, "web", "ac"])
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

fn find_companion_dir(root: &Path) -> Option<PathBuf> {
    for name in ["🔮 850-Companion", "850-Companion"] {
        let p = root.join(name);
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

fn read_md_dir(dir: &Path) -> Vec<NoteFile> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("md")) {
            let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or("note").to_string();
            let content = std::fs::read_to_string(&p).unwrap_or_default();
            out.push(NoteFile { name, path: p, content });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn read_vault_snapshot(vault: &str) -> VaultSnapshot {
    let root = Path::new(vault);
    let mut snap = VaultSnapshot::default();
    if let Some(comp) = find_companion_dir(root) {
        snap.core = std::fs::read_to_string(comp.join("Core.md")).unwrap_or_default();
        snap.last_session = std::fs::read_to_string(comp.join("Last-Session.md")).unwrap_or_default();
        snap.threads = std::fs::read_to_string(comp.join("Threads.md")).unwrap_or_default();
        snap.rules = std::fs::read_to_string(comp.join("Kurallar.md")).unwrap_or_default();
    }
    snap.notes = read_md_dir(&root.join("notes"));
    snap.tasks = read_md_dir(&root.join("tasks"));
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_doctor_json() {
        let sample = r#"{
            "status": "observed_metadata",
            "hook-health.json": { "sync": { "indexed": 8 } },
            "note_usage": { "tracked": 6 },
            "state_storage": { "database_bytes": 176128 },
            "lifecycle": { "antigravity": { "status": "observed_metadata" } }
        }"#;
        let d = parse_doctor_json(sample).unwrap();
        assert_eq!(d.status, "observed_metadata");
        assert_eq!(d.indexed, 8);
        assert_eq!(d.tracked_notes, 6);
        assert_eq!(d.db_bytes, 176128);
        assert_eq!(d.antigravity_status, "observed_metadata");
    }

    #[test]
    fn parses_context_and_recap_json() {
        let ctx = r#"{"records": [{"id": "md-1", "source": "notes/a.md", "title": "Not A", "text": "Hello"}]}"#;
        let hits = parse_context_json(ctx).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Not A");

        let rec = r#"{"items": [{"created_at": "2026-12-19", "summary": "Setup done", "source": "receipts/1.md", "refs": ["Core.md"]}]}"#;
        let items = parse_recap_json(rec).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].refs, vec!["Core.md".to_string()]);
    }

    #[test]
    fn slugifies_task_titles_safely() {
        assert_eq!(slugify("Test Task 123!"), "test-task-123");
        assert_eq!(slugify("   "), "task");
    }

    #[test]
    fn missing_vault_returns_clean_error() {
        assert!(doctor("").is_err());
        assert!(doctor(r"C:\nonexistent-vault-xyz").is_err());
    }
}
