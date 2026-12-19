//! Topmost transparent radial wheel window (`KortexWheel`) with OLE `IDropTarget`.

use std::cell::RefCell;
use std::f32::consts::PI;

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, POINTL, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ELLIPSE, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    ID2D1HwndRenderTarget,
};
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, RegisterDragDrop};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_TOPMOST, LWA_ALPHA, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_PAINT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, Ref, Result, implement, w};

use super::{INNER_R, OUTER_R, Slice, WheelMode, actions, slice_at, slices_for};
use crate::events::EventSender;
use crate::log;
use crate::render::device::RenderDevice;
use crate::taskbar::drop::dropped_files;

const CLASS: PCWSTR = w!("KortexWheel");
const SIZE: i32 = (OUTER_R as i32) * 2 + 24;

struct WheelState {
    hwnd: HWND,
    mode: WheelMode,
    files: Vec<String>,
    slices: Vec<Slice>,
    hovered: Option<usize>,
    center: POINT,
    tx: EventSender,
    visible: bool,
    rt: Option<(RenderDevice, ID2D1HwndRenderTarget)>,
}

thread_local! {
    static STATE: RefCell<Option<WheelState>> = const { RefCell::new(None) };
}

pub struct WheelWindow {
    hwnd: HWND,
}

impl WheelWindow {
    pub fn create(tx: EventSender) -> Result<Self> {
        unsafe {
            let inst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: inst.into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(ex, CLASS, w!("Kortex wheel"), WS_POPUP, 0, 0, SIZE, SIZE, None, None, Some(inst.into()), None)?;
            let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 235, LWA_ALPHA);

            let target: IDropTarget = DropHandler.into();
            if let Err(e) = RegisterDragDrop(hwnd, &target) {
                log::debug(&format!("wheel RegisterDragDrop failed: {e}"));
            }

            STATE.with_borrow_mut(|s| {
                *s = Some(WheelState {
                    hwnd,
                    mode: WheelMode::Convert,
                    files: Vec::new(),
                    slices: slices_for(WheelMode::Convert, &[]),
                    hovered: None,
                    center: POINT::default(),
                    tx,
                    visible: false,
                    rt: None,
                });
            });
            Ok(Self { hwnd })
        }
    }

    pub fn show(&self, mode: WheelMode, cursor: POINT) {
        STATE.with_borrow_mut(|s| {
            let Some(st) = s.as_mut() else { return };
            st.mode = mode;
            st.center = cursor;
            st.hovered = None;
            st.slices = slices_for(mode, &st.files);
            st.visible = true;
            unsafe {
                let x = cursor.x - SIZE / 2;
                let y = cursor.y - SIZE / 2;
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, SIZE, SIZE, SWP_NOACTIVATE);
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(self.hwnd), None, false);
            }
        });
    }

    pub fn hide(&self) {
        STATE.with_borrow_mut(|s| {
            let Some(st) = s.as_mut() else { return };
            if !st.visible {
                return;
            }
            st.visible = false;
            st.hovered = None;
            st.files.clear();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        });
    }

    pub fn is_visible(&self) -> bool {
        STATE.with_borrow(|s| s.as_ref().is_some_and(|st| st.visible))
    }
}

#[implement(IDropTarget)]
struct DropHandler;

impl IDropTarget_Impl for DropHandler_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let files = data.as_ref().map(dropped_files).unwrap_or_default();
        STATE.with_borrow_mut(|s| {
            if let Some(st) = s.as_mut() {
                st.files = files;
                st.slices = slices_for(st.mode, &st.files);
                let dx = (pt.x - st.center.x) as f32;
                let dy = (pt.y - st.center.y) as f32;
                st.hovered = slice_at(dx, dy, st.slices.len(), INNER_R, OUTER_R);
                unsafe {
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(st.hwnd), None, false);
                }
            }
        });
        if let Some(e) = unsafe { effect.as_mut() } {
            *e = DROPEFFECT_COPY;
        }
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        STATE.with_borrow_mut(|s| {
            if let Some(st) = s.as_mut() {
                let dx = (pt.x - st.center.x) as f32;
                let dy = (pt.y - st.center.y) as f32;
                let next = slice_at(dx, dy, st.slices.len(), INNER_R, OUTER_R);
                if next != st.hovered {
                    st.hovered = next;
                    unsafe {
                        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(st.hwnd), None, false);
                    }
                }
            }
        });
        if let Some(e) = unsafe { effect.as_mut() } {
            *e = DROPEFFECT_COPY;
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        STATE.with_borrow_mut(|s| {
            if let Some(st) = s.as_mut() {
                st.hovered = None;
                unsafe {
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(st.hwnd), None, false);
                }
            }
        });
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let files = data.as_ref().map(dropped_files).unwrap_or_default();
        let chosen = STATE.with_borrow_mut(|s| {
            let st = s.as_mut()?;
            let use_files = if files.is_empty() { st.files.clone() } else { files };
            let slices = slices_for(st.mode, &use_files);
            let dx = (pt.x - st.center.x) as f32;
            let dy = (pt.y - st.center.y) as f32;
            let idx = slice_at(dx, dy, slices.len(), INNER_R, OUTER_R);
            let act = idx.and_then(|i| slices.get(i).map(|sl| sl.action.clone()));
            let tx = st.tx.clone();
            let hwnd = st.hwnd;
            st.visible = false;
            st.hovered = None;
            st.files.clear();
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            act.map(|a| (a, use_files, tx, hwnd))
        });

        if let Some(e) = unsafe { effect.as_mut() } {
            *e = if chosen.is_some() { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
        }
        if let Some((act, use_files, tx, hwnd)) = chosen {
            actions::execute(&act, &use_files, &tx, hwnd);
        }
        Ok(())
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
            }
            let visible = STATE.with_borrow(|s| s.as_ref().is_some_and(|st| st.visible));
            if visible {
                paint_wheel(hwnd);
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn create_wheel_rt(hwnd: HWND, w: u32, h: u32) -> Option<(RenderDevice, ID2D1HwndRenderTarget)> {
    let dev = RenderDevice::new().ok()?;
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
        hwnd,
        pixelSize: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width: w, height: h },
        presentOptions: D2D1_PRESENT_OPTIONS_NONE,
    };
    let rt: ID2D1HwndRenderTarget = unsafe { dev.d2d_factory.CreateHwndRenderTarget(&props, &hwnd_props) }.ok()?;
    Some((dev, rt))
}

fn paint_wheel(hwnd: HWND) {
    let mut rc = RECT::default();
    unsafe {
        if windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc).is_err() {
            return;
        }
    }
    let w = (rc.right - rc.left).max(1) as u32;
    let h = (rc.bottom - rc.top).max(1) as u32;

    STATE.with_borrow_mut(|s| {
        let Some(st) = s.as_mut() else { return };
        if st.rt.is_none() {
            st.rt = create_wheel_rt(hwnd, w, h);
        }
        let Some((dev, rt)) = st.rt.as_ref() else { return };
        let end_res = unsafe {
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.08, g: 0.09, b: 0.11, a: 0.94 }));

            let cx = w as f32 / 2.0;
            let cy = h as f32 / 2.0;

            if let Ok(bg_brush) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.16, g: 0.18, b: 0.22, a: 0.95 }, None)
                && let Ok(hi_brush) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.28, g: 0.56, b: 0.96, a: 0.95 }, None)
                && let Ok(txt_brush) = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.95, g: 0.96, b: 0.98, a: 1.0 }, None)
                && let Ok(fmt) = dev.dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STYLE_NORMAL,
                    windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STRETCH_NORMAL,
                    11.5,
                    w!("en-us"),
                )
            {
                let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                rt.FillEllipse(
                    &D2D1_ELLIPSE { point: Vector2 { x: cx, y: cy }, radiusX: INNER_R, radiusY: INNER_R },
                    &bg_brush,
                );
                let title_w: Vec<u16> = st.mode.title().encode_utf16().collect();
                let title_r = D2D_RECT_F { left: cx - INNER_R, top: cy - 8.0, right: cx + INNER_R, bottom: cy + 8.0 };
                rt.DrawText(&title_w, &fmt, &title_r, &txt_brush, Default::default(), Default::default());

                let n = st.slices.len().max(1);
                let r_mid = (INNER_R + OUTER_R) * 0.5;
                for (i, sl) in st.slices.iter().enumerate() {
                    let angle = (i as f32 + 0.5) * (2.0 * PI / n as f32);
                    let sx = cx + angle.sin() * r_mid;
                    let sy = cy - angle.cos() * r_mid;
                    let brush = if st.hovered == Some(i) { &hi_brush } else { &bg_brush };
                    rt.FillEllipse(
                        &D2D1_ELLIPSE { point: Vector2 { x: sx, y: sy }, radiusX: 34.0, radiusY: 20.0 },
                        brush,
                    );
                    let label_w: Vec<u16> = sl.label.encode_utf16().collect();
                    let lr = D2D_RECT_F { left: sx - 32.0, top: sy - 8.0, right: sx + 32.0, bottom: sy + 8.0 };
                    rt.DrawText(&label_w, &fmt, &lr, &txt_brush, Default::default(), Default::default());
                }
            }
            rt.EndDraw(None, None)
        };
        if end_res.is_err() {
            st.rt = None;
        }
    });
}
