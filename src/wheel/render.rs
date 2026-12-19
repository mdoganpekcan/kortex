//! Topmost per-pixel transparent Nashi-style annular-wedge wheel (`KortexWheel`).
//! Uses `UpdateLayeredWindow` with `ID2D1DCRenderTarget` so the area outside the
//! circular ring is 100% transparent, and renders only on show/hover changes.

use std::cell::RefCell;
use std::f32::consts::PI;

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, POINTL, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_ELLIPSE, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    ID2D1DCRenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC, SelectObject,
};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, RegisterDragDrop};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_TOPMOST, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_ERASEBKGND, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, Ref, Result, implement, w};

use super::{INNER_R, OUTER_R, Slice, WIN_DIP, WheelMode, actions, slice_at, slices_for, start_angle};
use crate::events::EventSender;
use crate::log;
use crate::monitors;
use crate::render::device::RenderDevice;
use crate::taskbar::drop::dropped_files;

const CLASS: PCWSTR = w!("KortexWheel");
const HALF_DIP: f32 = WIN_DIP / 2.0;

struct LayeredSurface {
    px_size: i32,
    hdc: HDC,
    hbmp: HBITMAP,
    old_obj: windows::Win32::Graphics::Gdi::HGDIOBJ,
    dev: RenderDevice,
    rt: ID2D1DCRenderTarget,
}

impl LayeredSurface {
    fn new(px_size: i32, scale: f32) -> Option<Self> {
        let dev = RenderDevice::new().ok()?;
        unsafe {
            let hdc = CreateCompatibleDC(None);
            if hdc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: px_size,
                    biHeight: -px_size,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old_obj = SelectObject(hdc, hbmp.into());

            let dpi = 96.0 * scale;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt: ID2D1DCRenderTarget = dev.d2d_factory.CreateDCRenderTarget(&props).ok()?;
            Some(Self { px_size, hdc, hbmp, old_obj, dev, rt })
        }
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_obj);
            let _ = DeleteObject(self.hbmp.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

struct WheelState {
    hwnd: HWND,
    mode: WheelMode,
    files: Vec<String>,
    slices: Vec<Slice>,
    hovered: Option<usize>,
    center: POINT,
    scale: f32,
    px_size: i32,
    accent: crate::config::Rgba,
    tx: EventSender,
    visible: bool,
    surface: Option<LayeredSurface>,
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
            let init_px = WIN_DIP as i32;
            let hwnd = CreateWindowExW(ex, CLASS, w!("Kortex wheel"), WS_POPUP, 0, 0, init_px, init_px, None, None, Some(inst.into()), None)?;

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
                    scale: 1.0,
                    px_size: init_px,
                    accent: crate::config::Rgba(0xEA, 0xB3, 0x08, 0xFF),
                    tx,
                    visible: false,
                    surface: None,
                });
            });
            Ok(Self { hwnd })
        }
    }

    pub fn show(&self, mode: WheelMode, cursor: POINT, accent: crate::config::Rgba, scale_mult: f32) {
        let scale = (monitors::cursor_monitor().map_or(1.0, |m| m.scale) * scale_mult).clamp(0.8, 3.6);
        let px_size = (WIN_DIP * scale).round() as i32;
        STATE.with_borrow_mut(|s| {
            let Some(st) = s.as_mut() else { return };
            st.mode = mode;
            st.center = cursor;
            st.scale = scale;
            st.px_size = px_size;
            st.accent = accent;
            st.hovered = None;
            st.slices = slices_for(mode, &st.files);
            st.visible = true;
            unsafe {
                let x = cursor.x - px_size / 2;
                let y = cursor.y - px_size / 2;
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, px_size, px_size, SWP_NOACTIVATE);
                render_layered(st);
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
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
                let dx = (pt.x - st.center.x) as f32 / st.scale;
                let dy = (pt.y - st.center.y) as f32 / st.scale;
                st.hovered = slice_at(dx, dy, st.slices.len(), INNER_R, OUTER_R);
                render_layered(st);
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
                let dx = (pt.x - st.center.x) as f32 / st.scale;
                let dy = (pt.y - st.center.y) as f32 / st.scale;
                let next = slice_at(dx, dy, st.slices.len(), INNER_R, OUTER_R);
                if next != st.hovered {
                    st.hovered = next;
                    render_layered(st);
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
                render_layered(st);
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
            let dx = (pt.x - st.center.x) as f32 / st.scale;
            let dy = (pt.y - st.center.y) as f32 / st.scale;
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
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn pt_on_circle(cx: f32, cy: f32, r: f32, angle: f32) -> Vector2 {
    Vector2 { x: cx + r * angle.cos(), y: cy + r * angle.sin() }
}

fn build_wedge_geometry(
    factory: &windows::Win32::Graphics::Direct2D::ID2D1Factory,
    cx: f32,
    cy: f32,
    r_in: f32,
    r_out: f32,
    a0: f32,
    a1: f32,
) -> Option<windows::Win32::Graphics::Direct2D::ID2D1PathGeometry> {
    unsafe {
        let geom = factory.CreatePathGeometry().ok()?;
        let sink = geom.Open().ok()?;
        let large = if (a1 - a0).abs() > PI { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL };
        sink.BeginFigure(pt_on_circle(cx, cy, r_in, a0), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(pt_on_circle(cx, cy, r_out, a0));
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: pt_on_circle(cx, cy, r_out, a1),
            size: D2D_SIZE_F { width: r_out, height: r_out },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: large,
        });
        sink.AddLine(pt_on_circle(cx, cy, r_in, a1));
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: pt_on_circle(cx, cy, r_in, a0),
            size: D2D_SIZE_F { width: r_in, height: r_in },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
            arcSize: large,
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close().ok()?;
        Some(geom)
    }
}

fn render_layered(st: &mut WheelState) {
    if st.surface.as_ref().is_none_or(|s| s.px_size != st.px_size) {
        st.surface = LayeredSurface::new(st.px_size, st.scale);
    }
    let Some(surf) = st.surface.as_ref() else { return };
    let rc_dc = RECT { left: 0, top: 0, right: st.px_size, bottom: st.px_size };

    let end_res = unsafe {
        if surf.rt.BindDC(surf.hdc, &rc_dc).is_err() {
            return;
        }
        surf.rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        surf.rt.BeginDraw();
        surf.rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));

        let rt = &surf.rt;
        let bg_circle = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.09, g: 0.095, b: 0.11, a: 0.92 }, None);
        let ring_brush = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.12 }, None);
        let wedge_bg = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.15, g: 0.16, b: 0.19, a: 0.96 }, None);
        let ac = st.accent;
        let wedge_hi = rt.CreateSolidColorBrush(
            &D2D1_COLOR_F { r: f32::from(ac.0) / 255.0, g: f32::from(ac.1) / 255.0, b: f32::from(ac.2) / 255.0, a: 0.96 },
            None,
        );
        let txt_light = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.96, g: 0.96, b: 0.97, a: 1.0 }, None);
        let lum = 0.2126 * f32::from(ac.0) + 0.7152 * f32::from(ac.1) + 0.0722 * f32::from(ac.2);
        let txt_hi_fg = if lum > 140.0 {
            D2D1_COLOR_F { r: 0.08, g: 0.08, b: 0.09, a: 1.0 }
        } else {
            D2D1_COLOR_F { r: 0.98, g: 0.98, b: 0.99, a: 1.0 }
        };
        let txt_dark = rt.CreateSolidColorBrush(&txt_hi_fg, None);
        let txt_gold = rt.CreateSolidColorBrush(
            &D2D1_COLOR_F { r: f32::from(ac.0) / 255.0, g: f32::from(ac.1) / 255.0, b: f32::from(ac.2) / 255.0, a: 1.0 },
            None,
        );

        let icon_fmt = surf.dev.dwrite.CreateTextFormat(
            w!("Segoe Fluent Icons"),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            20.0,
            w!("en-us"),
        );
        let label_fmt = surf.dev.dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            10.0,
            w!("en-us"),
        );
        let hub_fmt = surf.dev.dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            11.5,
            w!("en-us"),
        );

        if let (
            Ok(bg_circle),
            Ok(ring_brush),
            Ok(wedge_bg),
            Ok(wedge_hi),
            Ok(txt_light),
            Ok(txt_dark),
            Ok(txt_gold),
            Ok(icon_fmt),
            Ok(label_fmt),
            Ok(hub_fmt),
        ) = (bg_circle, ring_brush, wedge_bg, wedge_hi, txt_light, txt_dark, txt_gold, icon_fmt, label_fmt, hub_fmt)
        {
            let _ = icon_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = icon_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = label_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = label_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = hub_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = hub_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let outer_shell = D2D1_ELLIPSE { point: Vector2 { x: HALF_DIP, y: HALF_DIP }, radiusX: OUTER_R + 6.0, radiusY: OUTER_R + 6.0 };
            rt.FillEllipse(&outer_shell, &bg_circle);
            rt.DrawEllipse(&outer_shell, &ring_brush, 1.2, None);

            let n = st.slices.len().max(1);
            let step = (2.0 * PI) / n as f32;
            let gap = if n > 1 { 0.015 } else { 0.0 };
            let r_in = INNER_R + 4.0;
            let r_out = OUTER_R - 2.0;
            let r_mid = (r_in + r_out) * 0.52;

            for (i, sl) in st.slices.iter().enumerate() {
                let center_a = start_angle(n) + step * i as f32;
                let a0 = center_a - step * 0.5 + gap;
                let a1 = center_a + step * 0.5 - gap;
                let hot = st.hovered == Some(i);
                let fill = if hot { &wedge_hi } else { &wedge_bg };
                let fg = if hot { &txt_dark } else { &txt_light };

                if let Some(geom) = build_wedge_geometry(&surf.dev.d2d_factory, HALF_DIP, HALF_DIP, r_in, r_out, a0, a1) {
                    rt.FillGeometry(&geom, fill, None);
                    rt.DrawGeometry(&geom, &ring_brush, 1.0, None);
                }

                let sx = HALF_DIP + r_mid * center_a.cos();
                let sy = HALF_DIP + r_mid * center_a.sin();
                let glyph_w: Vec<u16> = [sl.glyph].iter().collect::<String>().encode_utf16().collect();
                let glyph_r = D2D_RECT_F { left: sx - 24.0, top: sy - 22.0, right: sx + 24.0, bottom: sy + 2.0 };
                rt.DrawText(&glyph_w, &icon_fmt, &glyph_r, fg, Default::default(), Default::default());

                let label_w: Vec<u16> = sl.label.encode_utf16().collect();
                let lr = D2D_RECT_F { left: sx - 40.0, top: sy + 2.0, right: sx + 40.0, bottom: sy + 26.0 };
                rt.DrawText(&label_w, &label_fmt, &lr, fg, Default::default(), Default::default());
            }

            let hub = D2D1_ELLIPSE { point: Vector2 { x: HALF_DIP, y: HALF_DIP }, radiusX: INNER_R - 4.0, radiusY: INNER_R - 4.0 };
            rt.FillEllipse(&hub, &bg_circle);
            rt.DrawEllipse(&hub, &ring_brush, 1.2, None);

            let (hub_text, hub_brush) = match st.hovered.and_then(|i| st.slices.get(i)) {
                Some(sl) => (sl.label.as_str(), &txt_gold),
                None => (st.mode.title(), &txt_light),
            };
            let hub_w: Vec<u16> = hub_text.encode_utf16().collect();
            let hub_r = D2D_RECT_F {
                left: HALF_DIP - (INNER_R - 8.0),
                top: HALF_DIP - 18.0,
                right: HALF_DIP + (INNER_R - 8.0),
                bottom: HALF_DIP + 18.0,
            };
            rt.DrawText(&hub_w, &hub_fmt, &hub_r, hub_brush, Default::default(), Default::default());
        }
        rt.EndDraw(None, None)
    };

    if end_res.is_err() {
        st.surface = None;
        return;
    }

    unsafe {
        let dst = POINT { x: st.center.x - st.px_size / 2, y: st.center.y - st.px_size / 2 };
        let sz = SIZE { cx: st.px_size, cy: st.px_size };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(st.hwnd, None, Some(&dst), Some(&sz), Some(surf.hdc), Some(&src), windows::Win32::Foundation::COLORREF(0), Some(&blend), ULW_ALPHA);
    }
}
