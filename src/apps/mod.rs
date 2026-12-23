//! Apps launcher tab: local programs (.exe / .lnk) and web links with
//! real icons, persisted in `data/apps.json`.

pub mod panel;

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
use windows::core::{Result, w};

use crate::config::data_dir;
use crate::controls::system;
use crate::events::{AppEvent, EventSender};
use crate::kept;
use crate::log;
use crate::taskbar::pins::{invoke_item, valid_app_id};

const MAX_NAME: usize = 24;
const APPS_FOLDER: &str = r"shell:AppsFolder\";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    App,
    Url,
    Keys,
    Cmd,
    Ps,
    Obs,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEntry {
    pub name: String,
    pub target: String,
}

impl AppEntry {
    pub fn kind(&self) -> EntryKind {
        target_kind(&self.target)
    }

    pub fn is_url(&self) -> bool {
        self.kind() == EntryKind::Url
    }
}

pub fn target_kind(target: &str) -> EntryKind {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    if is_url(t) {
        EntryKind::Url
    } else if lower.starts_with("keys:") {
        EntryKind::Keys
    } else if lower.starts_with("cmd:") {
        EntryKind::Cmd
    } else if lower.starts_with("ps:") {
        EntryKind::Ps
    } else if lower.starts_with("obs:") {
        EntryKind::Obs
    } else {
        EntryKind::App
    }
}

/// Parses optional `Name=target` shorthand used in the Control Deck input bar.
pub fn parse_deck_input(raw: &str) -> Option<(Option<String>, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((name, target)) = trimmed.split_once('=') {
        let t = target.trim();
        let n = name.trim();
        if !n.is_empty() && !t.is_empty() && !name.contains("://") && !name.contains(':') {
            return Some((Some(n.to_string()), t.to_string()));
        }
    }
    Some((None, trimmed.to_string()))
}

/// Parses a shortcut string like `"ctrl+shift+m"` or `"f13"` into Win32 virtual key codes.
pub fn parse_key_combo(spec: &str) -> Option<Vec<u16>> {
    let mut keys = Vec::new();
    for raw in spec.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        let k = raw.to_ascii_lowercase();
        let vk: u16 = match k.as_str() {
            "ctrl" | "control" => 0x11,
            "shift" => 0x10,
            "alt" | "menu" => 0x12,
            "win" | "super" | "meta" => 0x5B,
            "enter" | "return" => 0x0D,
            "esc" | "escape" => 0x1B,
            "space" => 0x20,
            "tab" => 0x09,
            "backspace" | "bksp" => 0x08,
            "delete" | "del" => 0x2E,
            "up" => 0x26,
            "down" => 0x28,
            "left" => 0x25,
            "right" => 0x27,
            "mute" => 0xAD,
            "voldown" => 0xAE,
            "volup" => 0xAF,
            "next" => 0xB0,
            "prev" => 0xB1,
            "stop" => 0xB2,
            "play" | "pause" | "playpause" => 0xB3,
            s if s.len() == 1 => {
                let b = s.as_bytes()[0];
                if b.is_ascii_lowercase() {
                    b.to_ascii_uppercase() as u16
                } else if b.is_ascii_digit() {
                    b as u16
                } else {
                    return None;
                }
            }
            s if s.starts_with('f') => {
                let n: u16 = s[1..].parse().ok()?;
                if (1..=24).contains(&n) { 0x6F + n } else { return None }
            }
            _ => return None,
        };
        keys.push(vk);
    }
    (!keys.is_empty()).then_some(keys)
}

pub fn file_path() -> PathBuf {
    data_dir().join("apps.json")
}

pub fn load_entries() -> Vec<AppEntry> {
    kept::load::<Vec<AppEntry>>(&file_path())
        .into_iter()
        .filter(|e| is_valid_target(&e.target))
        .collect()
}

pub fn save_entries(entries: &[AppEntry]) {
    if let Err(e) = kept::save(&file_path(), &entries.to_vec()) {
        log::debug(&format!("apps save failed: {e}"));
    }
}

pub fn is_url(target: &str) -> bool {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")) && site_host(t).is_some()
}

pub fn is_local_app(target: &str) -> bool {
    let t = target.trim();
    if let Some(id) = t.strip_prefix(APPS_FOLDER) {
        return valid_app_id(id);
    }
    let b = t.as_bytes();
    let lower = t.to_ascii_lowercase();
    b.len() > 3
        && b[0].is_ascii_alphabetic()
        && &t[1..3] == ":\\"
        && (lower.ends_with(".exe") || lower.ends_with(".lnk"))
        && !t.contains('"')
}

pub fn is_valid_target(target: &str) -> bool {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    if let Some(spec) = lower.strip_prefix("keys:") {
        return parse_key_combo(spec).is_some();
    }
    if let Some(rest) = t.get(4..).filter(|_| lower.starts_with("cmd:") || lower.starts_with("obs:")) {
        return !rest.trim().is_empty();
    }
    if let Some(rest) = t.get(3..).filter(|_| lower.starts_with("ps:")) {
        return !rest.trim().is_empty();
    }
    is_url(t) || is_local_app(t)
}

fn site_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?.split(':').next()?;
    let ok = !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    ok.then_some(host)
}

/// Derives a short display label from a URL host, Control Deck action, or local file stem.
pub fn derive_name(target: &str) -> String {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    if let Some(rest) = t.get(5..).filter(|_| lower.starts_with("keys:")) {
        return rest.trim().chars().take(MAX_NAME).collect();
    }
    if let Some(rest) = t.get(4..).filter(|_| lower.starts_with("cmd:")) {
        return rest.trim().split_whitespace().next().unwrap_or("CMD").chars().take(MAX_NAME).collect();
    }
    if let Some(rest) = t.get(3..).filter(|_| lower.starts_with("ps:")) {
        return rest.trim().split_whitespace().next().unwrap_or("PS").chars().take(MAX_NAME).collect();
    }
    if let Some(rest) = t.get(4..).filter(|_| lower.starts_with("obs:")) {
        let label = format!("OBS {}", rest.trim());
        return label.chars().take(MAX_NAME).collect();
    }
    if is_url(t) {
        if let Some(host) = site_host(t) {
            let labels: Vec<&str> = host.split('.').collect();
            let main = if labels.len() >= 2 { labels[labels.len() - 2] } else { labels[0] };
            let mut chars = main.chars();
            if let Some(first) = chars.next() {
                return first.to_uppercase().chain(chars).take(MAX_NAME).collect();
            }
        }
    }
    Path::new(t)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.chars().take(MAX_NAME).collect())
        .filter(|s: &String| !s.is_empty())
        .unwrap_or_else(|| "App".to_string())
}

pub fn add_entry(entries: &mut Vec<AppEntry>, target: &str, name: Option<&str>) -> bool {
    let clean = target.trim().trim_matches('"').trim();
    if !is_valid_target(clean) {
        return false;
    }
    if entries.iter().any(|e| e.target.eq_ignore_ascii_case(clean)) {
        return false;
    }
    let label: String = name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| n.chars().take(MAX_NAME).collect())
        .unwrap_or_else(|| derive_name(clean));
    entries.push(AppEntry { name: label, target: clean.to_string() });
    true
}

pub fn remove_entry(entries: &mut Vec<AppEntry>, index: usize) -> bool {
    if index >= entries.len() {
        return false;
    }
    entries.remove(index);
    true
}

pub fn move_entry(entries: &mut Vec<AppEntry>, index: usize, delta: isize) -> bool {
    let Some(next) = index.checked_add_signed(delta) else {
        return false;
    };
    if index >= entries.len() || next >= entries.len() {
        return false;
    }
    entries.swap(index, next);
    true
}

pub fn launch(target: &str) {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    if is_url(t) {
        system::open(t);
    } else if lower.starts_with("keys:") {
        if let Some(vks) = parse_key_combo(&t[5..]) {
            // Wait briefly so the island closes and focus returns to the target window.
            let _ = std::thread::Builder::new().name("deck-keys".into()).spawn(move || {
                std::thread::sleep(Duration::from_millis(120));
                system::send_keys(&vks);
            });
        }
    } else if lower.starts_with("cmd:") {
        let script = t[4..].trim().to_string();
        if !script.is_empty() {
            let _ = Command::new("cmd.exe").args(["/C", &script]).creation_flags(CREATE_NO_WINDOW).spawn();
        }
    } else if lower.starts_with("ps:") {
        let script = t[3..].trim().to_string();
        if !script.is_empty() {
            let _ = Command::new("powershell.exe")
                .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }
    } else if lower.starts_with("obs:") {
        let rest = t[4..].trim();
        let rest_lower = rest.to_ascii_lowercase();
        if rest_lower.starts_with("keys:") {
            if let Some(vks) = parse_key_combo(&rest[5..]) {
                let _ = std::thread::Builder::new().name("deck-obs-keys".into()).spawn(move || {
                    std::thread::sleep(Duration::from_millis(120));
                    system::send_keys(&vks);
                });
            }
        } else {
            let args: &[&str] = match rest_lower.as_str() {
                "record" => &["recording", "toggle"],
                "stream" => &["streaming", "toggle"],
                "replay" => &["replay", "save"],
                other => &[other],
            };
            let _ = Command::new("obs-cmd").args(args).creation_flags(CREATE_NO_WINDOW).spawn();
        }
    } else if t.starts_with(APPS_FOLDER) {
        if !invoke_item(t) {
            log::debug("apps: shell app launch failed");
        }
    } else if is_local_app(t) {
        system::open(t);
    }
}

fn pick_files() -> Result<Vec<String>> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM)?;
        dialog.SetTitle(w!("Select apps or shortcuts"))?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("Programs and shortcuts"),
            pszSpec: w!("*.exe;*.lnk"),
        }])?;
        dialog.Show(None)?;
        let items = dialog.GetResults()?;
        let path = |i| -> Result<String> {
            let p = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            Ok(s)
        };
        (0..items.GetCount()?).map(path).collect()
    }
}

/// Opens a background Windows file picker for `.exe` / `.lnk` files.
pub fn pick_app_dialog(tx: EventSender) {
    static UP: AtomicBool = AtomicBool::new(false);
    if UP.swap(true, Ordering::Relaxed) {
        return;
    }
    let spawned = std::thread::Builder::new().name("pick-apps".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        if let Ok(files) = pick_files() {
            if !files.is_empty() {
                tx.send(AppEvent::AppsPicked(files));
            }
        }
        UP.store(false, Ordering::Relaxed);
    });
    if let Err(e) = spawned {
        UP.store(false, Ordering::Relaxed);
        log::debug(&format!("apps picker thread failed: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_urls_and_local_apps() {
        assert!(is_url("https://claude.ai/"));
        assert!(is_url("http://localhost:8080/app"));
        assert!(!is_url("ftp://example.com"));
        assert!(!is_url("https://"));

        assert!(is_local_app(r"C:\Program Files\App\app.exe"));
        assert!(is_local_app(r"C:\Users\me\Desktop\App.lnk"));
        assert!(is_local_app(r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"));
        assert!(!is_local_app("cmd /c calc"));
        assert!(!is_local_app(r"C:\notes\readme.txt"));
    }

    #[test]
    fn derives_readable_names() {
        assert_eq!(derive_name("https://chat.mistral.ai/chat"), "Mistral");
        assert_eq!(derive_name("http://localhost:3000"), "Localhost");
        assert_eq!(derive_name(r"C:\Tools\Code.exe"), "Code");
    }

    #[test]
    fn add_remove_and_reorder_entries() {
        let mut list = Vec::new();
        assert!(!add_entry(&mut list, "", None));
        assert!(!add_entry(&mut list, "not-a-target", None));
        assert!(add_entry(&mut list, r"C:\Apps\One.exe", None));
        assert!(!add_entry(&mut list, r"c:\apps\one.exe", None)); // dedupe case-insensitive
        assert!(add_entry(&mut list, "https://github.com", Some("GitHub")));
        assert_eq!(list.len(), 2);

        assert!(!move_entry(&mut list, 0, -1));
        assert!(move_entry(&mut list, 0, 1));
        assert_eq!(list[0].name, "GitHub");

        assert!(!remove_entry(&mut list, 9));
        assert!(remove_entry(&mut list, 0));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "One");
    }

    #[test]
    fn parses_deck_actions_and_key_combos() {
        assert_eq!(parse_key_combo("ctrl+shift+m"), Some(vec![0x11, 0x10, b'M' as u16]));
        assert_eq!(parse_key_combo("f13"), Some(vec![0x7C]));
        assert_eq!(parse_key_combo("playpause"), Some(vec![0xB3]));
        assert_eq!(parse_key_combo("bogus"), None);

        assert!(is_valid_target("keys:ctrl+shift+m"));
        assert!(!is_valid_target("keys:invalid"));
        assert!(is_valid_target("cmd:notepad"));
        assert!(is_valid_target("ps:Get-Date"));
        assert!(is_valid_target("obs:record"));
        assert!(!is_valid_target("cmd:   "));

        assert_eq!(target_kind("keys:ctrl+c"), EntryKind::Keys);
        assert_eq!(target_kind("cmd:echo hi"), EntryKind::Cmd);
        assert_eq!(target_kind("ps:1+1"), EntryKind::Ps);
        assert_eq!(target_kind("obs:stream"), EntryKind::Obs);

        assert_eq!(
            parse_deck_input("Mute=keys:ctrl+shift+m"),
            Some((Some("Mute".into()), "keys:ctrl+shift+m".into()))
        );
        assert_eq!(
            parse_deck_input("https://github.com/a?b=1"),
            Some((None, "https://github.com/a?b=1".into()))
        );
    }

    #[test]
    fn json_round_trip_via_kept() {
        let file = kept::test_file("apps");
        let entries = vec![
            AppEntry { name: "Code".into(), target: r"C:\Tools\Code.exe".into() },
            AppEntry { name: "GitHub".into(), target: "https://github.com".into() },
        ];
        kept::save(&file, &entries).unwrap();
        let loaded: Vec<AppEntry> = kept::load(&file);
        assert_eq!(loaded, entries);
        let _ = std::fs::remove_file(&file);
    }
}
