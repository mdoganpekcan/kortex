//! Apps launcher panel: grid of user-added local apps and web links with
//! inline link input, Windows file picker, reorder (< / >), and remove (×).

use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN};

use super::{
    AppEntry, EntryKind, add_entry, launch, load_entries, move_entry, parse_deck_input, pick_app_dialog, remove_entry, save_entries,
};
use crate::ai_assistant::{self, AiPlan, AiResponse, Source};
use crate::config::Rgba;
use crate::events::AppEvent;
use crate::i18n::tr;
use crate::layout::RectF;
use crate::panels::{Ctx, Panel, PanelId};
use crate::ui::field::Field;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const BAR_H: f32 = 28.0;
const BAR_GAP: f32 = 8.0;
const BTN_W: f32 = 68.0;
const BTN_GAP: f32 = 6.0;
const COLUMNS: usize = 5;
const GAP: f32 = 8.0;
const RADIUS: f32 = 12.0;
const TILE_ALPHA: u8 = 0x14;
const CTRL_ALPHA: u8 = 0x22;
const LOGO: f32 = 28.0;
const LABEL_H: f32 = 16.0;
const CTRL_SZ: f32 = 16.0;

const GLYPH_APP: char = '\u{E71D}';
const GLYPH_SITE: char = '\u{E774}';
const GLYPH_KEYS: char = '\u{E765}';
const GLYPH_CMD: char = '\u{E756}';
const GLYPH_OBS: char = '\u{E714}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputMode {
    Link,
    Action,
    Ai,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppsAction {
    Launch(usize),
    PickApp,
    ToggleLinkInput,
    ToggleActionInput,
    ToggleAiInput,
    ConfirmAi,
    CancelAi,
    Move(usize, isize),
    Remove(usize),
}

pub struct AppsPanel {
    entries: Vec<AppEntry>,
    input_mode: Option<InputMode>,
    url_field: Field,
    pending_ai: Option<AiResponse>,
    ai_status: String,
    loaded: bool,
}

impl Default for AppsPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl AppsPanel {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            input_mode: None,
            url_field: Field::default(),
            pending_ai: None,
            ai_status: String::new(),
            loaded: false,
        }
    }

    fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.entries = load_entries();
            self.loaded = true;
        }
    }

    fn tile_rect(i: usize, grid: RectF) -> RectF {
        let w = (grid.w - GAP * (COLUMNS - 1) as f32) / COLUMNS as f32;
        let h = 76.0;
        let col = i % COLUMNS;
        let row = i / COLUMNS;
        RectF {
            x: grid.x + col as f32 * (w + GAP),
            y: grid.y + row as f32 * (h + GAP),
            w,
            h,
        }
    }

    fn submit_input(&mut self, ctx: &Ctx) {
        let raw = self.url_field.text.trim().to_string();
        if !raw.is_empty() {
            match self.input_mode {
                Some(InputMode::Link) => {
                    let target = if raw.contains("://") { raw } else { format!("https://{raw}") };
                    if add_entry(&mut self.entries, &target, None) {
                        save_entries(&self.entries);
                    }
                }
                Some(InputMode::Action) => {
                    if let Some((name, target)) = parse_deck_input(&raw) {
                        if add_entry(&mut self.entries, &target, name.as_deref()) {
                            save_entries(&self.entries);
                        }
                    }
                }
                Some(InputMode::Ai) => {
                    self.pending_ai = None;
                    self.ai_status = format!("{}...", tr("Thinking"));
                    ai_assistant::ask_async(ctx.cfg.ai_assistant.clone(), Source::Apps, raw, Vec::new(), ctx.tx.clone());
                }
                None => {}
            }
        }
        self.cancel_input();
    }

    fn cancel_input(&mut self) {
        self.url_field.text.clear();
        self.url_field.release();
        self.input_mode = None;
    }
}

impl Panel for AppsPanel {
    fn id(&self) -> PanelId {
        PanelId::Apps
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.entries = load_entries();
        self.loaded = true;
        if self.entries.iter().any(|e| e.kind() == EntryKind::App) {
            crate::ui::app_icons::start(ctx.tx.clone());
        }
    }

    fn on_close(&mut self, _ctx: &mut Ctx) {
        if self.input_mode.is_some() {
            self.cancel_input();
        }
    }

    fn holds_open(&self) -> bool {
        self.input_mode.is_some() && self.url_field.has_keyboard()
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        self.ensure_loaded();
        let theme = p.theme.clone();
        let pill_bg = Rgba(theme.text.0, theme.text.1, theme.text.2, TILE_ALPHA);
        let ctrl_bg = Rgba(theme.text.0, theme.text.1, theme.text.2, CTRL_ALPHA);
        let btn_style = TextStyle { size: 11.5, weight: 600, color: theme.text, align: Align::Center, ..TextStyle::default() };

        // Top toolbar: + App | + Link | + Action | inline input when active
        let app_btn = RectF { x: area.x, y: area.y, w: 56.0, h: BAR_H };
        p.round_rect(app_btn, 8.0, pill_bg);
        p.text("+ App", app_btn, &btn_style);
        hits.push(HitRegion { rect: app_btn, action: Action::Apps(AppsAction::PickApp), drag: false });

        let link_btn = RectF { x: app_btn.x + 56.0 + 5.0, y: area.y, w: 56.0, h: BAR_H };
        p.round_rect(link_btn, 8.0, if self.input_mode == Some(InputMode::Link) { theme.accent } else { pill_bg });
        p.text("+ Link", link_btn, &btn_style);
        hits.push(HitRegion { rect: link_btn, action: Action::Apps(AppsAction::ToggleLinkInput), drag: false });

        let act_label = tr("+ Action");
        let act_w = (p.text_width(act_label, &btn_style).ceil() + 12.0).max(62.0);
        let act_btn = RectF { x: link_btn.x + 56.0 + 5.0, y: area.y, w: act_w, h: BAR_H };
        p.round_rect(act_btn, 8.0, if self.input_mode == Some(InputMode::Action) { theme.accent } else { pill_bg });
        p.text(act_label, act_btn, &btn_style);
        hits.push(HitRegion { rect: act_btn, action: Action::Apps(AppsAction::ToggleActionInput), drag: false });

        let ai_btn = RectF { x: act_btn.x + act_w + 5.0, y: area.y, w: 46.0, h: BAR_H };
        p.round_rect(ai_btn, 8.0, if self.input_mode == Some(InputMode::Ai) { theme.accent } else { pill_bg });
        p.text("+ AI", ai_btn, &btn_style);
        hits.push(HitRegion { rect: ai_btn, action: Action::Apps(AppsAction::ToggleAiInput), drag: false });

        if let Some(mode) = self.input_mode {
            let fx = ai_btn.x + 46.0 + 5.0;
            let fw = (area.x + area.w - fx).max(80.0);
            let field_box = RectF { x: fx, y: area.y, w: fw, h: BAR_H };
            p.round_rect(field_box, 8.0, pill_bg);
            let hint = match mode {
                InputMode::Link => "https://...",
                InputMode::Action => "Name=keys:ctrl+shift+m | cmd:...",
                InputMode::Ai => tr("Describe an action (Enter)"),
            };
            self.url_field.draw(
                p,
                RectF { x: fx + 8.0, y: area.y, w: (fw - 16.0).max(10.0), h: BAR_H },
                hint,
                11.0,
            );
        }

        let mut grid_top = area.y + BAR_H + BAR_GAP;
        if let Some(resp) = &self.pending_ai {
            let bar = RectF { x: area.x, y: grid_top, w: area.w, h: 24.0 };
            p.round_rect(bar, 6.0, Rgba(theme.accent.0, theme.accent.1, theme.accent.2, 0x28));
            let cancel_w = 54.0;
            let ok_w = 64.0;
            let cancel_r = RectF { x: bar.x + bar.w - cancel_w - 3.0, y: bar.y + 3.0, w: cancel_w, h: 18.0 };
            let ok_r = RectF { x: cancel_r.x - ok_w - 4.0, y: bar.y + 3.0, w: ok_w, h: 18.0 };
            let small_btn = TextStyle { size: 10.0, weight: 600, color: theme.text, align: Align::Center, ..TextStyle::default() };
            p.round_rect(ok_r, 5.0, Rgba(0x5C, 0xE0, 0x8A, 0xFF));
            p.text(tr("Confirm"), ok_r, &small_btn);
            hits.push(HitRegion { rect: ok_r, action: Action::Apps(AppsAction::ConfirmAi), drag: false });
            p.round_rect(cancel_r, 5.0, pill_bg);
            p.text(tr("Cancel"), cancel_r, &small_btn);
            hits.push(HitRegion { rect: cancel_r, action: Action::Apps(AppsAction::CancelAi), drag: false });
            let preview_st = TextStyle { size: 11.0, weight: 600, color: theme.text, ..TextStyle::default() };
            p.text(&resp.plan.preview(), RectF { x: bar.x + 8.0, y: bar.y, w: (ok_r.x - bar.x - 12.0).max(40.0), h: bar.h }, &preview_st);
            grid_top += 28.0;
        } else if !self.ai_status.is_empty() {
            let st = TextStyle { size: 10.5, color: theme.subtext, ..TextStyle::default() };
            p.text(&self.ai_status, RectF { x: area.x + 2.0, y: grid_top, w: area.w - 4.0, h: 16.0 }, &st);
            grid_top += 20.0;
        }

        let grid = RectF {
            x: area.x,
            y: grid_top,
            w: area.w,
            h: (area.y + area.h - grid_top).max(0.0),
        };

        if self.entries.is_empty() {
            let empty_st = TextStyle { size: 12.0, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
            p.text(
                tr("Add apps (.exe/.lnk) or web links with + App / + Link"),
                grid,
                &empty_st,
            );
            return;
        }

        let name_st = TextStyle { size: 11.0, weight: 600, color: theme.text, align: Align::Center, ..TextStyle::default() };
        let mini_st = TextStyle { size: 10.0, weight: 600, color: theme.subtext, align: Align::Center, ..TextStyle::default() };

        for (i, entry) in self.entries.iter().enumerate() {
            let r = Self::tile_rect(i, grid);
            if r.y + r.h > area.y + area.h + 1.0 {
                break;
            }
            p.round_rect(r, RADIUS, pill_bg);

            // Launch region covers the main tile body
            hits.push(HitRegion { rect: r, action: Action::Apps(AppsAction::Launch(i)), drag: false });

            let logo_y = r.y + 14.0;
            let logo = RectF { x: r.x + (r.w - LOGO) / 2.0, y: logo_y, w: LOGO, h: LOGO };
            match entry.kind() {
                EntryKind::Url => p.icon(GLYPH_SITE, logo, 20.0, theme.text),
                EntryKind::Keys => p.icon(GLYPH_KEYS, logo, 20.0, theme.accent),
                EntryKind::Cmd | EntryKind::Ps => p.icon(GLYPH_CMD, logo, 20.0, theme.accent),
                EntryKind::Obs => p.icon(GLYPH_OBS, logo, 20.0, theme.accent),
                EntryKind::App => match crate::ui::app_icons::get(&entry.target) {
                    Some(bmp) => p.scaled_image(&bmp, logo),
                    None => p.icon(GLYPH_APP, logo, 20.0, theme.subtext),
                },
            }

            p.text(
                &entry.name,
                RectF { x: r.x + 4.0, y: logo_y + LOGO + 6.0, w: r.w - 8.0, h: LABEL_H },
                &name_st,
            );

            // Small top-right remove (×) and top-left reorder (< >) buttons
            let rm = RectF { x: r.x + r.w - CTRL_SZ - 3.0, y: r.y + 3.0, w: CTRL_SZ, h: CTRL_SZ };
            p.round_rect(rm, 4.0, ctrl_bg);
            p.text("×", rm, &mini_st);
            hits.push(HitRegion { rect: rm, action: Action::Apps(AppsAction::Remove(i)), drag: false });

            if i > 0 {
                let left = RectF { x: r.x + 3.0, y: r.y + 3.0, w: CTRL_SZ, h: CTRL_SZ };
                p.round_rect(left, 4.0, ctrl_bg);
                p.text("<", left, &mini_st);
                hits.push(HitRegion { rect: left, action: Action::Apps(AppsAction::Move(i, -1)), drag: false });
            }
            if i + 1 < self.entries.len() {
                let right = RectF { x: r.x + 3.0 + CTRL_SZ + 2.0, y: r.y + 3.0, w: CTRL_SZ, h: CTRL_SZ };
                p.round_rect(right, 4.0, ctrl_bg);
                p.text(">", right, &mini_st);
                hits.push(HitRegion { rect: right, action: Action::Apps(AppsAction::Move(i, 1)), drag: false });
            }
        }
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Apps(act) = a else { return false };
        self.ensure_loaded();
        match act {
            AppsAction::Launch(i) => {
                if let Some(entry) = self.entries.get(*i) {
                    launch(&entry.target);
                    ctx.tx.send(AppEvent::CloseIsland);
                }
                false
            }
            AppsAction::PickApp => {
                pick_app_dialog(ctx.tx.clone());
                false
            }
            AppsAction::ToggleLinkInput => {
                if self.input_mode == Some(InputMode::Link) {
                    self.cancel_input();
                } else {
                    self.input_mode = Some(InputMode::Link);
                    self.url_field.text.clear();
                    self.url_field.focus(ctx.hwnd);
                }
                true
            }
            AppsAction::ToggleActionInput => {
                if self.input_mode == Some(InputMode::Action) {
                    self.cancel_input();
                } else {
                    self.input_mode = Some(InputMode::Action);
                    self.url_field.text.clear();
                    self.url_field.focus(ctx.hwnd);
                }
                true
            }
            AppsAction::ToggleAiInput => {
                if self.input_mode == Some(InputMode::Ai) {
                    self.cancel_input();
                } else {
                    self.input_mode = Some(InputMode::Ai);
                    self.url_field.text.clear();
                    self.url_field.focus(ctx.hwnd);
                }
                true
            }
            AppsAction::ConfirmAi => {
                if let Some(resp) = self.pending_ai.take() {
                    if let AiPlan::AddDeckAction { name, target } = resp.plan {
                        if add_entry(&mut self.entries, &target, Some(&name)) {
                            save_entries(&self.entries);
                        }
                        self.ai_status = format!("{} ({})", resp.summary, resp.engine);
                    } else {
                        ctx.tx.send(AppEvent::AiExecute(resp.plan));
                    }
                }
                true
            }
            AppsAction::CancelAi => {
                self.pending_ai = None;
                self.ai_status.clear();
                true
            }
            AppsAction::Move(i, delta) => {
                if move_entry(&mut self.entries, *i, *delta) {
                    save_entries(&self.entries);
                    return true;
                }
                false
            }
            AppsAction::Remove(i) => {
                if remove_entry(&mut self.entries, *i) {
                    save_entries(&self.entries);
                    return true;
                }
                false
            }
        }
    }

    fn on_event(&mut self, e: &AppEvent, ctx: &mut Ctx) -> bool {
        if let AppEvent::AiReply { source: Source::Apps, result } = e {
            match result {
                Ok(resp) => {
                    if resp.plan.needs_confirm() {
                        self.pending_ai = Some(resp.clone());
                        self.ai_status.clear();
                    } else {
                        self.pending_ai = None;
                        self.ai_status = format!("{} ({})", resp.summary, resp.engine);
                        ctx.tx.send(AppEvent::AiExecute(resp.plan.clone()));
                    }
                }
                Err(err) => {
                    self.pending_ai = None;
                    self.ai_status = err.chars().take(80).collect();
                }
            }
            return true;
        }
        if let AppEvent::AppsPicked(paths) = e {
            self.ensure_loaded();
            let mut added = false;
            for p in paths {
                if add_entry(&mut self.entries, p, None) {
                    added = true;
                }
            }
            if added {
                save_entries(&self.entries);
                crate::ui::app_icons::start(ctx.tx.clone());
            }
            return added;
        }
        false
    }

    fn on_char(&mut self, c: char, _ctx: &mut Ctx) -> bool {
        if self.input_mode.is_none() {
            return false;
        }
        self.url_field.type_char(c);
        true
    }

    fn on_key(&mut self, key: VIRTUAL_KEY, ctx: &mut Ctx) -> bool {
        if self.input_mode.is_none() {
            return false;
        }
        if key == VK_RETURN {
            self.submit_input(ctx);
            return true;
        }
        if key == VK_ESCAPE {
            self.cancel_input();
            return true;
        }
        false
    }
}
