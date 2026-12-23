//! Simple foreground-app automation rules (`[automation]` in `config.toml`).
//!
//! Runs zero background polling: triggered strictly from `App::on_foreground`
//! whenever Windows reports a foreground window change.

use std::path::Path;

use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::config::{AutomationCfg, AutomationRule};
use crate::taskmgr::sys::exe_path;

/// Lowercase executable file name (e.g. `"cs2.exe"`) of the current foreground window.
pub fn foreground_exe() -> Option<String> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    let path = exe_path(pid)?;
    Path::new(&path).file_name()?.to_str().map(|s| s.to_ascii_lowercase())
}

/// Finds the first rule matching `exe` (case-insensitive, `.exe` suffix optional).
pub fn match_rule<'a>(exe: &str, rules: &'a [AutomationRule]) -> Option<(usize, &'a AutomationRule)> {
    let full = exe.trim().to_ascii_lowercase();
    let stem = full.strip_suffix(".exe").unwrap_or(&full);
    rules.iter().enumerate().find(|(_, r)| {
        let target = r.app.trim().to_ascii_lowercase();
        if target.is_empty() {
            return false;
        }
        let t_stem = target.strip_suffix(".exe").unwrap_or(&target);
        target == full || t_stem == stem
    })
}

/// Tracks the last foreground executable so each rule fires once per app switch.
#[derive(Default)]
pub struct Engine {
    last_exe: Option<String>,
}

impl Engine {
    pub fn check(&mut self, exe: Option<String>, cfg: &AutomationCfg) -> Option<AutomationRule> {
        if !cfg.enabled || cfg.rules.is_empty() {
            self.last_exe = exe;
            return None;
        }
        let current = exe?;
        if self.last_exe.as_deref() == Some(current.as_str()) {
            return None;
        }
        self.last_exe = Some(current.clone());
        match_rule(&current, &cfg.rules).map(|(_, r)| r.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(app: &str, vol: u8) -> AutomationRule {
        AutomationRule { app: app.into(), volume: Some(vol), mute_mic: None, theme: None, notify: false }
    }

    #[test]
    fn matches_with_or_without_exe_extension() {
        let rules = [rule("CS2", 35), rule("obs64.exe", 80)];
        assert_eq!(match_rule("cs2.exe", &rules).map(|(i, _)| i), Some(0));
        assert_eq!(match_rule("OBS64.EXE", &rules).map(|(i, _)| i), Some(1));
        assert_eq!(match_rule("notepad.exe", &rules), None);
    }

    #[test]
    fn engine_fires_once_per_switch_and_respects_enabled() {
        let mut eng = Engine::default();
        let cfg = AutomationCfg { enabled: true, rules: vec![rule("cs2.exe", 25)] };

        assert_eq!(eng.check(Some("cs2.exe".into()), &cfg).and_then(|r| r.volume), Some(25));
        assert_eq!(eng.check(Some("cs2.exe".into()), &cfg), None);
        assert_eq!(eng.check(Some("chrome.exe".into()), &cfg), None);
        assert_eq!(eng.check(Some("cs2.exe".into()), &cfg).and_then(|r| r.volume), Some(25));

        let off = AutomationCfg { enabled: false, ..cfg };
        assert_eq!(eng.check(Some("explorer.exe".into()), &off), None);
    }
}
