//! Beyin Island Panel: Capture, Search, Task, Sync, and native Visualizer launcher.

use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN};

use super::News;
use super::cli::{self, DoctorSummary, ReceiptItem, SearchHit};
use super::visualizer;
use crate::config::Rgba;
use crate::events::AppEvent;
use crate::i18n::tr;
use crate::layout::RectF;
use crate::net;
use crate::panels::{Ctx, Panel, PanelId};
use crate::popups::PopupKind;
use crate::ui::field::Field;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const BAR_H: f32 = 28.0;
const GAP: f32 = 6.0;
const BTN_W: f32 = 72.0;
const TILE_ALPHA: u8 = 0x14;
const GLYPH_DONE: char = '\u{E73E}';
const GLYPH_ERR: char = '\u{E783}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Capture,
    Search,
    Task,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BeyinAction {
    SetMode(Mode),
    FocusInput,
    Sync,
    OpenVisualizer,
    OpenWeb,
    OpenHit(usize),
}

pub struct BeyinPanel {
    mode: Mode,
    field: Field,
    vault: String,
    doctor: Option<DoctorSummary>,
    receipts: Vec<ReceiptItem>,
    hits: Vec<SearchHit>,
    status_line: String,
    popups: Vec<PopupKind>,
}

impl Default for BeyinPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl BeyinPanel {
    pub fn new() -> Self {
        Self {
            mode: Mode::Capture,
            field: Field::default(),
            vault: String::new(),
            doctor: None,
            receipts: Vec::new(),
            hits: Vec::new(),
            status_line: String::new(),
            popups: Vec::new(),
        }
    }

    fn refresh(&self, tx: &crate::events::EventSender) {
        let v = self.vault.clone();
        let tx1 = tx.clone();
        net::spawn("beyin-doctor", move || {
            let res = cli::doctor(&v);
            tx1.send(AppEvent::Beyin(News::Doctor(res)));
        });
        let v2 = self.vault.clone();
        let tx2 = tx.clone();
        net::spawn("beyin-recap", move || {
            let res = cli::recap(&v2);
            tx2.send(AppEvent::Beyin(News::Recap(res)));
        });
    }

    fn submit(&mut self, ctx: &Ctx) {
        let text = self.field.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let v = self.vault.clone();
        let tx = ctx.tx.clone();
        match self.mode {
            Mode::Capture => {
                self.status_line = "...".into();
                net::spawn("beyin-capture", move || {
                    let res = cli::capture(&v, &text);
                    tx.send(AppEvent::Beyin(News::Action(res)));
                });
                self.field.text.clear();
            }
            Mode::Search => {
                self.hits.clear();
                self.status_line = format!("{}...", tr("Search"));
                net::spawn("beyin-search", move || {
                    let res = cli::search(&v, &text);
                    tx.send(AppEvent::Beyin(News::Search(res)));
                });
            }
            Mode::Task => {
                self.status_line = "...".into();
                net::spawn("beyin-task", move || {
                    let res = cli::create_task(&v, &text);
                    tx.send(AppEvent::Beyin(News::Action(res)));
                });
                self.field.text.clear();
            }
        }
    }
}

impl Panel for BeyinPanel {
    fn id(&self) -> PanelId {
        PanelId::Beyin
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.vault = ctx.cfg.beyin.vault.clone();
        self.refresh(ctx.tx);
    }

    fn on_close(&mut self, _ctx: &mut Ctx) {
        self.field.release();
    }

    fn holds_open(&self) -> bool {
        self.field.active()
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let pill_bg = Rgba(theme.text.0, theme.text.1, theme.text.2, TILE_ALPHA);
        let btn_st = TextStyle { size: 11.5, weight: 600, color: theme.text, align: Align::Center, ..TextStyle::default() };

        // Row 1: Mode buttons + Sync + Visualizer + Web
        let mut x = area.x;
        for (label, m) in [(tr("Capture"), Mode::Capture), (tr("Search"), Mode::Search), (tr("Task"), Mode::Task)] {
            let r = RectF { x, y: area.y, w: BTN_W, h: BAR_H };
            p.round_rect(r, 8.0, if self.mode == m { theme.accent } else { pill_bg });
            p.text(label, r, &btn_st);
            hits.push(HitRegion { rect: r, action: Action::Beyin(BeyinAction::SetMode(m)), drag: false });
            x += BTN_W + GAP;
        }

        for (label, act, w) in [
            (tr("Sync"), BeyinAction::Sync, 58.0),
            (tr("Visualizer"), BeyinAction::OpenVisualizer, 86.0),
            ("Web", BeyinAction::OpenWeb, 50.0),
        ] {
            let r = RectF { x, y: area.y, w, h: BAR_H };
            p.round_rect(r, 8.0, pill_bg);
            p.text(label, r, &btn_st);
            hits.push(HitRegion { rect: r, action: Action::Beyin(act), drag: false });
            x += w + GAP;
        }

        // Row 2: Input field
        let fy = area.y + BAR_H + 8.0;
        let fbox = RectF { x: area.x, y: fy, w: area.w, h: 32.0 };
        p.round_rect(fbox, 10.0, pill_bg);
        let hint = match self.mode {
            Mode::Capture => tr("Quick capture note or URL (Enter)"),
            Mode::Search => tr("Search Second Brain vault (Enter)"),
            Mode::Task => tr("Create new task in Beyin (Enter)"),
        };
        self.field.draw(p, RectF { x: fbox.x + 10.0, y: fbox.y, w: fbox.w - 20.0, h: fbox.h }, hint, 12.5);
        hits.push(HitRegion { rect: fbox, action: Action::Beyin(BeyinAction::FocusInput), drag: false });

        // Row 3+: Search hits or vault summary
        let list_y = fy + 40.0;
        let list_h = (area.y + area.h - list_y).max(0.0);
        let soft = TextStyle { size: 11.5, color: theme.subtext, ..TextStyle::default() };
        let bold = TextStyle { size: 12.0, weight: 600, color: theme.text, ..TextStyle::default() };

        if self.mode == Mode::Search && !self.hits.is_empty() {
            for (i, h) in self.hits.iter().take(4).enumerate() {
                let ry = list_y + i as f32 * 28.0;
                if ry + 26.0 > area.y + area.h {
                    break;
                }
                let r = RectF { x: area.x, y: ry, w: area.w, h: 24.0 };
                p.round_rect(r, 6.0, pill_bg);
                p.text(&format!("{} — {}", h.title, h.source), RectF { x: r.x + 8.0, w: r.w - 16.0, ..r }, &bold);
                hits.push(HitRegion { rect: r, action: Action::Beyin(BeyinAction::OpenHit(i)), drag: false });
            }
            return;
        }

        let summary = if !self.status_line.is_empty() {
            self.status_line.clone()
        } else if let Some(d) = &self.doctor {
            let last = self.receipts.first().map(|r| r.summary.as_str()).unwrap_or("");
            format!("{} indexed · {} tracked · {} KB\n{}", d.indexed, d.tracked_notes, d.db_bytes / 1024, last)
        } else {
            tr("Connecting to Avenox Beyin vault...").into()
        };
        p.text(&summary, RectF { x: area.x, y: list_y, w: area.w, h: list_h }, &soft);
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Beyin(act) = a else { return false };
        match act {
            BeyinAction::SetMode(m) => {
                self.mode = *m;
                self.field.focus(ctx.hwnd);
                true
            }
            BeyinAction::FocusInput => {
                self.field.focus(ctx.hwnd);
                true
            }
            BeyinAction::Sync => {
                let v = self.vault.clone();
                let tx = ctx.tx.clone();
                net::spawn("beyin-sync", move || {
                    let res = cli::sync(&v);
                    tx.send(AppEvent::Beyin(News::Action(res)));
                });
                false
            }
            BeyinAction::OpenVisualizer => {
                visualizer::open(self.vault.clone(), ctx.tx.clone(), self.doctor.clone(), self.receipts.clone());
                ctx.tx.send(AppEvent::CloseIsland);
                false
            }
            BeyinAction::OpenWeb => {
                cli::open_web_ui(&self.vault);
                ctx.tx.send(AppEvent::CloseIsland);
                false
            }
            BeyinAction::OpenHit(i) => {
                if let Some(hit) = self.hits.get(*i) {
                    let path = std::path::Path::new(&self.vault).join(&hit.source);
                    crate::controls::system::open(&path.to_string_lossy());
                    ctx.tx.send(AppEvent::CloseIsland);
                }
                false
            }
        }
    }

    fn on_event(&mut self, e: &AppEvent, _ctx: &mut Ctx) -> bool {
        let AppEvent::Beyin(news) = e else { return false };
        match news {
            News::Doctor(Ok(d)) => {
                self.doctor = Some(d.clone());
                self.status_line.clear();
                true
            }
            News::Doctor(Err(err)) => {
                self.status_line = err.clone();
                true
            }
            News::Recap(Ok(items)) => {
                self.receipts = items.clone();
                true
            }
            News::Recap(Err(_)) => false,
            News::Search(Ok(hits)) => {
                self.hits = hits.clone();
                self.status_line = if self.hits.is_empty() { tr("No matches").into() } else { String::new() };
                true
            }
            News::Search(Err(err)) => {
                self.status_line = err.clone();
                true
            }
            News::Action(res) => {
                let (glyph, title, detail) = match res {
                    Ok(msg) => (GLYPH_DONE, tr("Beyin"), msg.clone()),
                    Err(err) => (GLYPH_ERR, tr("Beyin error"), err.clone()),
                };
                self.status_line = detail.clone();
                self.popups.push(PopupKind::Note { glyph, title: title.into(), detail });
                true
            }
        }
    }

    fn on_char(&mut self, c: char, _ctx: &mut Ctx) -> bool {
        if !self.field.active() {
            return false;
        }
        self.field.type_char(c);
        true
    }

    fn on_key(&mut self, key: VIRTUAL_KEY, ctx: &mut Ctx) -> bool {
        if !self.field.active() {
            return false;
        }
        if key == VK_RETURN {
            self.submit(ctx);
            self.field.release();
            return true;
        }
        if key == VK_ESCAPE {
            self.field.release();
            return true;
        }
        false
    }

    fn take_popups(&mut self) -> Vec<PopupKind> {
        std::mem::take(&mut self.popups)
    }
}
