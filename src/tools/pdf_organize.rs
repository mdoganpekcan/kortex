//! Lightweight native Win32/Direct2D PDF Page Organizer (`KortexPdfOrganize`).

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use lopdf::Document;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    ID2D1HwndRenderTarget,
};
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW, SW_SHOWNORMAL, ShowWindow,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_PAINT, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use super::News;
use super::convert::free_name;
use super::pdf;
use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::render::device::RenderDevice;

const CLASS: PCWSTR = w!("KortexPdfOrganize");
const WIN_W: i32 = 640;
const WIN_H: i32 = 480;
const TOOLBAR_H: f32 = 44.0;
const ROW_H: f32 = 34.0;

#[derive(Clone)]
struct PageEntry {
    orig_page: u32,
    rot: i64,
}

struct OrgState {
    source: PathBuf,
    pages: Vec<PageEntry>,
    selected: usize,
    tx: EventSender,
    rt: Option<(RenderDevice, ID2D1HwndRenderTarget, u32, u32)>,
}

thread_local! {
    static ACTIVE: RefCell<Option<OrgState>> = const { RefCell::new(None) };
}

pub fn open(path: &Path, tx: EventSender) {
    let count = Document::load(path).map(|d| d.get_pages().len()).unwrap_or(0);
    if count == 0 {
        tx.send(AppEvent::Tool(News::ActionDone(Err("Could not read PDF pages".into()))));
        return;
    }
    let pages = (1..=count as u32).map(|p| PageEntry { orig_page: p, rot: 0 }).collect();

    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: inst.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);

        ACTIVE.with_borrow_mut(|slot| {
            *slot = Some(OrgState {
                source: path.to_path_buf(),
                pages,
                selected: 0,
                tx,
                rt: None,
            });
        });

        let title: Vec<u16> = format!(
            "Kortex — Organize PDF ({})",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("PDF")
        )
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
        if let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            CLASS,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            240,
            180,
            WIN_W,
            WIN_H,
            None,
            None,
            Some(inst.into()),
            None,
        ) {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        } else {
            log::debug("pdf organizer CreateWindowExW failed");
        }
    }
}

const BTNS: [&str; 7] = [k!("Up"), k!("Down"), k!("Rotate 90°"), k!("Duplicate"), k!("Delete"), k!("Save Copy"), k!("Cancel")];

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
            }
            paint_org(hwnd);
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut close = false;
            ACTIVE.with_borrow_mut(|slot| {
                let Some(st) = slot.as_mut() else { return };
                if (y as f32) < TOOLBAR_H {
                    let idx = (x / 90).clamp(0, 6) as usize;
                    match idx {
                        0 if st.selected > 0 => {
                            st.pages.swap(st.selected, st.selected - 1);
                            st.selected -= 1;
                        }
                        1 if st.selected + 1 < st.pages.len() => {
                            st.pages.swap(st.selected, st.selected + 1);
                            st.selected += 1;
                        }
                        2 => {
                            if let Some(p) = st.pages.get_mut(st.selected) {
                                p.rot = (p.rot + 90).rem_euclid(360);
                            }
                        }
                        3 => {
                            if let Some(p) = st.pages.get(st.selected).cloned() {
                                st.pages.insert(st.selected + 1, p);
                                st.selected += 1;
                            }
                        }
                        4 if st.pages.len() > 1 => {
                            st.pages.remove(st.selected);
                            if st.selected >= st.pages.len() {
                                st.selected = st.pages.len() - 1;
                            }
                        }
                        5 => {
                            save_org(st);
                            close = true;
                        }
                        6 => close = true,
                        _ => {}
                    }
                } else {
                    let row = ((y as f32 - TOOLBAR_H - 10.0) / ROW_H) as usize;
                    if row < st.pages.len() {
                        st.selected = row;
                    }
                }
            });
            if close {
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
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
                    if let Some(st) = slot.as_ref() {
                        save_org(st);
                    }
                });
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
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

fn save_org(st: &OrgState) {
    let dir = st.source.parent().unwrap_or_else(|| Path::new("."));
    let stem = st.source.file_stem().and_then(|s| s.to_str()).unwrap_or("pdf");
    let out = free_name(dir, &format!("{stem}_organized"), "pdf", Path::exists);
    let plan: Vec<(u32, i64)> = st.pages.iter().map(|p| (p.orig_page, p.rot)).collect();
    let res = pdf::organize_pages(&st.source, &plan, &out)
        .map(|()| format!("Saved {}", out.file_name().and_then(|n| n.to_str()).unwrap_or("PDF")));
    st.tx.send(AppEvent::Tool(News::ActionDone(res)));
}

fn create_org_rt(hwnd: HWND, w: u32, h: u32) -> Option<(RenderDevice, ID2D1HwndRenderTarget, u32, u32)> {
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

fn paint_org(hwnd: HWND) {
    let mut rc = RECT::default();
    unsafe {
        if GetClientRect(hwnd, &mut rc).is_err() {
            return;
        }
    }
    let w = (rc.right - rc.left).max(1) as u32;
    let h = (rc.bottom - rc.top).max(1) as u32;

    ACTIVE.with_borrow_mut(|slot| {
        let Some(st) = slot.as_mut() else { return };
        if st.rt.as_ref().is_none_or(|(_, _, rw, rh)| *rw != w || *rh != h) {
            st.rt = create_org_rt(hwnd, w, h);
        }
        let Some((dev, rt, _, _)) = st.rt.as_ref() else { return };
        let end_res = unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.08, g: 0.09, b: 0.11, a: 1.0 }));
            if let Ok(bar_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.14, g: 0.16, b: 0.20, a: 1.0 }, None)
                && let Ok(sel_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.92, g: 0.70, b: 0.03, a: 0.90 }, None)
                && let Ok(row_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.15, g: 0.17, b: 0.21, a: 1.0 }, None)
                && let Ok(txt_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.95, g: 0.96, b: 0.98, a: 1.0 }, None)
                && let Ok(dark_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.08, g: 0.08, b: 0.09, a: 1.0 }, None)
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
                rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: w as f32, bottom: TOOLBAR_H }, &bar_b);
                let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                for (i, label) in BTNS.iter().enumerate() {
                    let bx = (i as f32) * 90.0 + 4.0;
                    let br = D2D_RECT_F { left: bx, top: 6.0, right: bx + 84.0, bottom: TOOLBAR_H - 6.0 };
                    rt.FillRectangle(&br, if i == 5 { &sel_b } else { &row_b });
                    let lw: Vec<u16> = crate::i18n::tr(label).encode_utf16().collect();
                    rt.DrawText(&lw, &fmt, &D2D_RECT_F { top: 12.0, ..br }, if i == 5 { &dark_b } else { &txt_b }, Default::default(), Default::default());
                }
                for (i, p) in st.pages.iter().enumerate() {
                    let ry = TOOLBAR_H + 10.0 + (i as f32) * ROW_H;
                    if ry > h as f32 {
                        break;
                    }
                    let rr = D2D_RECT_F { left: 16.0, top: ry, right: w as f32 - 16.0, bottom: ry + ROW_H - 4.0 };
                    let is_sel = i == st.selected;
                    rt.FillRectangle(&rr, if is_sel { &sel_b } else { &row_b });
                    let text = format!("Slot {}  —  Original Page {}  (Rotate +{}°)", i + 1, p.orig_page, p.rot);
                    let tw: Vec<u16> = text.encode_utf16().collect();
                    rt.DrawText(&tw, &fmt, &D2D_RECT_F { top: ry + 6.0, ..rr }, if is_sel { &dark_b } else { &txt_b }, Default::default(), Default::default());
                }
            }
            rt.EndDraw(None, None)
        };
        if end_res.is_err() {
            st.rt = None;
        }
    });
}
