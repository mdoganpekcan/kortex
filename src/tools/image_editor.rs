//! Lightweight native Win32/Direct2D Image Crop, Annotate & Redact editor.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_PROPERTIES, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    ID2D1Bitmap, ID2D1HwndRenderTarget,
};
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_ESCAPE, VK_RETURN, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW, SW_SHOWNORMAL, ShowWindow,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WNDCLASSW,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use super::News;
use super::convert::free_name;
use crate::events::{AppEvent, EventSender};
use crate::render::device::RenderDevice;
use crate::render::image::decode_pixels;
use crate::render::picture;

const CLASS: PCWSTR = w!("KortexImageEditor");
const TOOLBAR_H: f32 = 40.0;
const WIN_W: i32 = 900;
const WIN_H: i32 = 640;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditorTool {
    Crop,
    Arrow,
    Rect,
    Blur,
    SolidRedact,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Arrow { x1: i32, y1: i32, x2: i32, y2: i32 },
    Rect { x: i32, y: i32, w: i32, h: i32 },
    Blur { x: i32, y: i32, w: i32, h: i32 },
    Solid { x: i32, y: i32, w: i32, h: i32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditorState {
    pub img_w: u32,
    pub img_h: u32,
    pub tool: EditorTool,
    pub crop: Option<(u32, u32, u32, u32)>,
    pub marks: Vec<Mark>,
}

impl EditorState {
    pub fn new(img_w: u32, img_h: u32) -> Self {
        Self { img_w: img_w.max(1), img_h: img_h.max(1), tool: EditorTool::Crop, crop: None, marks: Vec::new() }
    }

    pub fn undo(&mut self) -> bool {
        self.marks.pop().is_some()
    }

    pub fn set_crop(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let x0 = x.clamp(0, self.img_w as i32) as u32;
        let y0 = y.clamp(0, self.img_h as i32) as u32;
        let x1 = (x + w).clamp(0, self.img_w as i32) as u32;
        let y1 = (y + h).clamp(0, self.img_h as i32) as u32;
        let (lx, rx) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        let (ty, by) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
        if rx > lx + 4 && by > ty + 4 {
            self.crop = Some((lx, ty, rx - lx, by - ty));
        }
    }

    /// Applies all marks and optional crop to a BGRA buffer without mutating the source.
    pub fn apply_to_bgra(&self, src: &[u8]) -> (u32, u32, Vec<u8>) {
        let w = self.img_w as usize;
        let h = self.img_h as usize;
        let mut buf = src.to_vec();
        if buf.len() < w * h * 4 {
            return (self.img_w, self.img_h, buf);
        }

        for m in &self.marks {
            match *m {
                Mark::Solid { x, y, w: rw, h: rh } => {
                    let (x0, y0, x1, y1) = clamp_rect(x, y, rw, rh, w, h);
                    for py in y0..y1 {
                        for px in x0..x1 {
                            let i = (py * w + px) * 4;
                            buf[i] = 0;
                            buf[i + 1] = 0;
                            buf[i + 2] = 0;
                            buf[i + 3] = 255;
                        }
                    }
                }
                Mark::Blur { x, y, w: rw, h: rh } => {
                    let (x0, y0, x1, y1) = clamp_rect(x, y, rw, rh, w, h);
                    let block = 12usize;
                    let mut by = y0;
                    while by < y1 {
                        let mut bx = x0;
                        while bx < x1 {
                            let sample = ((by + (block / 2).min(y1 - by - 1)) * w + (bx + (block / 2).min(x1 - bx - 1))) * 4;
                            let px_val = [buf[sample], buf[sample + 1], buf[sample + 2], buf[sample + 3]];
                            for py in by..(by + block).min(y1) {
                                for px in bx..(bx + block).min(x1) {
                                    let i = (py * w + px) * 4;
                                    buf[i..i + 4].copy_from_slice(&px_val);
                                }
                            }
                            bx += block;
                        }
                        by += block;
                    }
                }
                Mark::Rect { x, y, w: rw, h: rh } => {
                    let (x0, y0, x1, y1) = clamp_rect(x, y, rw, rh, w, h);
                    draw_rect_border(&mut buf, w, h, x0, y0, x1, y1, [40, 60, 240, 255], 3);
                }
                Mark::Arrow { x1, y1, x2, y2 } => {
                    draw_line(&mut buf, w, h, x1, y1, x2, y2, [40, 60, 240, 255], 3);
                    // Arrowhead wings
                    let dx = (x2 - x1) as f32;
                    let dy = (y2 - y1) as f32;
                    let ang = dy.atan2(dx);
                    let head_len = 16.0f32;
                    for delta in [2.6f32, -2.6f32] {
                        let hx = x2 + (head_len * (ang + delta).cos()).round() as i32;
                        let hy = y2 + (head_len * (ang + delta).sin()).round() as i32;
                        draw_line(&mut buf, w, h, x2, y2, hx, hy, [40, 60, 240, 255], 3);
                    }
                }
            }
        }

        if let Some((cx, cy, cw, ch)) = self.crop {
            let cw = (cw as usize).min(w.saturating_sub(cx as usize)).max(1);
            let ch = (ch as usize).min(h.saturating_sub(cy as usize)).max(1);
            let mut out = vec![0u8; cw * ch * 4];
            for row in 0..ch {
                let src_off = ((cy as usize + row) * w + cx as usize) * 4;
                let dst_off = row * cw * 4;
                out[dst_off..dst_off + cw * 4].copy_from_slice(&buf[src_off..src_off + cw * 4]);
            }
            (cw as u32, ch as u32, out)
        } else {
            (self.img_w, self.img_h, buf)
        }
    }
}

fn clamp_rect(x: i32, y: i32, rw: i32, rh: i32, max_w: usize, max_h: usize) -> (usize, usize, usize, usize) {
    let x0 = x.min(x + rw).clamp(0, max_w as i32) as usize;
    let x1 = x.max(x + rw).clamp(0, max_w as i32) as usize;
    let y0 = y.min(y + rh).clamp(0, max_h as i32) as usize;
    let y1 = y.max(y + rh).clamp(0, max_h as i32) as usize;
    (x0, y0, x1, y1)
}

fn put_thick(buf: &mut [u8], w: usize, h: usize, x: i32, y: i32, col: [u8; 4], r: i32) {
    for dy in -r..=r {
        for dx in -r..=r {
            let px = x + dx;
            let py = y + dy;
            if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
                let i = (py as usize * w + px as usize) * 4;
                buf[i..i + 4].copy_from_slice(&col);
            }
        }
    }
}

fn draw_line(buf: &mut [u8], w: usize, h: usize, x1: i32, y1: i32, x2: i32, y2: i32, col: [u8; 4], thick: i32) {
    let steps = (x2 - x1).abs().max((y2 - y1).abs()).max(1);
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let x = (x1 as f32 + (x2 - x1) as f32 * t).round() as i32;
        let y = (y1 as f32 + (y2 - y1) as f32 * t).round() as i32;
        put_thick(buf, w, h, x, y, col, thick / 2);
    }
}

fn draw_rect_border(buf: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize, col: [u8; 4], thick: i32) {
    let (x0, y0, x1, y1) = (x0 as i32, y0 as i32, x1 as i32, y1 as i32);
    draw_line(buf, w, h, x0, y0, x1, y0, col, thick);
    draw_line(buf, w, h, x1, y0, x1, y1, col, thick);
    draw_line(buf, w, h, x1, y1, x0, y1, col, thick);
    draw_line(buf, w, h, x0, y1, x0, y0, col, thick);
}

struct WindowData {
    hwnd: HWND,
    path: PathBuf,
    tx: EventSender,
    bgra: Vec<u8>,
    state: EditorState,
    drag_start: Option<(i32, i32)>,
    drag_cur: Option<(i32, i32)>,
    rt: Option<(RenderDevice, ID2D1HwndRenderTarget, u32, u32)>,
}

thread_local! {
    static ACTIVE: RefCell<Option<WindowData>> = const { RefCell::new(None) };
}

pub fn open(path: &Path, tx: EventSender) {
    let Ok(bytes) = std::fs::read(path) else {
        tx.send(AppEvent::Tool(News::ActionDone(Err("Cannot read image file".into()))));
        return;
    };
    let Ok((w, h, bgra)) = decode_pixels(&bytes, 2400) else {
        tx.send(AppEvent::Tool(News::ActionDone(Err("Cannot decode image file".into()))));
        return;
    };
    let path = path.to_path_buf();

    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: inst.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let title_w: Vec<u16> = format!("Kortex Image Editor — {}", path.file_name().and_then(|s| s.to_str()).unwrap_or(""))
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            CLASS,
            PCWSTR(title_w.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            120,
            80,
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
            *slot = Some(WindowData {
                hwnd,
                path,
                tx,
                bgra,
                state: EditorState::new(w, h),
                drag_start: None,
                drag_cur: None,
                rt: None,
            });
        });
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

fn save_copy(data: &WindowData) {
    let (cw, ch, out_bgra) = data.state.apply_to_bgra(&data.bgra);
    let parent = data.path.parent().unwrap_or_else(|| Path::new("."));
    let stem = format!("{}_edited", data.path.file_stem().and_then(|s| s.to_str()).unwrap_or("image"));
    let out_path = free_name(parent, &stem, "png", Path::exists);

    let res = picture::factory()
        .and_then(|wic| picture::encode(&wic, cw, ch, &out_bgra, picture::Format::Png))
        .map_err(|e| format!("Encode failed: {e}"))
        .and_then(|bytes| std::fs::write(&out_path, bytes).map_err(|e| e.to_string()))
        .map(|()| format!("Saved {}", out_path.file_name().and_then(|s| s.to_str()).unwrap_or("edited.png")));
    data.tx.send(AppEvent::Tool(News::ActionDone(res)));
}

fn canvas_transform(win_w: f32, win_h: f32, img_w: u32, img_h: u32) -> (f32, f32, f32) {
    let avail_h = (win_h - TOOLBAR_H - 16.0).max(1.0);
    let avail_w = (win_w - 16.0).max(1.0);
    let scale = (avail_w / img_w.max(1) as f32).min(avail_h / img_h.max(1) as f32);
    let dw = img_w as f32 * scale;
    let dh = img_h as f32 * scale;
    let ox = (win_w - dw) / 2.0;
    let oy = TOOLBAR_H + 8.0 + (avail_h - dh) / 2.0;
    (ox, oy, scale)
}

fn win_to_img(wx: i32, wy: i32, hwnd: HWND, img_w: u32, img_h: u32) -> (i32, i32) {
    let mut rc = windows::Win32::Foundation::RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let (ox, oy, scale) = canvas_transform((rc.right - rc.left) as f32, (rc.bottom - rc.top) as f32, img_w, img_h);
    let ix = ((wx as f32 - ox) / scale).round() as i32;
    let iy = ((wy as f32 - oy) / scale).round() as i32;
    (ix.clamp(0, img_w as i32), iy.clamp(0, img_h as i32))
}

const BUTTONS: [(&str, Option<EditorTool>); 8] = [
    (k!("Crop"), Some(EditorTool::Crop)),
    (k!("Arrow"), Some(EditorTool::Arrow)),
    (k!("Rect"), Some(EditorTool::Rect)),
    (k!("Blur"), Some(EditorTool::Blur)),
    (k!("Redact"), Some(EditorTool::SolidRedact)),
    (k!("Undo"), None),
    (k!("Save Copy"), None),
    (k!("Cancel"), None),
];

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            }
            paint_editor(hwnd);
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
                if (y as f32) < TOOLBAR_H {
                    let idx = (x / 100).clamp(0, 7) as usize;
                    match idx {
                        0..=4 => d.state.tool = BUTTONS[idx].1.unwrap_or(EditorTool::Crop),
                        5 => {
                            d.state.undo();
                        }
                        6 => {
                            save_copy(d);
                            close = true;
                        }
                        7 => close = true,
                        _ => {}
                    }
                } else {
                    let pt = win_to_img(x, y, hwnd, d.state.img_w, d.state.img_h);
                    d.drag_start = Some(pt);
                    d.drag_cur = Some(pt);
                }
            });
            if close {
                let _ = unsafe { DestroyWindow(hwnd) };
            } else {
                let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut dirty = false;
            ACTIVE.with_borrow_mut(|slot| {
                if let Some(d) = slot.as_mut()
                    && d.drag_start.is_some()
                {
                    d.drag_cur = Some(win_to_img(x, y, hwnd, d.state.img_w, d.state.img_h));
                    dirty = true;
                }
            });
            if dirty {
                let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let shift = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
            ACTIVE.with_borrow_mut(|slot| {
                let Some(d) = slot.as_mut() else { return };
                if let (Some((x1, y1)), Some((mut x2, mut y2))) = (d.drag_start.take(), d.drag_cur.take()) {
                    if shift && d.state.tool == EditorTool::Crop {
                        let side = (x2 - x1).abs().min((y2 - y1).abs());
                        x2 = x1 + if x2 >= x1 { side } else { -side };
                        y2 = y1 + if y2 >= y1 { side } else { -side };
                    }
                    match d.state.tool {
                        EditorTool::Crop => d.state.set_crop(x1, y1, x2 - x1, y2 - y1),
                        EditorTool::Arrow => d.state.marks.push(Mark::Arrow { x1, y1, x2, y2 }),
                        EditorTool::Rect => d.state.marks.push(Mark::Rect { x: x1, y: y1, w: x2 - x1, h: y2 - y1 }),
                        EditorTool::Blur => d.state.marks.push(Mark::Blur { x: x1, y: y1, w: x2 - x1, h: y2 - y1 }),
                        EditorTool::SolidRedact => d.state.marks.push(Mark::Solid { x: x1, y: y1, w: x2 - x1, h: y2 - y1 }),
                    }
                }
            });
            let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                ACTIVE.with_borrow(|slot| {
                    if let Some(d) = slot.as_ref() {
                        save_copy(d);
                    }
                });
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            if ctrl && vk == b'Z' as u16 {
                ACTIVE.with_borrow_mut(|slot| {
                    if let Some(d) = slot.as_mut() {
                        d.state.undo();
                    }
                });
                let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            ACTIVE.with_borrow_mut(|slot| *slot = None);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn create_editor_rt(hwnd: HWND, w: u32, h: u32) -> Option<(RenderDevice, ID2D1HwndRenderTarget, u32, u32)> {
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

fn paint_editor(hwnd: HWND) {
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
            d.rt = create_editor_rt(hwnd, w, h);
        }
        let Some((dev, rt, _, _)) = d.rt.as_ref() else { return };
        let (pw, ph, preview_bgra) = d.state.apply_to_bgra(&d.bgra);
        let end_res = unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.09, g: 0.10, b: 0.12, a: 1.0 }));

            if let Ok(bg_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.16, g: 0.18, b: 0.22, a: 1.0 }, None)
                && let Ok(hi_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.28, g: 0.56, b: 0.96, a: 1.0 }, None)
                && let Ok(txt_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.95, g: 0.96, b: 0.98, a: 1.0 }, None)
                && let Ok(fmt) = dev.dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STYLE_NORMAL,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STRETCH_NORMAL,
                    12.0,
                    w!("en-us"),
                )
            {
                let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                for (i, (label, tool)) in BUTTONS.iter().enumerate() {
                    let r = D2D_RECT_F { left: (i as f32) * 100.0 + 4.0, top: 4.0, right: (i as f32 + 1.0) * 100.0 - 4.0, bottom: TOOLBAR_H - 4.0 };
                    let active = tool.is_some_and(|t| t == d.state.tool);
                    rt.FillRectangle(&r, if active { &hi_b } else { &bg_b });
                    let lw: Vec<u16> = crate::i18n::tr(label).encode_utf16().collect();
                    let tr = D2D_RECT_F { top: r.top + 7.0, ..r };
                    rt.DrawText(&lw, &fmt, &tr, &txt_b, Default::default(), Default::default());
                }

                let bprops = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                };
                if let Ok(bmp) = rt.CreateBitmap(D2D_SIZE_U { width: pw, height: ph }, Some(preview_bgra.as_ptr().cast()), pw * 4, &bprops) {
                    let (ox, oy, scale) = canvas_transform(w as f32, h as f32, pw, ph);
                    let dst = D2D_RECT_F { left: ox, top: oy, right: ox + pw as f32 * scale, bottom: oy + ph as f32 * scale };
                    rt.DrawBitmap(&bmp as &ID2D1Bitmap, Some(&dst), 1.0, Default::default(), None);
                }

                if let (Some((x1, y1)), Some((x2, y2))) = (d.drag_start, d.drag_cur) {
                    let (ox, oy, scale) = canvas_transform(w as f32, h as f32, d.state.img_w, d.state.img_h);
                    let p1 = Vector2 { x: ox + x1 as f32 * scale, y: oy + y1 as f32 * scale };
                    let p2 = Vector2 { x: ox + x2 as f32 * scale, y: oy + y2 as f32 * scale };
                    let sel = D2D_RECT_F { left: p1.x.min(p2.x), top: p1.y.min(p2.y), right: p1.x.max(p2.x), bottom: p1.y.max(p2.y) };
                    rt.DrawRectangle(&sel, &hi_b, 2.0, None);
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
    fn crop_clamps_and_slices_pixels_without_mutating_source() {
        let mut src = vec![0u8; 20 * 20 * 4];
        // Mark pixel (5, 5) green
        let idx = (5 * 20 + 5) * 4;
        src[idx + 1] = 255;
        src[idx + 3] = 255;

        let mut st = EditorState::new(20, 20);
        st.set_crop(2, 2, 10, 10);
        let (cw, ch, out) = st.apply_to_bgra(&src);
        assert_eq!((cw, ch), (10, 10));
        // (5, 5) in source is (3, 3) in cropped
        let c_idx = (3 * 10 + 3) * 4;
        assert_eq!(out[c_idx + 1], 255);
    }

    #[test]
    fn solid_redact_blur_and_undo_work_accurately() {
        let src = vec![200u8; 24 * 24 * 4];
        let mut st = EditorState::new(24, 24);
        st.marks.push(Mark::Solid { x: 2, y: 2, w: 6, h: 6 });
        st.marks.push(Mark::Blur { x: 10, y: 10, w: 6, h: 6 });
        assert_eq!(st.marks.len(), 2);

        let (_, _, out) = st.apply_to_bgra(&src);
        // Inside Solid -> black (0,0,0,255)
        let s_idx = (4 * 24 + 4) * 4;
        assert_eq!(&out[s_idx..s_idx + 4], &[0, 0, 0, 255]);
        // Outside -> untouched (200)
        assert_eq!(out[0], 200);

        assert!(st.undo());
        assert_eq!(st.marks.len(), 1);
    }
}
