//! Lightweight native Win32/Direct2D Video Trim editor (In/Out markers + FFmpeg).

use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, ID2D1HwndRenderTarget,
};
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW, SW_SHOWNORMAL, ShowWindow,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_PAINT, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use super::News;
use super::convert::free_name;
use super::toolchain::{ToolKind, find};
use crate::events::{AppEvent, EventSender};
use crate::net;
use crate::render::device::RenderDevice;

const CLASS: PCWSTR = w!("KortexVideoTrim");
const WIN_W: i32 = 640;
const WIN_H: i32 = 220;

#[derive(Clone, Debug, PartialEq)]
pub struct TrimRange {
    pub duration_s: f64,
    pub start_s: f64,
    pub end_s: f64,
    pub cursor_s: f64,
}

impl TrimRange {
    pub fn new(duration_s: f64) -> Self {
        let d = duration_s.max(1.0);
        Self { duration_s: d, start_s: 0.0, end_s: d, cursor_s: 0.0 }
    }

    pub fn seek_by(&mut self, delta_s: f64) {
        self.cursor_s = (self.cursor_s + delta_s).clamp(0.0, self.duration_s);
    }

    pub fn mark_in(&mut self) {
        self.start_s = self.cursor_s.min((self.end_s - 0.5).max(0.0));
    }

    pub fn mark_out(&mut self) {
        self.end_s = self.cursor_s.max((self.start_s + 0.5).min(self.duration_s));
    }
}

pub fn format_time(s: f64) -> String {
    let s = s.max(0.0);
    let mins = (s / 60.0).floor() as u64;
    let secs = s % 60.0;
    format!("{mins:02}:{secs:04.1}")
}

pub fn ffmpeg_args(src: &Path, dst: &Path, start_s: f64, end_s: f64, reencode: bool) -> Vec<String> {
    let mut args = vec![
        "-y".to_string(),
        "-ss".to_string(),
        format!("{start_s:.3}"),
        "-to".to_string(),
        format!("{end_s:.3}"),
        "-i".to_string(),
        src.to_string_lossy().into_owned(),
    ];
    if reencode {
        args.extend(["-c:v".into(), "libx264".into(), "-crf".into(), "23".into(), "-c:a".into(), "aac".into()]);
    } else {
        args.extend(["-c".into(), "copy".into()]);
    }
    args.push(dst.to_string_lossy().into_owned());
    args
}

fn probe_duration(path: &Path) -> f64 {
    let Some(ffprobe) = find(ToolKind::Ffprobe) else {
        return 60.0;
    };
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=noprint_wrappers=1:nokey=1"])
        .arg(path)
        .creation_flags(0x0800_0000)
        .output();
    if let Ok(o) = out
        && o.status.success()
        && let Ok(v) = String::from_utf8_lossy(&o.stdout).trim().parse::<f64>()
        && v > 0.5
    {
        return v;
    }
    60.0
}

struct TrimData {
    path: PathBuf,
    tx: EventSender,
    range: TrimRange,
    rt: Option<(RenderDevice, ID2D1HwndRenderTarget, u32, u32)>,
}

thread_local! {
    static ACTIVE: RefCell<Option<TrimData>> = const { RefCell::new(None) };
}

pub fn open(path: &Path, tx: EventSender) {
    if !path.is_file() {
        tx.send(AppEvent::Tool(News::ActionDone(Err("Video file not found".into()))));
        return;
    }
    let duration = probe_duration(path);
    let path = path.to_path_buf();
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW { lpfnWndProc: Some(wnd_proc), hInstance: inst.into(), lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&wc);
        let title_w: Vec<u16> = format!("Kortex Video Trim — {}", path.file_name().and_then(|s| s.to_str()).unwrap_or(""))
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            CLASS,
            PCWSTR(title_w.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            200,
            180,
            WIN_W,
            WIN_H,
            None,
            None,
            Some(inst.into()),
            None,
        ) else {
            return;
        };
        ACTIVE.with_borrow_mut(|slot| {
            *slot = Some(TrimData { path, tx, range: TrimRange::new(duration), rt: None });
        });
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

fn run_trim(path: PathBuf, range: TrimRange, tx: EventSender) {
    net::spawn("video-trim", move || {
        let Some(ffmpeg) = find(ToolKind::Ffmpeg) else {
            tx.send(AppEvent::Tool(News::ActionDone(Err("FFmpeg is required for Video Trim (install from Tools)".into()))));
            return;
        };
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let stem = format!("{}_trimmed", path.file_stem().and_then(|s| s.to_str()).unwrap_or("video"));
        let dst = free_name(parent, &stem, "mp4", Path::exists);
        let args = ffmpeg_args(&path, &dst, range.start_s, range.end_s, false);
        let res = Command::new(ffmpeg)
            .args(&args)
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| format!("FFmpeg failed: {e}"))
            .and_then(|o| {
                if o.status.success() && dst.is_file() {
                    Ok(format!("Saved {}", dst.file_name().and_then(|s| s.to_str()).unwrap_or("trimmed.mp4")))
                } else {
                    Err(format!("Trim failed: {}", String::from_utf8_lossy(&o.stderr)))
                }
            });
        tx.send(AppEvent::Tool(News::ActionDone(res)));
    });
}

const BTNS: [&str; 6] = ["-1s", "+1s", k!("Set In (I)"), k!("Set Out (O)"), k!("Trim & Save"), k!("Cancel")];

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            }
            paint_trim(hwnd);
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut close = false;
            ACTIVE.with_borrow_mut(|slot| {
                let Some(d) = slot.as_mut() else { return };
                if (60..=100).contains(&y) {
                    let mut rc = windows::Win32::Foundation::RECT::default();
                    unsafe {
                        let _ = GetClientRect(hwnd, &mut rc);
                    }
                    let bar_w = ((rc.right - rc.left) as f32 - 48.0).max(1.0);
                    let frac = ((x as f32 - 24.0) / bar_w).clamp(0.0, 1.0) as f64;
                    d.range.cursor_s = frac * d.range.duration_s;
                } else if y > 115 {
                    let idx = ((x - 20) / 96).clamp(0, 5) as usize;
                    match idx {
                        0 => d.range.seek_by(-1.0),
                        1 => d.range.seek_by(1.0),
                        2 => d.range.mark_in(),
                        3 => d.range.mark_out(),
                        4 => {
                            run_trim(d.path.clone(), d.range.clone(), d.tx.clone());
                            close = true;
                        }
                        5 => close = true,
                        _ => {}
                    }
                }
            });
            if close {
                let _ = unsafe { DestroyWindow(hwnd) };
            } else {
                let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                ACTIVE.with_borrow(|slot| {
                    if let Some(d) = slot.as_ref() {
                        run_trim(d.path.clone(), d.range.clone(), d.tx.clone());
                    }
                });
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            ACTIVE.with_borrow_mut(|slot| {
                let Some(d) = slot.as_mut() else { return };
                match vk {
                    k if k == VK_LEFT.0 => d.range.seek_by(-1.0),
                    k if k == VK_RIGHT.0 => d.range.seek_by(1.0),
                    k if k == b'I' as u16 => d.range.mark_in(),
                    k if k == b'O' as u16 => d.range.mark_out(),
                    _ => {}
                }
            });
            let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
            LRESULT(0)
        }
        WM_DESTROY => {
            ACTIVE.with_borrow_mut(|slot| *slot = None);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn create_trim_rt(hwnd: HWND, w: u32, h: u32) -> Option<(RenderDevice, ID2D1HwndRenderTarget, u32, u32)> {
    let dev = RenderDevice::new().ok()?;
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
        hwnd,
        pixelSize: D2D_SIZE_U { width: w, height: h },
        presentOptions: D2D1_PRESENT_OPTIONS_NONE,
    };
    let rt: ID2D1HwndRenderTarget = unsafe { dev.d2d_factory.CreateHwndRenderTarget(&props, &hwnd_props) }.ok()?;
    Some((dev, rt, w, h))
}

fn paint_trim(hwnd: HWND) {
    let mut rc = windows::Win32::Foundation::RECT::default();
    unsafe {
        if GetClientRect(hwnd, &mut rc).is_err() {
            return;
        }
    }
    let w = (rc.right - rc.left).max(1) as u32;
    let h = (rc.bottom - rc.top).max(1) as u32;

    ACTIVE.with_borrow_mut(|slot| {
        let Some(d) = slot.as_mut() else { return };
        if d.rt.as_ref().is_none_or(|(_, _, rw, rh)| *rw != w || *rh != h) {
            d.rt = create_trim_rt(hwnd, w, h);
        }
        let Some((dev, rt, _, _)) = d.rt.as_ref() else { return };
        let end_res = unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.09, g: 0.10, b: 0.12, a: 1.0 }));
            if let Ok(bg_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.18, g: 0.20, b: 0.24, a: 1.0 }, None)
                && let Ok(hi_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.28, g: 0.56, b: 0.96, a: 1.0 }, None)
                && let Ok(cur_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.98, g: 0.80, b: 0.20, a: 1.0 }, None)
                && let Ok(txt_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.95, g: 0.96, b: 0.98, a: 1.0 }, None)
                && let Ok(fmt) = dev.dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STYLE_NORMAL,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STRETCH_NORMAL,
                    12.5,
                    w!("en-us"),
                )
            {
                let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let info = format!(
                    "In: {}   Cursor: {}   Out: {}   (Total: {})",
                    format_time(d.range.start_s),
                    format_time(d.range.cursor_s),
                    format_time(d.range.end_s),
                    format_time(d.range.duration_s),
                );
                let info_w: Vec<u16> = info.encode_utf16().collect();
                rt.DrawText(&info_w, &fmt, &D2D_RECT_F { left: 20.0, top: 22.0, right: w as f32 - 20.0, bottom: 48.0 }, &txt_b, Default::default(), Default::default());

                let bar_w = (w as f32 - 48.0).max(1.0);
                let bar = D2D_RECT_F { left: 24.0, top: 68.0, right: 24.0 + bar_w, bottom: 92.0 };
                rt.FillRectangle(&bar, &bg_b);
                let s_x = 24.0 + (d.range.start_s / d.range.duration_s) as f32 * bar_w;
                let e_x = 24.0 + (d.range.end_s / d.range.duration_s) as f32 * bar_w;
                rt.FillRectangle(&D2D_RECT_F { left: s_x, top: 68.0, right: e_x, bottom: 92.0 }, &hi_b);
                let c_x = 24.0 + (d.range.cursor_s / d.range.duration_s) as f32 * bar_w;
                rt.FillRectangle(&D2D_RECT_F { left: c_x - 2.0, top: 62.0, right: c_x + 2.0, bottom: 98.0 }, &cur_b);

                for (i, label) in BTNS.iter().enumerate() {
                    let r = D2D_RECT_F { left: 20.0 + (i as f32) * 96.0, top: 124.0, right: 20.0 + (i as f32 + 1.0) * 96.0 - 6.0, bottom: 158.0 };
                    rt.FillRectangle(&r, if i == 4 { &hi_b } else { &bg_b });
                    let text = if i < 2 { *label } else { crate::i18n::tr(label) };
                    let lw: Vec<u16> = text.encode_utf16().collect();
                    rt.DrawText(&lw, &fmt, &D2D_RECT_F { top: r.top + 8.0, ..r }, &txt_b, Default::default(), Default::default());
                }
            }
            rt.EndDraw(None, None)
        };
        if end_res.is_err() {
            d.rt = None;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_range_clamps_and_marks_in_out() {
        let mut r = TrimRange::new(120.0);
        r.seek_by(15.5);
        r.mark_in();
        r.seek_by(40.0);
        r.mark_out();
        assert!((r.start_s - 15.5).abs() < 0.01);
        assert!((r.end_s - 55.5).abs() < 0.01);
        r.seek_by(500.0);
        assert_eq!(r.cursor_s, 120.0);
    }

    #[test]
    fn formats_time_and_builds_ffmpeg_args() {
        assert_eq!(format_time(75.4), "01:15.4");
        let args = ffmpeg_args(Path::new("a.mp4"), Path::new("a_trimmed.mp4"), 5.0, 20.0, false);
        assert!(args.contains(&"-ss".into()));
        assert!(args.contains(&"copy".into()));
    }
}
