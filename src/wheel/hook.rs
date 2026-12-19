//! Lightweight drag-modifier monitor for the global radial wheel.

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_ESCAPE, VK_LBUTTON, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use super::WheelMode;
use super::render::WheelWindow;
use crate::events::EventSender;

pub struct WheelMonitor {
    win: WheelWindow,
}

impl WheelMonitor {
    pub fn new(tx: EventSender) -> Option<Self> {
        WheelWindow::create(tx).ok().map(|win| Self { win })
    }

    /// Polled while Kortex is active and not in fullscreen.
    pub fn tick(&self, cfg: &crate::config::WheelCfg, accent: crate::config::Rgba, fullscreen: bool) {
        if !cfg.enabled || fullscreen {
            self.win.hide();
            return;
        }
        unsafe {
            let lbutton = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
            let esc = (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0;
            if !lbutton || esc {
                self.win.hide();
                return;
            }
            let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;

            let mode = if shift {
                Some(WheelMode::Convert)
            } else if ctrl {
                Some(WheelMode::Tools)
            } else if alt {
                Some(WheelMode::FileActions)
            } else {
                None
            };

            if let Some(m) = mode {
                if !self.win.is_visible() {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    self.win.show(m, pt, accent, cfg.scale_factor());
                }
            } else {
                self.win.hide();
            }
        }
    }
}
