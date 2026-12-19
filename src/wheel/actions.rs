//! Executes the slice action chosen on the radial wheel.

use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;

use super::SliceAction;
use crate::events::{AppEvent, EventSender};
use crate::net;
use crate::search::shell::show_in_folder;
use crate::shelf;
use crate::tools::{News, archive, convert, image_editor, metadata, pdf, qr, video_trim};

pub fn execute(action: &SliceAction, files: &[String], tx: &EventSender, hwnd: HWND) {
    if files.is_empty() {
        return;
    }
    match action {
        SliceAction::Convert(to) => {
            if let Some((kind, same_kind)) = convert::together(files) {
                let _stop = convert::start(9999, same_kind, kind, *to, tx.clone());
            } else {
                tx.send(AppEvent::Tool(News::ActionDone(Err("Unsupported file format for conversion".into()))));
            }
        }
        SliceAction::CompressZip => {
            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let tx = tx.clone();
            net::spawn("wheel-zip", move || {
                let res = archive::compress_zip(&paths).map(|p| format!("Created {}", file_name(&p)));
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::ExtractArchive => {
            let p = PathBuf::from(&files[0]);
            let tx = tx.clone();
            net::spawn("wheel-unzip", move || {
                let res = archive::extract(&p).map(|dir| format!("Extracted to {}", file_name(&dir)));
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::MergePdf => {
            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let tx = tx.clone();
            net::spawn("wheel-merge-pdf", move || {
                let res = paths
                    .first()
                    .and_then(|p| p.parent().map(|d| convert::free_name(d, "merged", "pdf", Path::exists)))
                    .ok_or_else(|| "No parent directory".to_string())
                    .and_then(|out| pdf::merge(&paths, &out).map(|()| format!("Saved {}", file_name(&out))));
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::SplitPdf => {
            let p = PathBuf::from(&files[0]);
            let tx = tx.clone();
            net::spawn("wheel-split-pdf", move || {
                let res = p
                    .parent()
                    .ok_or_else(|| "No parent directory".to_string())
                    .and_then(|d| {
                        let out_dir = d.join(format!("{}_pages", p.file_stem().and_then(|s| s.to_str()).unwrap_or("pdf")));
                        pdf::split_pages(&p, &out_dir).map(|v| format!("Split into {} pages", v.len()))
                    });
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::ReadQr => {
            let p = PathBuf::from(&files[0]);
            let tx = tx.clone();
            net::spawn("wheel-qr", move || {
                let res = qr::decode_file(&p);
                if let Ok(ref text) = res {
                    let _ = copy_text_to_clipboard(HWND(std::ptr::null_mut()), text);
                }
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::StripMeta => {
            let p = PathBuf::from(&files[0]);
            let tx = tx.clone();
            net::spawn("wheel-meta", move || {
                let res = metadata::strip_metadata(&p).map(|out| format!("Clean copy: {}", file_name(&out)));
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::EditImage => {
            image_editor::open(Path::new(&files[0]), tx.clone());
        }
        SliceAction::TrimVideo => {
            video_trim::open(Path::new(&files[0]), tx.clone());
        }
        SliceAction::CopyPath => {
            let joined = files.join("\r\n");
            let res = copy_text_to_clipboard(hwnd, &joined).map(|()| "Path copied to clipboard".to_string());
            tx.send(AppEvent::Tool(News::ActionDone(res)));
        }
        SliceAction::OpenTerminal => {
            let first = Path::new(&files[0]);
            let dir = if first.is_dir() { first } else { first.parent().unwrap_or(first) };
            let wt = Command::new("wt.exe").args(["-d", &dir.to_string_lossy()]).spawn();
            if wt.is_err() {
                let _ = Command::new("cmd.exe").args(["/K", "cd", "/d", &dir.to_string_lossy()]).spawn();
            }
        }
        SliceAction::OpenFolder => {
            show_in_folder(&files[0]);
        }
        SliceAction::SendToShelf => {
            tx.send(AppEvent::Shelf(shelf::News::Dropped {
                files: files.to_vec(),
                x: 0,
                y: 0,
                convert: false,
            }));
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn copy_text_to_clipboard(hwnd: HWND, text: &str) -> Result<(), String> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return Err("Could not open clipboard".into());
        }
        let _ = EmptyClipboard();
        let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| {
            let _ = CloseClipboard();
            e.to_string()
        })?;
        let ptr = GlobalLock(hmem) as *mut u16;
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);
        }
        if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hmem.0))).is_err() {
            let _ = CloseClipboard();
            return Err("Could not write clipboard".into());
        }
        let _ = CloseClipboard();
    }
    Ok(())
}
