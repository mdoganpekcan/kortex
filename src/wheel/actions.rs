//! Executes the slice action chosen on the radial wheel.

use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

use super::SliceAction;
use crate::events::{AppEvent, EventSender};
use crate::net;
use crate::search::shell::show_in_folder;
use crate::shelf;
use crate::tools::{
    News, archive, convert::{self, Kind}, image_editor, metadata, nashi_media, nashi_photo, pdf, pdf_organize, qr, video_trim,
};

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
        SliceAction::Compress => {
            let p = PathBuf::from(&files[0]);
            let tx = tx.clone();
            net::spawn("wheel-compress", move || {
                let kind = convert::kind_of(&p.to_string_lossy());
                let res = match kind {
                    Some(Kind::Picture) => nashi_photo::compress_image(&p).map(|o| format!("Saved {}", file_name(&o))),
                    Some(Kind::Video) | Some(Kind::Sound) => nashi_media::compress_media(&p).map(|o| format!("Saved {}", file_name(&o))),
                    Some(Kind::Pdf) => {
                        let out = p.parent().map(|d| {
                            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("pdf");
                            convert::free_name(d, &format!("{stem}_compressed"), "pdf", Path::exists)
                        });
                        match out {
                            Some(o) => pdf::rotate_pages(&p, &o, 0).map(|()| format!("Saved {}", file_name(&o))),
                            None => Err("No parent directory".into()),
                        }
                    }
                    _ => archive::compress_zip(&[p]).map(|o| format!("Created {}", file_name(&o))),
                };
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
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
        SliceAction::OrganizePdf => {
            pdf_organize::open(Path::new(&files[0]), tx.clone());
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
        SliceAction::EditPhoto | SliceAction::AnnotateImage | SliceAction::CropImage | SliceAction::RedactImage => {
            image_editor::open(Path::new(&files[0]), tx.clone());
        }
        SliceAction::AddBackground => {
            let p = PathBuf::from(&files[0]);
            let tx = tx.clone();
            net::spawn("wheel-bg", move || {
                let res = nashi_photo::add_background(&p).map(|o| format!("Saved {}", file_name(&o)));
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::CreatePdf => {
            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let tx = tx.clone();
            net::spawn("wheel-img-pdf", move || {
                let res = nashi_photo::create_pdf_from_images(&paths).map(|o| format!("Saved {}", file_name(&o)));
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::CreateCollage => {
            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let tx = tx.clone();
            net::spawn("wheel-collage", move || {
                let res = nashi_photo::create_collage(&paths).map(|o| format!("Saved {}", file_name(&o)));
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::TrimVideo | SliceAction::TrimAudio => {
            video_trim::open(Path::new(&files[0]), tx.clone());
        }
        SliceAction::MuteVideo => spawn_media(files, tx, "wheel-mute", |p| nashi_media::mute_video(&p)),
        SliceAction::CropVideo => spawn_media(files, tx, "wheel-crop-vid", |p| nashi_media::crop_video(&p)),
        SliceAction::ChangeVideoSpeed => spawn_media(files, tx, "wheel-speed", |p| nashi_media::change_video_speed(&p, 2.0)),
        SliceAction::VideoSnapshots => spawn_media(files, tx, "wheel-snaps", |p| nashi_media::video_snapshots(&p)),
        SliceAction::SplitVideo => spawn_media(files, tx, "wheel-split-vid", |p| nashi_media::split_video(&p)),
        SliceAction::RedactVideo => spawn_media(files, tx, "wheel-redact-vid", |p| nashi_media::redact_video(&p)),
        SliceAction::NormalizeAudio => spawn_media(files, tx, "wheel-norm", |p| nashi_media::normalize_audio(&p)),
        SliceAction::AudioChannels => spawn_media(files, tx, "wheel-mono", |p| nashi_media::audio_channels(&p)),
        SliceAction::BleepAudio => spawn_media(files, tx, "wheel-bleep", |p| nashi_media::bleep_audio(&p)),
        SliceAction::AudioVisualizer => spawn_media(files, tx, "wheel-vis", |p| nashi_media::audio_to_video(&p)),
        SliceAction::JoinVideos => {
            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let tx = tx.clone();
            net::spawn("wheel-join", move || {
                let res = nashi_media::join_videos(&paths).map(|o| format!("Saved {}", file_name(&o)));
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
        }
        SliceAction::Share => unsafe {
            let _ = ShellExecuteW(None, w!("properties"), &HSTRING::from(&files[0]), None, None, SW_SHOWNORMAL);
        },
        SliceAction::CopyTo | SliceAction::MoveTo => {
            let is_move = matches!(action, SliceAction::MoveTo);
            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let tx = tx.clone();
            net::spawn("wheel-copy-move", move || {
                let res = copy_or_move(&paths, is_move);
                tx.send(AppEvent::Tool(News::ActionDone(res)));
            });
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

fn spawn_media(files: &[String], tx: &EventSender, name: &'static str, f: impl FnOnce(PathBuf) -> Result<PathBuf, String> + Send + 'static) {
    let p = PathBuf::from(&files[0]);
    let tx = tx.clone();
    net::spawn(name, move || {
        let res = f(p).map(|o| format!("Saved {}", file_name(&o)));
        tx.send(AppEvent::Tool(News::ActionDone(res)));
    });
}

fn pick_folder() -> Result<Option<PathBuf>, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            match dialog.Show(None) {
                Ok(()) => {}
                Err(e) if e.code() == windows::Win32::Foundation::ERROR_CANCELLED.to_hresult() => return Ok(None),
                Err(e) => return Err(e),
            }
            let item = dialog.GetResult()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(pw_to_string(pw));
            CoTaskMemFree(Some(pw.0 as *const _));
            Ok(Some(path))
        })();
        CoUninitialize();
        res.map_err(|e| format!("Folder dialog failed: {e}"))
    }
}

unsafe fn pw_to_string(pw: windows::core::PWSTR) -> String {
    unsafe {
        let mut len = 0usize;
        while *pw.0.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(pw.0, len))
    }
}

fn copy_or_move(paths: &[PathBuf], is_move: bool) -> Result<String, String> {
    let Some(dest_dir) = pick_folder()? else {
        return Ok("Cancelled".into());
    };
    let mut done = 0usize;
    for src in paths {
        let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("");
        let target = if ext.is_empty() {
            let cand = dest_dir.join(stem);
            if cand.exists() { dest_dir.join(format!("{stem}_copy")) } else { cand }
        } else {
            convert::free_name(&dest_dir, stem, ext, Path::exists)
        };
        if is_move {
            if std::fs::rename(src, &target).is_err() {
                std::fs::copy(src, &target).map_err(|e| format!("Copy failed: {e}"))?;
                std::fs::remove_file(src).map_err(|e| format!("Remove original failed: {e}"))?;
            }
        } else {
            std::fs::copy(src, &target).map_err(|e| format!("Copy failed: {e}"))?;
        }
        done += 1;
    }
    Ok(if is_move { format!("Moved {done} item(s)") } else { format!("Copied {done} item(s)") })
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
