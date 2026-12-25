//! Zero-polling watcher for `<vault>\tasks` using `FindFirstChangeNotificationW`.
//!
//! Whenever an Antigravity session or Kortex creates, edits, or completes a task
//! in `<vault>\tasks\*.md`, pushes the refreshed open task list to the UI thread
//! and pops a subtle Dynamic Island notification for newly added tasks.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FindCloseChangeNotification,
    FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::core::HSTRING;

use super::{News, cli};
use crate::events::{AppEvent, EventSender};
use crate::log;

const DEBOUNCE: Duration = Duration::from_millis(250);
const GLYPH_TASK: char = '\u{E73E}';

pub fn spawn(vault: String, tx: EventSender) {
    if vault.trim().is_empty() {
        return;
    }
    let dir = PathBuf::from(&vault).join("tasks");
    if !dir.is_dir() {
        return;
    }
    let spawned = std::thread::Builder::new().name("beyin-tasks-watch".into()).spawn(move || unsafe {
        let initial = cli::list_open_tasks(&vault);
        let mut known: HashSet<String> = initial.iter().map(|t| t.id.clone()).collect();
        tx.send(AppEvent::Beyin(News::Tasks(initial)));

        let handle = match FindFirstChangeNotificationW(
            &HSTRING::from(dir.as_os_str()),
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
        ) {
            Ok(h) => h,
            Err(e) => {
                log::debug(&format!("beyin tasks watch unavailable: {e}"));
                return;
            }
        };
        while WaitForSingleObject(handle, INFINITE) == WAIT_OBJECT_0 {
            std::thread::sleep(DEBOUNCE);
            let current = cli::list_open_tasks(&vault);
            for t in &current {
                if known.insert(t.id.clone()) {
                    tx.send(AppEvent::Notify {
                        glyph: GLYPH_TASK,
                        title: "Beyin".into(),
                        detail: format!("+ {}", t.title),
                    });
                }
            }
            known = current.iter().map(|t| t.id.clone()).collect();
            tx.send(AppEvent::Beyin(News::Tasks(current)));
            if FindNextChangeNotification(handle).is_err() {
                break;
            }
        }
        let _ = FindCloseChangeNotification(handle);
    });
    if let Err(e) = spawned {
        log::debug(&format!("beyin tasks watch thread failed: {e}"));
    }
}
