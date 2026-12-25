//! Beyin Island Panel: Capture, Search, Task, Sync, and native Visualizer launcher.

use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN};

use super::News;
use super::cli::{self, DoctorSummary, ReceiptItem, SearchHit};
use super::visualizer;
use crate::ai_assistant::{self, AiResponse, Source, Turn};
use crate::ai_sessions::{self, AiSession, QuotaBucket, SessionStatus};
use crate::config::{AiMode, Rgba};
use crate::events::AppEvent;
use crate::i18n::tr;
use crate::layout::RectF;
use crate::net;
use crate::panels::{Ctx, Panel, PanelId, StripIndicator};
use crate::popups::PopupKind;
use crate::ui::field::Field;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const BAR_H: f32 = 28.0;
const GAP: f32 = 5.0;
const TILE_ALPHA: u8 = 0x14;
const GLYPH_DONE: char = '\u{E73E}';
const GLYPH_ERR: char = '\u{E783}';
const GLYPH_AI: char = '\u{E99A}';
const C_BUSY: Rgba = Rgba(0x5C, 0xE0, 0x8A, 0xFF);
const C_WARN: Rgba = Rgba(0xFF, 0xB8, 0x4D, 0xFF);
const C_ERR: Rgba = Rgba(0xFF, 0x5C, 0x5C, 0xFF);
const QUOTA_H: f32 = 34.0;
const AI_BAR_H: f32 = 26.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Capture,
    Search,
    Task,
    Ai,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BeyinAction {
    SetMode(Mode),
    FocusInput,
    Sync,
    OpenVisualizer,
    OpenWeb,
    OpenHit(usize),
    OpenTask(usize),
    CompleteTask(usize),
    RefreshQuotas,
    ConfirmAi,
    CancelAi,
}

pub struct BeyinPanel {
    mode: Mode,
    field: Field,
    vault: String,
    doctor: Option<DoctorSummary>,
    receipts: Vec<ReceiptItem>,
    hits: Vec<SearchHit>,
    tasks: Vec<cli::TaskItem>,
    sessions: Vec<AiSession>,
    quotas: Vec<QuotaBucket>,
    pending_ai: Option<AiResponse>,
    ai_status: String,
    chat_history: Vec<Turn>,
    last_prompt: String,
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
            tasks: Vec::new(),
            sessions: Vec::new(),
            quotas: Vec::new(),
            pending_ai: None,
            ai_status: String::new(),
            chat_history: Vec::new(),
            last_prompt: String::new(),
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
        let v3 = self.vault.clone();
        let tx3 = tx.clone();
        net::spawn("beyin-tasks", move || {
            tx3.send(AppEvent::Beyin(News::Tasks(cli::list_open_tasks(&v3))));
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
            Mode::Ai => {
                let history = if ctx.cfg.ai_assistant.mode == AiMode::Chat {
                    self.chat_history.clone()
                } else {
                    Vec::new()
                };
                self.pending_ai = None;
                self.last_prompt = text.clone();
                self.ai_status = format!("{}...", tr("Thinking"));
                ai_assistant::ask_async(ctx.cfg.ai_assistant.clone(), Source::Beyin, text, history, ctx.tx.clone());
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
        self.chat_history.clear();
    }

    fn holds_open(&self) -> bool {
        self.field.has_keyboard()
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let pill_bg = Rgba(theme.text.0, theme.text.1, theme.text.2, TILE_ALPHA);
        let btn_st = TextStyle { size: 11.5, weight: 600, color: theme.text, align: Align::Center, ..TextStyle::default() };

        // Row 1: Mode buttons + Sync + Visualizer + Web (sized to fit labels inside 528 DIP)
        let mut x = area.x;
        let max_x = area.x + area.w;
        for (label, m) in [
            (tr("Capture"), Mode::Capture),
            (tr("Search"), Mode::Search),
            (tr("Task"), Mode::Task),
            (tr("AI"), Mode::Ai),
        ] {
            let w = (p.text_width(label, &btn_st).ceil() + 18.0).clamp(42.0, 96.0);
            if x + w > max_x {
                break;
            }
            let r = RectF { x, y: area.y, w, h: BAR_H };
            p.round_rect(r, 8.0, if self.mode == m { theme.accent } else { pill_bg });
            p.text(label, r, &btn_st);
            hits.push(HitRegion { rect: r, action: Action::Beyin(BeyinAction::SetMode(m)), drag: false });
            x += w + GAP;
        }

        for (label, act) in [
            (tr("Sync"), BeyinAction::Sync),
            (tr("Visualizer"), BeyinAction::OpenVisualizer),
            ("Web", BeyinAction::OpenWeb),
        ] {
            let w = (p.text_width(label, &btn_st).ceil() + 16.0).clamp(44.0, 110.0);
            if x + w > max_x {
                break;
            }
            let r = RectF { x, y: area.y, w, h: BAR_H };
            p.round_rect(r, 8.0, pill_bg);
            p.text(label, r, &btn_st);
            hits.push(HitRegion { rect: r, action: Action::Beyin(act), drag: false });
            x += w + GAP;
        }

        let soft = TextStyle { size: 11.5, color: theme.subtext, ..TextStyle::default() };
        let bold = TextStyle { size: 11.5, weight: 600, color: theme.text, ..TextStyle::default() };

        if self.mode == Mode::Ai {
            let mut next_y = area.y + BAR_H + 6.0;

            if !self.quotas.is_empty() {
                let qy = next_y;
                let shown = self.quotas.len().min(4);
                let qgap = 6.0;
                let qw = (area.w - qgap * (shown - 1) as f32) / shown as f32;
                let now_ts = chrono::Utc::now().timestamp();
                let bar_bg = Rgba(theme.text.0, theme.text.1, theme.text.2, 0x22);
                let strip = RectF { x: area.x, y: qy, w: area.w, h: QUOTA_H };
                hits.push(HitRegion { rect: strip, action: Action::Beyin(BeyinAction::RefreshQuotas), drag: false });

                for (i, q) in self.quotas.iter().take(4).enumerate() {
                    let rx = area.x + i as f32 * (qw + qgap);
                    let card = RectF { x: rx, y: qy, w: qw, h: QUOTA_H };
                    p.round_rect(card, 7.0, pill_bg);
                    let col = if q.remaining_pct > 50 {
                        C_BUSY
                    } else if q.remaining_pct > 20 {
                        C_WARN
                    } else {
                        C_ERR
                    };
                    let lbl_st = TextStyle { size: 9.0, weight: 600, color: theme.subtext, ..TextStyle::default() };
                    let pct_st = TextStyle { size: 9.5, weight: 700, color: col, align: Align::Right, ..TextStyle::default() };
                    let top_r = RectF { x: rx + 7.0, y: qy + 2.0, w: qw - 14.0, h: 12.0 };
                    p.text(&q.label, top_r, &lbl_st);
                    p.text(&format!("{}%", q.remaining_pct), top_r, &pct_st);

                    let bar = RectF { x: rx + 7.0, y: qy + 17.0, w: (qw - 14.0).max(8.0), h: 3.5 };
                    p.round_rect(bar, 2.0, bar_bg);
                    let fill_w = (bar.w * q.remaining_pct as f32 / 100.0).max(if q.remaining_pct > 0 { 2.0 } else { 0.0 });
                    if fill_w > 0.0 {
                        p.round_rect(RectF { w: fill_w, ..bar }, 2.0, col);
                    }

                    let reset_txt = q
                        .reset_unix
                        .and_then(|ts| ai_sessions::format_reset_in(ts, now_ts))
                        .unwrap_or_else(|| if q.remaining_pct >= 100 { "100%".into() } else { String::new() });
                    if !reset_txt.is_empty() {
                        let rst_st = TextStyle { size: 8.5, color: theme.subtext, align: Align::Right, ..TextStyle::default() };
                        p.text(&reset_txt, RectF { x: rx + 7.0, y: qy + 22.0, w: qw - 14.0, h: 10.0 }, &rst_st);
                    }
                }
                next_y = qy + QUOTA_H + 6.0;
            }

            // Central AI command input bar
            let fbox = RectF { x: area.x, y: next_y, w: area.w, h: AI_BAR_H };
            p.round_rect(fbox, 8.0, pill_bg);
            self.field.draw(
                p,
                RectF { x: fbox.x + 9.0, y: fbox.y, w: fbox.w - 18.0, h: fbox.h },
                tr("Ask Kortex AI (Enter)"),
                11.5,
            );
            hits.push(HitRegion { rect: fbox, action: Action::Beyin(BeyinAction::FocusInput), drag: false });
            next_y += AI_BAR_H + 5.0;

            // Smart confirmation banner OR compact status line
            if let Some(resp) = &self.pending_ai {
                let bar = RectF { x: area.x, y: next_y, w: area.w, h: 24.0 };
                p.round_rect(bar, 6.0, Rgba(theme.accent.0, theme.accent.1, theme.accent.2, 0x28));
                let cancel_w = 54.0;
                let ok_w = 64.0;
                let cancel_r = RectF { x: bar.x + bar.w - cancel_w - 3.0, y: bar.y + 3.0, w: cancel_w, h: 18.0 };
                let ok_r = RectF { x: cancel_r.x - ok_w - 4.0, y: bar.y + 3.0, w: ok_w, h: 18.0 };
                let small_btn = TextStyle { size: 10.0, weight: 600, color: theme.text, align: Align::Center, ..TextStyle::default() };
                p.round_rect(ok_r, 5.0, C_BUSY);
                p.text(tr("Confirm"), ok_r, &small_btn);
                hits.push(HitRegion { rect: ok_r, action: Action::Beyin(BeyinAction::ConfirmAi), drag: false });
                p.round_rect(cancel_r, 5.0, pill_bg);
                p.text(tr("Cancel"), cancel_r, &small_btn);
                hits.push(HitRegion { rect: cancel_r, action: Action::Beyin(BeyinAction::CancelAi), drag: false });
                p.text(
                    &resp.plan.preview(),
                    RectF { x: bar.x + 8.0, y: bar.y, w: (ok_r.x - bar.x - 12.0).max(40.0), h: bar.h },
                    &bold,
                );
                next_y += 28.0;
            } else if !self.ai_status.is_empty() {
                p.text(&self.ai_status, RectF { x: area.x + 4.0, y: next_y, w: area.w - 8.0, h: 18.0 }, &soft);
                next_y += 20.0;
            }

            let list_h = (area.y + area.h - next_y).max(0.0);
            if self.sessions.is_empty() {
                if list_h >= 16.0 {
                    p.text(tr("No active AI coding sessions in the last 3 hours"), RectF { x: area.x, y: next_y, w: area.w, h: list_h }, &soft);
                }
                return;
            }
            for s in self.sessions.iter().take(4) {
                if next_y + 22.0 > area.y + area.h + 1.0 {
                    break;
                }
                let r = RectF { x: area.x, y: next_y, w: area.w, h: 22.0 };
                p.round_rect(r, 6.0, pill_bg);
                let (st_label, st_color) = match s.status {
                    SessionStatus::Busy => (tr("Working"), C_BUSY),
                    SessionStatus::Done => (tr("Done"), theme.accent),
                    SessionStatus::Failed => (tr("Failed"), C_ERR),
                    SessionStatus::Idle => (tr("Idle"), theme.subtext),
                };
                let pill_w = (p.text_width(st_label, &TextStyle { size: 9.5, weight: 600, ..TextStyle::default() }).ceil() + 12.0).max(48.0);
                let badge_rect = RectF { x: r.x + r.w - pill_w - 4.0, y: r.y + 3.0, w: pill_w, h: r.h - 6.0 };
                p.round_rect(badge_rect, 5.0, Rgba(st_color.0, st_color.1, st_color.2, 0x30));
                p.text(st_label, badge_rect, &TextStyle { size: 9.5, weight: 600, color: st_color, align: Align::Center, ..TextStyle::default() });

                let meta = match (&s.model, &s.last_tool) {
                    (Some(m), Some(t)) => format!(" · {m} · {t}"),
                    (Some(m), None) => format!(" · {m}"),
                    (None, Some(t)) => format!(" · {t}"),
                    (None, None) => String::new(),
                };
                let line = format!("[{}] {}{meta}", s.badge(), s.title);
                p.text(&line, RectF { x: r.x + 8.0, y: r.y, w: (badge_rect.x - r.x - 14.0).max(40.0), h: r.h }, &bold);
                next_y += 26.0;
            }
            return;
        }

        // Row 2: Input field
        let fy = area.y + BAR_H + 8.0;
        let fbox = RectF { x: area.x, y: fy, w: area.w, h: 32.0 };
        p.round_rect(fbox, 10.0, pill_bg);
        let hint = match self.mode {
            Mode::Capture => tr("Quick capture note or URL (Enter)"),
            Mode::Search => tr("Search Second Brain vault (Enter)"),
            Mode::Task => tr("Create new task in Beyin (Enter)"),
            Mode::Ai => "",
        };
        self.field.draw(p, RectF { x: fbox.x + 10.0, y: fbox.y, w: fbox.w - 20.0, h: fbox.h }, hint, 12.5);
        hits.push(HitRegion { rect: fbox, action: Action::Beyin(BeyinAction::FocusInput), drag: false });

        // Row 3+: Search hits or vault summary
        let list_y = fy + 40.0;
        let list_h = (area.y + area.h - list_y).max(0.0);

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

        if self.mode == Mode::Task && !self.tasks.is_empty() {
            for (i, t) in self.tasks.iter().take(4).enumerate() {
                let ry = list_y + i as f32 * 28.0;
                if ry + 24.0 > area.y + area.h + 1.0 {
                    break;
                }
                let r = RectF { x: area.x, y: ry, w: area.w, h: 24.0 };
                p.round_rect(r, 6.0, pill_bg);
                let done_r = RectF { x: r.x + r.w - 25.0, y: r.y + 3.0, w: 22.0, h: 18.0 };
                p.round_rect(done_r, 5.0, Rgba(C_BUSY.0, C_BUSY.1, C_BUSY.2, 0x30));
                p.icon(GLYPH_DONE, done_r, 10.0, C_BUSY);
                let open_r = RectF { w: (done_r.x - r.x - 4.0).max(40.0), ..r };
                let label = match &t.project {
                    Some(proj) => format!("[{proj}] {}", t.title),
                    None => t.title.clone(),
                };
                p.text(&label, RectF { x: r.x + 8.0, w: (open_r.w - 8.0).max(20.0), ..r }, &bold);
                hits.push(HitRegion { rect: open_r, action: Action::Beyin(BeyinAction::OpenTask(i)), drag: false });
                hits.push(HitRegion { rect: done_r, action: Action::Beyin(BeyinAction::CompleteTask(i)), drag: false });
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
            BeyinAction::OpenTask(i) => {
                if let Some(task) = self.tasks.get(*i) {
                    crate::controls::system::open(&task.path.to_string_lossy());
                    ctx.tx.send(AppEvent::CloseIsland);
                }
                false
            }
            BeyinAction::CompleteTask(i) => {
                if *i < self.tasks.len() {
                    let task = self.tasks.remove(*i);
                    let v = self.vault.clone();
                    let tx = ctx.tx.clone();
                    net::spawn("beyin-task-done", move || {
                        let res = cli::complete_task(&v, &task.id, task.revision);
                        tx.send(AppEvent::Beyin(News::Action(res)));
                        tx.send(AppEvent::Beyin(News::Tasks(cli::list_open_tasks(&v))));
                    });
                    return true;
                }
                false
            }
            BeyinAction::RefreshQuotas => {
                let tx = ctx.tx.clone();
                net::spawn("agy-quota-refresh", move || {
                    if let Some(q) = ai_sessions::fetch_agy_quotas() {
                        tx.send(AppEvent::AiQuotas(q));
                    }
                });
                false
            }
            BeyinAction::ConfirmAi => {
                if let Some(resp) = self.pending_ai.take() {
                    self.ai_status = format!("{} ({})", resp.summary, resp.engine);
                    ctx.tx.send(AppEvent::AiExecute(resp.plan));
                }
                true
            }
            BeyinAction::CancelAi => {
                self.pending_ai = None;
                self.ai_status.clear();
                true
            }
        }
    }

    fn on_event(&mut self, e: &AppEvent, ctx: &mut Ctx) -> bool {
        if let AppEvent::AiSessions(list) = e {
            self.sessions = list.clone();
            return true;
        }
        if let AppEvent::AiQuotas(q) = e {
            self.quotas = q.clone();
            return true;
        }
        if let AppEvent::AiReply { source: Source::Beyin, result } = e {
            match result {
                Ok(resp) => {
                    if ctx.cfg.ai_assistant.mode == AiMode::Chat && !self.last_prompt.is_empty() {
                        self.chat_history.push(Turn {
                            user: std::mem::take(&mut self.last_prompt),
                            assistant: resp.summary.clone(),
                        });
                        if self.chat_history.len() > 5 {
                            self.chat_history.remove(0);
                        }
                    }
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
                    self.ai_status = err.chars().take(90).collect();
                }
            }
            return true;
        }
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
            News::Tasks(items) => {
                self.tasks = items.clone();
                true
            }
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

    fn strip_indicator(&self) -> Option<StripIndicator> {
        let busy = self.sessions.iter().filter(|s| s.status.is_busy()).count();
        (busy > 0).then(|| StripIndicator {
            glyph: GLYPH_AI,
            color: C_BUSY,
            badge: Some(format!("{busy}")),
        })
    }

    fn take_popups(&mut self) -> Vec<PopupKind> {
        std::mem::take(&mut self.popups)
    }
}
