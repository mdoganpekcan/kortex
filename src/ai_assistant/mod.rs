//! App-wide hybrid AI command layer (Antigravity `agy` CLI + optional local Ollama).
//!
//! Translates natural language requests into strictly validated Kortex action plans.
//! Safe actions execute immediately; persistent/system commands (`cmd:`, `ps:`, new
//! deck actions, automation rules, and file tools) return a preview requiring explicit
//! user confirmation. Never modifies or deletes Antigravity conversation history.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use crate::config::{AiAssistantCfg, AiBackend, AutomationRule};
use crate::events::{AppEvent, EventSender};
use crate::net;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const OLLAMA_CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
const OLLAMA_IO_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Beyin,
    Apps,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub user: String,
    pub assistant: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiPlan {
    SetTheme(String),
    SetVolume(u8),
    MuteMic(bool),
    BeyinCapture(String),
    BeyinTask(String),
    AddDeckAction { name: String, target: String },
    AddAutomationRule(AutomationRule),
    RunNashiTool { tool: String, path: String },
    Message(String),
}

impl AiPlan {
    /// Smart approval policy: safe Kortex actions run immediately, while persistent
    /// or shell/file actions always require user confirmation.
    pub fn needs_confirm(&self) -> bool {
        matches!(
            self,
            AiPlan::AddDeckAction { .. } | AiPlan::AddAutomationRule(_) | AiPlan::RunNashiTool { .. }
        )
    }

    /// Short 1-line human-readable preview shown in the confirmation banner.
    pub fn preview(&self) -> String {
        match self {
            AiPlan::AddDeckAction { name, target } => format!("{name} -> {target}"),
            AiPlan::AddAutomationRule(r) => {
                let mut parts = Vec::new();
                if let Some(v) = r.volume {
                    parts.push(format!("vol {v}%"));
                }
                if let Some(m) = r.mute_mic {
                    parts.push(if m { "mic off".into() } else { "mic on".into() });
                }
                if let Some(t) = &r.theme {
                    parts.push(format!("theme {t}"));
                }
                format!("Rule {} -> {}", r.app, parts.join(", "))
            }
            AiPlan::RunNashiTool { tool, path } => {
                if path.is_empty() {
                    format!("Tool: {tool} (clipboard)")
                } else {
                    format!("Tool: {tool} ({path})")
                }
            }
            AiPlan::SetTheme(t) => format!("Theme -> {t}"),
            AiPlan::SetVolume(v) => format!("Volume -> {v}%"),
            AiPlan::MuteMic(m) => if *m { "Mic -> muted".into() } else { "Mic -> on".into() },
            AiPlan::BeyinCapture(t) => format!("Capture: {t}"),
            AiPlan::BeyinTask(t) => format!("Task: {t}"),
            AiPlan::Message(m) => m.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiResponse {
    pub summary: String,
    pub plan: AiPlan,
    pub engine: String,
}

/// Lightweight heuristic: short direct commands route to local Ollama in `Hybrid` mode.
pub fn is_simple_prompt(prompt: &str) -> bool {
    let p = prompt.trim().to_lowercase();
    let words = p.split_whitespace().count();
    if words == 0 || words > 7 {
        return false;
    }
    const HINTS: &[&str] = &[
        "ses", "volume", "tema", "theme", "mikrofon", "mic", "sustur", "mute", "kısayol", "not ", "note ", "görev", "task",
    ];
    HINTS.iter().any(|h| p.contains(h))
}

fn system_prompt(source: Source) -> String {
    let bias = if source == Source::Apps {
        "The user is inside the Apps/Control Deck panel; prefer action=\"add_deck_action\" when they want to add a shortcut, script, command, or OBS action."
    } else {
        "Choose the single best Kortex action for the user's request."
    };
    format!(
        "You are Kortex's command router. Reply with ONLY ONE JSON object (no markdown, no extra text). {bias}\n\
Available themes: glass, mono, black, graphite, nashi, catppuccin, tokyo, nord, dracula, gruvbox, light, cream, ocean, forest, sunset, rose, violet, wallpaper.\n\
Valid JSON schemas (always include \"summary\" in the user's language):\n\
- {{\"action\":\"set_theme\",\"theme\":\"<name>\",\"summary\":\"...\"}}\n\
- {{\"action\":\"set_volume\",\"volume\":0-100,\"summary\":\"...\"}}\n\
- {{\"action\":\"mute_mic\",\"muted\":true|false,\"summary\":\"...\"}}\n\
- {{\"action\":\"beyin_capture\",\"text\":\"...\",\"summary\":\"...\"}}\n\
- {{\"action\":\"beyin_task\",\"text\":\"...\",\"summary\":\"...\"}}\n\
- {{\"action\":\"add_deck_action\",\"name\":\"<short label>\",\"target\":\"keys:ctrl+shift+m|cmd:...|ps:...|obs:record|obs:keys:...\",\"summary\":\"...\"}}\n\
- {{\"action\":\"add_automation_rule\",\"app\":\"<exe>\",\"volume\":0-100|null,\"mute_mic\":true|false|null,\"theme\":\"<name>|null\",\"summary\":\"...\"}}\n\
- {{\"action\":\"run_nashi_tool\",\"tool\":\"webp|jpg|compress|strip_meta|qr|zip\",\"path\":\"<file path or empty for clipboard>\",\"summary\":\"...\"}}\n\
- {{\"action\":\"message\",\"text\":\"...\",\"summary\":\"...\"}}"
    )
}

fn build_user_prompt(prompt: &str, history: &[Turn]) -> String {
    if history.is_empty() {
        return prompt.trim().to_string();
    }
    let mut s = String::from("Recent conversation:\n");
    for t in history {
        s.push_str("User: ");
        s.push_str(&t.user);
        s.push_str("\nAssistant: ");
        s.push_str(&t.assistant);
        s.push('\n');
    }
    s.push_str("\nCurrent request: ");
    s.push_str(prompt.trim());
    s
}

fn strip_code_fence(s: &str) -> &str {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let rest = rest.split_once('\n').map(|(_, body)| body).unwrap_or(rest);
        return rest.trim().strip_suffix("```").unwrap_or(rest).trim();
    }
    t
}

/// Extracts the first JSON object substring when a model wraps JSON in brief prose.
fn extract_json_object(s: &str) -> Option<&str> {
    let cleaned = strip_code_fence(s);
    if cleaned.starts_with('{') && cleaned.ends_with('}') {
        return Some(cleaned);
    }
    let start = cleaned.find('{')?;
    let end = cleaned.rfind('}')?;
    (end > start).then_some(&cleaned[start..=end])
}

/// Parses a model output (raw JSON, fenced JSON, or `agy --output-format json` wrapper).
pub fn parse_ai_json(raw: &str, engine: &str) -> Result<AiResponse, String> {
    let outer_trimmed = raw.trim();
    if outer_trimmed.is_empty() {
        return Err("Empty AI response".into());
    }

    // Unwrap agy CLI envelope when present.
    let inner = if let Ok(env) = serde_json::from_str::<Value>(outer_trimmed) {
        if let Some(resp) = env.get("response").and_then(Value::as_str) {
            if env.get("status").and_then(Value::as_str) == Some("ERROR") {
                return Err(resp.to_string());
            }
            resp.to_string()
        } else {
            outer_trimmed.to_string()
        }
    } else {
        outer_trimmed.to_string()
    };

    let json_str = extract_json_object(&inner).ok_or_else(|| "AI did not return JSON".to_string())?;
    let v: Value = serde_json::from_str(json_str).map_err(|e| format!("Invalid AI JSON: {e}"))?;
    let action = v.get("action").and_then(Value::as_str).unwrap_or("message");
    let summary_opt = v.get("summary").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());

    let plan = match action {
        "set_theme" => {
            let theme = v.get("theme").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing theme")?;
            AiPlan::SetTheme(theme.to_ascii_lowercase())
        }
        "set_volume" => {
            let vol = v.get("volume").and_then(Value::as_u64).ok_or("Missing volume")?;
            AiPlan::SetVolume(vol.min(100) as u8)
        }
        "mute_mic" => {
            let muted = v.get("muted").and_then(Value::as_bool).ok_or("Missing muted")?;
            AiPlan::MuteMic(muted)
        }
        "beyin_capture" => {
            let text = v.get("text").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing text")?;
            AiPlan::BeyinCapture(text.to_string())
        }
        "beyin_task" => {
            let text = v.get("text").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing text")?;
            AiPlan::BeyinTask(text.to_string())
        }
        "add_deck_action" => {
            let name = v.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Action");
            let target = v.get("target").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing target")?;
            if !crate::apps::is_valid_target(target) {
                return Err(format!("Unsupported action target: {target}"));
            }
            AiPlan::AddDeckAction { name: name.chars().take(24).collect(), target: target.to_string() }
        }
        "add_automation_rule" => {
            let app = v.get("app").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("Missing app")?;
            let volume = v.get("volume").and_then(Value::as_u64).map(|n| n.min(100) as u8);
            let mute_mic = v.get("mute_mic").and_then(Value::as_bool);
            let theme = v.get("theme").and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
            AiPlan::AddAutomationRule(AutomationRule { app: app.to_string(), volume, mute_mic, theme, notify: true })
        }
        "run_nashi_tool" => {
            let tool = v.get("tool").and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase()).ok_or("Missing tool")?;
            if !matches!(tool.as_str(), "webp" | "jpg" | "compress" | "strip_meta" | "qr" | "zip") {
                return Err(format!("Unsupported tool: {tool}"));
            }
            let path = v.get("path").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
            AiPlan::RunNashiTool { tool, path }
        }
        _ => {
            let msg = v.get("text").and_then(Value::as_str).or(summary_opt).unwrap_or("OK").trim();
            AiPlan::Message(msg.to_string())
        }
    };

    let summary = summary_opt.map(str::to_string).unwrap_or_else(|| plan.preview());
    Ok(AiResponse { summary, plan, engine: engine.to_string() })
}

fn run_agy(system: &str, user: &str) -> Result<String, String> {
    let agy = crate::ai_sessions::find_agy_cli().ok_or_else(|| "agy CLI not found".to_string())?;
    let combined = format!("{system}\n\n{user}");
    let out = Command::new(&agy)
        .args(["-p", &combined, "--output-format", "json", "--disable-slash-commands", "--effort", "low", "--print-timeout", "20s"])
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("BROWSER", "false")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("agy failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { format!("agy exited {}", out.status) } else { err });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse_host_port(url: &str) -> (String, u16) {
    let rest = url.trim().strip_prefix("http://").or_else(|| url.trim().strip_prefix("https://")).unwrap_or(url.trim());
    let host_port = rest.split('/').next().unwrap_or("127.0.0.1:11434");
    match host_port.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().unwrap_or(11434)),
        None => (host_port.to_string(), 11434),
    }
}

fn decode_chunked(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    loop {
        let Some((len_line, after)) = rest.split_once("\r\n") else { break };
        let len_hex = len_line.split(';').next().unwrap_or("").trim();
        let Ok(n) = usize::from_str_radix(len_hex, 16) else { break };
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].strip_prefix("\r\n").unwrap_or(&after[n..]);
    }
    if out.is_empty() { body.to_string() } else { out }
}

fn run_ollama(url: &str, model: &str, system: &str, user: &str) -> Result<String, String> {
    let (host, port) = parse_host_port(url);
    let addr = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("Ollama address error: {e}"))?
        .next()
        .ok_or_else(|| "Ollama address unresolved".to_string())?;
    let mut stream = TcpStream::connect_timeout(&addr, OLLAMA_CONNECT_TIMEOUT).map_err(|_| "Ollama offline".to_string())?;
    let _ = stream.set_read_timeout(Some(OLLAMA_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(OLLAMA_IO_TIMEOUT));

    let payload = json!({
        "model": model,
        "stream": false,
        "format": "json",
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user }
        ]
    })
    .to_string();

    let req = format!(
        "POST /api/chat HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes()).map_err(|e| format!("Ollama write failed: {e}"))?;
    let mut resp = String::new();
    stream.read_to_string(&mut resp).map_err(|e| format!("Ollama read failed: {e}"))?;
    let (head, body) = resp.split_once("\r\n\r\n").ok_or_else(|| "Invalid Ollama HTTP response".to_string())?;
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        return Err(head.lines().next().unwrap_or("Ollama error").to_string());
    }
    let decoded = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        decode_chunked(body)
    } else {
        body.to_string()
    };
    let v: Value = serde_json::from_str(decoded.trim()).map_err(|e| format!("Invalid Ollama JSON: {e}"))?;
    v.get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "Ollama reply missing message.content".to_string())
}

/// Runs the hybrid router in a background thread and posts `AppEvent::AiReply`.
pub fn ask_async(cfg: AiAssistantCfg, source: Source, prompt: String, history: Vec<Turn>, tx: EventSender) {
    net::spawn("kortex-ai-cmd", move || {
        let sys = system_prompt(source);
        let user = build_user_prompt(&prompt, &history);
        let try_agy = || run_agy(&sys, &user).and_then(|r| parse_ai_json(&r, "agy"));
        let try_ollama = || run_ollama(&cfg.ollama_url, &cfg.ollama_model, &sys, &user).and_then(|r| parse_ai_json(&r, "ollama"));

        let res = match cfg.backend {
            AiBackend::Auto => try_agy().or_else(|e1| try_ollama().map_err(|e2| format!("{e1} | {e2}"))),
            AiBackend::Hybrid => {
                if is_simple_prompt(&prompt) {
                    try_ollama().or_else(|e1| try_agy().map_err(|e2| format!("{e1} | {e2}")))
                } else {
                    try_agy().or_else(|e1| try_ollama().map_err(|e2| format!("{e1} | {e2}")))
                }
            }
            AiBackend::Agy => try_agy(),
            AiBackend::Ollama => try_ollama(),
        };
        tx.send(AppEvent::AiReply { source, result: res });
    });
}

/// Appends a new `[[automation.rules]]` block to `config.toml` after validating it.
pub fn append_automation_rule(rule: &AutomationRule) -> Result<(), String> {
    let path = crate::config::config_path();
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut block = String::from("\n[[automation.rules]]\n");
    block.push_str(&format!("app = {}\n", toml_escape(&rule.app)));
    if let Some(v) = rule.volume {
        block.push_str(&format!("volume = {}\n", v.min(100)));
    }
    if let Some(m) = rule.mute_mic {
        block.push_str(&format!("mute_mic = {m}\n"));
    }
    if let Some(t) = &rule.theme {
        block.push_str(&format!("theme = {}\n", toml_escape(t)));
    }
    block.push_str(&format!("notify = {}\n", rule.notify));

    let next = format!("{old}{block}");
    crate::config::parse(&next).map_err(|e| e.to_string())?;
    std::fs::write(&path, next).map_err(|e| e.to_string())
}

fn toml_escape(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agy_envelope_and_all_plan_variants() {
        let env = r#"{"status":"SUCCESS","response":"```json\n{\"action\":\"add_deck_action\",\"name\":\"Mute\",\"target\":\"keys:ctrl+shift+m\",\"summary\":\"Added mute shortcut\"}\n```"}"#;
        let r = parse_ai_json(env, "agy").unwrap();
        assert_eq!(r.engine, "agy");
        assert_eq!(r.summary, "Added mute shortcut");
        assert!(r.plan.needs_confirm());
        assert_eq!(r.plan, AiPlan::AddDeckAction { name: "Mute".into(), target: "keys:ctrl+shift+m".into() });

        let theme = parse_ai_json(r#"{"action":"set_theme","theme":"Nashi","summary":"Switched"}"#, "ollama").unwrap();
        assert!(!theme.plan.needs_confirm());
        assert_eq!(theme.plan, AiPlan::SetTheme("nashi".into()));

        let vol = parse_ai_json(r#"{"action":"set_volume","volume":140,"summary":"Max"}"#, "agy").unwrap();
        assert_eq!(vol.plan, AiPlan::SetVolume(100));

        let rule = parse_ai_json(r#"{"action":"add_automation_rule","app":"cs2.exe","volume":35,"theme":"nashi"}"#, "agy").unwrap();
        assert!(rule.plan.needs_confirm());

        let tool = parse_ai_json(r#"{"action":"run_nashi_tool","tool":"webp","path":""}"#, "agy").unwrap();
        assert!(tool.plan.needs_confirm());
    }

    #[test]
    fn rejects_invalid_targets_and_checks_simple_heuristic() {
        assert!(parse_ai_json(r#"{"action":"add_deck_action","name":"Bad","target":"keys:invalid_key"}"#, "agy").is_err());
        assert!(parse_ai_json(r#"{"action":"run_nashi_tool","tool":"rm_rf","path":""}"#, "agy").is_err());
        assert!(is_simple_prompt("sesi 40 yap"));
        assert!(is_simple_prompt("tema nashi"));
        assert!(!is_simple_prompt("bilgisayarı 30 dakika sonra kapatan ve öncesinde bana bildirim atan bir eylem ekle"));
    }
}
