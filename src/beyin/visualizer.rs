//! Native non-browser Direct2D Second Brain Visualizer window (`KortexBeyin`).

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, ID2D1HwndRenderTarget,
};
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW, SW_SHOWNORMAL, ShowWindow,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_PAINT, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use super::News;
use super::cli::{self, DoctorSummary, ReceiptItem, VaultSnapshot};
use crate::events::{AppEvent, EventSender};
use crate::net;
use crate::render::device::RenderDevice;

const CLASS: PCWSTR = w!("KortexBeyin");
const WIN_W: i32 = 960;
const WIN_H: i32 = 640;
const SIDE_W: f32 = 210.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Overview,
    Notes,
    Receipts,
    Tasks,
}

struct VizState {
    vault: String,
    tx: EventSender,
    tab: NavTab,
    selected_note: usize,
    scroll: f32,
    doctor: Option<DoctorSummary>,
    receipts: Vec<ReceiptItem>,
    snapshot: VaultSnapshot,
    rt: Option<(RenderDevice, ID2D1HwndRenderTarget, u32, u32)>,
}

thread_local! {
    static VIZ: RefCell<Option<VizState>> = const { RefCell::new(None) };
}

pub fn open(vault: String, tx: EventSender, doctor: Option<DoctorSummary>, receipts: Vec<ReceiptItem>) {
    let snapshot = cli::read_vault_snapshot(&vault);
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW { lpfnWndProc: Some(wnd_proc), hInstance: inst.into(), lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            CLASS,
            w!("Kortex — Avenox İkinci Beyin"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            140,
            90,
            WIN_W,
            WIN_H,
            None,
            None,
            Some(inst.into()),
            None,
        ) else {
            return;
        };
        VIZ.with_borrow_mut(|slot| {
            *slot = Some(VizState {
                vault,
                tx,
                tab: NavTab::Overview,
                selected_note: 0,
                scroll: 0.0,
                doctor,
                receipts,
                snapshot,
                rt: None,
            });
        });
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

const NAV_ITEMS: [(&str, NavTab); 4] = [
    (k!("Overview"), NavTab::Overview),
    (k!("Notes"), NavTab::Notes),
    (k!("Receipts"), NavTab::Receipts),
    (k!("Tasks"), NavTab::Tasks),
];

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            }
            paint_viz(hwnd);
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32;
            VIZ.with_borrow_mut(|slot| {
                if let Some(st) = slot.as_mut() {
                    st.scroll = (st.scroll - delta / 120.0 * 48.0).max(0.0);
                }
            });
            let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            VIZ.with_borrow_mut(|slot| {
                let Some(st) = slot.as_mut() else { return };
                if x < SIDE_W {
                    if y >= 60.0 && y < 60.0 + 4.0 * 42.0 {
                        let idx = ((y - 60.0) / 42.0) as usize;
                        if let Some((_, tab)) = NAV_ITEMS.get(idx) {
                            st.tab = *tab;
                            st.scroll = 0.0;
                            st.selected_note = 0;
                        }
                    } else if y >= 260.0 && y < 296.0 {
                        let v = st.vault.clone();
                        let tx = st.tx.clone();
                        net::spawn("beyin-viz-sync", move || {
                            let res = cli::sync(&v);
                            tx.send(AppEvent::Beyin(News::Action(res)));
                        });
                    } else if y >= 306.0 && y < 342.0 {
                        cli::open_web_ui(&st.vault);
                    }
                } else if st.tab == NavTab::Notes && x < SIDE_W + 220.0 && y > 50.0 {
                    let idx = ((y - 50.0 + st.scroll) / 30.0) as usize;
                    if idx < st.snapshot.notes.len() {
                        st.selected_note = idx;
                    }
                }
            });
            let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            VIZ.with_borrow_mut(|slot| *slot = None);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn create_viz_rt(hwnd: HWND, w: u32, h: u32) -> Option<(RenderDevice, ID2D1HwndRenderTarget, u32, u32)> {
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

fn paint_viz(hwnd: HWND) {
    let mut rc = windows::Win32::Foundation::RECT::default();
    unsafe {
        if GetClientRect(hwnd, &mut rc).is_err() {
            return;
        }
    }
    let w = (rc.right - rc.left).max(1) as u32;
    let h = (rc.bottom - rc.top).max(1) as u32;

    VIZ.with_borrow_mut(|slot| {
        let Some(st) = slot.as_mut() else { return };
        if st.rt.as_ref().is_none_or(|(_, _, rw, rh)| *rw != w || *rh != h) {
            st.rt = create_viz_rt(hwnd, w, h);
        }
        let Some((dev, rt, _, _)) = st.rt.as_ref() else { return };
        let end_res = unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.08, g: 0.09, b: 0.11, a: 1.0 }));
            if let Ok(side_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.11, g: 0.12, b: 0.15, a: 1.0 }, None)
                && let Ok(btn_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.18, g: 0.20, b: 0.25, a: 1.0 }, None)
                && let Ok(hi_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.35, g: 0.55, b: 0.96, a: 1.0 }, None)
                && let Ok(txt_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.94, g: 0.95, b: 0.98, a: 1.0 }, None)
                && let Ok(sub_b) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.65, g: 0.68, b: 0.75, a: 1.0 }, None)
                && let Ok(fmt) = dev.dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STYLE_NORMAL,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STRETCH_NORMAL,
                    13.0,
                    w!("en-us"),
                )
                && let Ok(body_fmt) = dev.dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_NORMAL,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STYLE_NORMAL,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STRETCH_NORMAL,
                    12.5,
                    w!("en-us"),
                )
            {
                rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: SIDE_W, bottom: h as f32 }, &side_b);
                let title_w: Vec<u16> = "Avenox Beyin V3".encode_utf16().collect();
                rt.DrawText(&title_w, &fmt, &D2D_RECT_F { left: 16.0, top: 18.0, right: SIDE_W - 12.0, bottom: 48.0 }, &txt_b, Default::default(), Default::default());

                let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                for (i, (label, tab)) in NAV_ITEMS.iter().enumerate() {
                    let y = 60.0 + i as f32 * 42.0;
                    let r = D2D_RECT_F { left: 14.0, top: y, right: SIDE_W - 14.0, bottom: y + 34.0 };
                    rt.FillRectangle(&r, if st.tab == *tab { &hi_b } else { &btn_b });
                    let lw: Vec<u16> = crate::i18n::tr(label).encode_utf16().collect();
                    rt.DrawText(&lw, &fmt, &D2D_RECT_F { top: y + 8.0, ..r }, &txt_b, Default::default(), Default::default());
                }

                for (y, label) in [(260.0, "Şimdi Eşitle (Sync)"), (306.0, "Web Arayüzünü Aç")] {
                    let r = D2D_RECT_F { left: 14.0, top: y, right: SIDE_W - 14.0, bottom: y + 34.0 };
                    rt.FillRectangle(&r, &btn_b);
                    let lw: Vec<u16> = crate::i18n::tr(label).encode_utf16().collect();
                    rt.DrawText(&lw, &fmt, &D2D_RECT_F { top: y + 8.0, ..r }, &txt_b, Default::default(), Default::default());
                }

                let content_x = SIDE_W + 24.0;
                let content_r = D2D_RECT_F { left: content_x, top: 24.0 - st.scroll, right: w as f32 - 24.0, bottom: h as f32 + 2000.0 };
                let body = match st.tab {
                    NavTab::Overview => {
                        let doc_line = st.doctor.as_ref().map_or_else(
                            || "Doktor verisi yükleniyor...".to_string(),
                            |d| format!("Durum: {}  |  İndeksli Not: {}  |  Takip: {}  |  DB: {} KB  |  Antigravity: {}",
                                d.status, d.indexed, d.tracked_notes, d.db_bytes / 1024, d.antigravity_status),
                        );
                        format!("{doc_line}\n\n--- Core.md ---\n{}\n\n--- Last-Session.md ---\n{}\n\n--- Threads.md ---\n{}",
                            st.snapshot.core, st.snapshot.last_session, st.snapshot.threads)
                    }
                    NavTab::Notes => {
                        if st.snapshot.notes.is_empty() {
                            "notes/ klasöründe henüz not yok.".to_string()
                        } else {
                            for (i, n) in st.snapshot.notes.iter().enumerate() {
                                let ny = 50.0 + i as f32 * 30.0 - st.scroll;
                                let nr = D2D_RECT_F { left: content_x, top: ny, right: content_x + 190.0, bottom: ny + 26.0 };
                                rt.FillRectangle(&nr, if i == st.selected_note { &hi_b } else { &btn_b });
                                let nw: Vec<u16> = n.name.encode_utf16().collect();
                                rt.DrawText(&nw, &body_fmt, &D2D_RECT_F { left: nr.left + 8.0, top: ny + 4.0, ..nr }, &txt_b, Default::default(), Default::default());
                            }
                            let note_r = D2D_RECT_F { left: content_x + 210.0, top: 50.0 - st.scroll, right: w as f32 - 24.0, bottom: h as f32 + 2000.0 };
                            let text = st.snapshot.notes.get(st.selected_note).map(|n| n.content.as_str()).unwrap_or("");
                            let tw: Vec<u16> = text.encode_utf16().collect();
                            rt.DrawText(&tw, &body_fmt, &note_r, &txt_b, Default::default(), Default::default());
                            String::new()
                        }
                    }
                    NavTab::Receipts => {
                        if st.receipts.is_empty() {
                            "Henüz oturum makbuzu yok.".to_string()
                        } else {
                            st.receipts
                                .iter()
                                .map(|r| format!("[{}] {}\nKaynak: {}\n", r.created_at, r.summary, r.source))
                                .collect::<Vec<_>>()
                                .join("\n")
                        }
                    }
                    NavTab::Tasks => {
                        if st.snapshot.tasks.is_empty() {
                            "tasks/ klasöründe açık görev yok. Ada üzerinden yeni görev ekleyebilirsiniz.".to_string()
                        } else {
                            st.snapshot.tasks
                                .iter()
                                .map(|t| format!("• {}\n{}", t.name, t.content.trim()))
                                .collect::<Vec<_>>()
                                .join("\n\n")
                        }
                    }
                };

                if !body.is_empty() {
                    let bw: Vec<u16> = body.encode_utf16().collect();
                    rt.DrawText(&bw, &body_fmt, &content_r, &sub_b, Default::default(), Default::default());
                }
            }
            rt.EndDraw(None, None)
        };
        if end_res.is_err() {
            st.rt = None;
        }
    });
}
