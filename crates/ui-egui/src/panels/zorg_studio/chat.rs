//! Create, as a chat: a feed of your requests and Zorg's replies (generations with their media,
//! scrubbable and playable), and a composer pinned below it with everything a generation takes:
//! references, the prompt, and a toolbar of compact controls (kind, model, aspect ratio,
//! resolution, duration, sound, voice, speed) whose choices open in menus above it, beside
//! Enhance and Send.
//!
//! Enter sends, Shift+Enter starts a new line. Project media dropped on the chat becomes a
//! reference.

use std::collections::HashMap;

use egui::{Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_engine::zorg_studio::Chat;
use filmcraft_zorg::sessions::{SessionPage, Turn, TurnRef, TurnStatus};
use filmcraft_zorg::{MediaKind, Model, ReferenceRole};
use serde::{Deserialize, Serialize};

use super::kit::{self, alpha, lerp};
use super::{Action, Cx, RefDraft, RefEdit, SCRUB, Tab, role_label, roles_for, scrub_line};
use crate::icons::{self, Icon};
use crate::theme::Tokens;

/// A menu of the composer, open above its control.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Menu {
    Attach,
    Model,
    Ratio,
    Resolution,
    Duration,
    Voice,
    Speed,
    /// First → last frame or references (video models that take both).
    ImageMode,
    /// Every setting of the model, in one menu (when they don't fit in the toolbar).
    Settings,
}

/// A turn of the chat as the feed shows it: the turn, its job while it runs, the local copy of
/// its result and the project item it became.
pub(super) struct Msg {
    pub turn: Turn,
    pub model: String,
    pub running: bool,
    pub job: Option<u64>,
    pub status: String,
    pub bytes: Option<(u64, u64)>,
    /// Downloaded, being imported into the bin.
    pub adding: bool,
    pub local: Option<String>,
    pub item: Option<u64>,
    /// The local picture of each reference.
    pub ref_locals: Vec<Option<String>>,
}

/// What the Create tab shows besides the composer.
pub(super) struct Lists<'a> {
    pub msgs: &'a [Msg],
    pub chat: &'a Chat,
    pub sessions: Option<&'a SessionPage>,
    pub media: &'a HashMap<String, String>,
    /// The panel has room for the sessions beside the chat.
    pub roomy: bool,
}

/// Width of the sessions sidebar (beside the chat when the panel has room, else a drawer).
pub(super) const SIDEBAR_W: f32 = 260.0;

/// The local file a turn's reference is drawn from: its own file, or the copy fetched from Zorg.
pub(super) fn ref_local(r: &TurnRef, media: &HashMap<String, String>) -> Option<String> {
    r.path.clone().or_else(|| r.url.as_ref().and_then(|u| media.get(u).cloned()))
}

/// Height of a composer control.
const CHIP_H: f32 = 30.0;
/// Size of a reference tile in the composer.
const TILE: f32 = 64.0;
/// Widest a reply's media grows.
const MEDIA_W: f32 = 480.0;
const MEDIA_MAX_H: f32 = 340.0;

/// The aspect ratio `16:9` as width / height.
fn ratio_of(s: &str) -> Option<f32> {
    let (a, b) = s.split_once(':')?;
    let (a, b) = (a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?);
    (a > 0.0 && b > 0.0).then_some(a / b)
}

/// The aspect ratios offered for `kind` with model `m`.
pub(super) fn ratios_for(kind: MediaKind, m: Option<&Model>) -> Vec<String> {
    match (kind, m) {
        (MediaKind::Audio, _) => Vec::new(),
        (_, Some(m)) if !m.aspect_ratios.is_empty() => m.aspect_ratios.clone(),
        (MediaKind::Image, Some(_)) => Vec::new(),
        _ => ["16:9", "9:16", "1:1", "4:3", "3:4"].iter().map(|s| s.to_string()).collect(),
    }
}

/// The durations offered for a video model (seconds).
fn durations_for(m: Option<&Model>) -> Vec<f64> {
    m.map(|m| m.durations.clone()).filter(|d| !d.is_empty()).unwrap_or_else(|| vec![5.0, 8.0, 10.0])
}

pub(super) fn secs(d: f64) -> String {
    if filmcraft_zorg::is_auto_duration(d) {
        "Auto".to_string()
    } else if d.fract() == 0.0 {
        format!("{d:.0}s")
    } else {
        format!("{d}s")
    }
}

/// One control of the composer toolbar.
struct Chip {
    id: &'static str,
    label: String,
    icon: Option<Icon>,
    /// Draw a frame of this aspect ratio before the label.
    aspect: Option<String>,
    menu: Option<Menu>,
    /// A switch (sound): on or off.
    toggle: Option<bool>,
    /// What hovering it says.
    tip: Option<String>,
}

impl Cx<'_> {
    /// The whole Create tab in `area`: the sessions (a sidebar when wide, a drawer when narrow),
    /// the session's title bar, the feed, and the composer pinned below.
    pub(super) fn chat(&mut self, area: Rect, models: &[Model], error: Option<&str>, lists: &Lists) {
        self.fit_settings(models);
        // a search belongs to the model menu it was typed in
        if self.d.menu != Some(Menu::Model) {
            self.d.model_search.clear();
        }
        let model = models.iter().find(|m| m.id == self.d.model()).cloned();
        let wide = lists.roomy;
        let side = wide && self.d.sessions_open;
        let main = if side { Rect::from_min_max(pos2(area.min.x + SIDEBAR_W + 14.0, area.min.y), area.max) } else { area };
        // the session's bar
        let bar = Rect::from_min_size(main.min, vec2(main.width(), 28.0));
        self.session_bar(bar, wide, lists.chat);
        let area = Rect::from_min_max(pos2(main.min.x, bar.max.y + 6.0), main.max);
        let ctx = self.ui.ctx().clone();
        let hid = egui::Id::unique("zorg-composer-h");
        let comp_h = ctx.data(|d| d.get_temp::<f32>(hid)).unwrap_or(150.0);
        let feed = Rect::from_min_max(area.min, pos2(area.max.x, (area.max.y - comp_h - 8.0).max(area.min.y + 60.0)));
        // project media dropped anywhere on the chat becomes a reference
        if let Some(item) = crate::panels::dragged_project_item(self.ui)
            && self.ui.rect_contains_pointer(area)
            && self.d.kind != MediaKind::Audio
        {
            self.ui.painter().rect_stroke(area.shrink(2.0), 14.0, Stroke::new(1.5, self.pal.brand), StrokeKind::Inside);
            if self.ui.input(|i| i.pointer.any_released()) {
                self.actions.push(Action::AddItem(item.0));
            }
        }
        let mut fui = self.ui.new_child(egui::UiBuilder::new().max_rect(feed).id_salt("zorg-feed").layout(egui::Layout::top_down(egui::Align::Min)));
        {
            let mut cx = cx_with!(self, &mut fui);
            cx.feed(lists.msgs);
        }
        let top = feed.max.y + 8.0;
        let crect = Rect::from_min_max(pos2(area.min.x, top), pos2(area.max.x, top + 2000.0));
        let mut cui = self.ui.new_child(egui::UiBuilder::new().max_rect(crect).id_salt("zorg-composer").layout(egui::Layout::top_down(egui::Align::Min)));
        cui.set_clip_rect(self.ui.clip_rect());
        let used = {
            let mut cx = cx_with!(self, &mut cui);
            cx.composer(models, model.as_ref(), error)
        };
        if (used - comp_h).abs() > 0.5 {
            ctx.data_mut(|d| d.insert_temp(hid, used));
            ctx.request_repaint();
        }
        // the sessions: beside the chat, or a drawer over it
        if side {
            let sr =
                Rect::from_min_size(Rect::from_min_max(area.min, area.max).min - vec2(SIDEBAR_W + 14.0, bar.height() + 6.0), vec2(SIDEBAR_W, main.height()));
            self.sessions_list(sr, lists);
        } else if !wide && self.d.drawer_open {
            let full = Rect::from_min_max(main.min, main.max);
            let p = self.ui.painter().clone();
            let backdrop = self.ui.interact(full, egui::Id::unique("zorg-drawer-backdrop"), Sense::click());
            p.rect_filled(full, 12.0, alpha(egui::Color32::BLACK, if self.pal.light { 0.25 } else { 0.5 }));
            let dw = (full.width() - 40.0).min(SIDEBAR_W + 40.0);
            let dr = Rect::from_min_size(full.min + vec2(0.0, bar.height() + 6.0), vec2(dw, full.height() - bar.height() - 6.0));
            self.sessions_list(dr, lists);
            if backdrop.clicked() && !self.ui.input(|i| i.pointer.interact_pos().is_some_and(|q| dr.contains(q))) {
                self.d.drawer_open = false;
            }
        }
    }

    // ---------------------------------------------------------------- sessions

    /// A thin line: the sessions switch, the session's title with its save state, and New chat.
    fn session_bar(&mut self, r: Rect, wide: bool, chat: &Chat) {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        let open = if wide { self.d.sessions_open } else { self.d.drawer_open };
        let tr = Rect::from_min_size(r.min, vec2(28.0, 28.0));
        if self.icon_button(tr, "zorg.sessions.toggle", Icon::ListView, if open { "Hide sessions" } else { "Sessions" }, open, true) {
            if wide {
                self.d.sessions_open = !self.d.sessions_open;
            } else {
                self.d.drawer_open = !self.d.drawer_open;
            }
        }
        let running = chat.running();
        let empty = chat.turns.is_empty() && chat.session_id.is_none();
        let nr = Rect::from_min_size(pos2(r.max.x - 28.0, r.min.y), vec2(28.0, 28.0));
        let tip = if running { "New chat (after the running generation)" } else { "New chat" };
        if self.icon_button(nr, "zorg.sessions.new", Icon::NewItem, tip, false, !empty && !running) {
            self.actions.push(Action::NewSession);
        }
        // title, and a small mark for the save state
        let x = tr.max.x + 8.0;
        let w = nr.min.x - x - 8.0;
        let title = if empty {
            "New chat".to_string()
        } else if chat.title.is_empty() {
            chat.turns.first().map_or("New chat".to_string(), |t| t.prompt.chars().take(60).collect())
        } else {
            chat.title.clone()
        };
        let (state, col) = if self.busy.session_op {
            ("Opening…".to_string(), pal.dim)
        } else if chat.saving {
            ("Saving…".to_string(), pal.dim)
        } else if let Some(e) = &chat.save_error {
            (format!("Not saved to Zorg: {e}"), pal.danger)
        } else if chat.session_id.is_some() {
            ("Saved to your Zorg sessions (also in Direct Studio on the web)".to_string(), pal.success)
        } else {
            ("Saved when you generate".to_string(), pal.faint)
        };
        let tr2 =
            kit::text_line(&p, pos2(x, r.center().y), Align2::LEFT_CENTER, &title, Tokens::semibold(12.0), if empty { pal.dim } else { pal.text }, w - 14.0);
        if !empty || self.busy.session_op {
            let dot = pos2(tr2.max.x + 8.0, r.center().y);
            p.circle_filled(dot, 3.0, col);
            let hr = Rect::from_center_size(dot, vec2(14.0, 14.0));
            self.ui.interact(hr, egui::Id::unique("zorg-save-state"), Sense::hover()).on_hover_text(state);
        }
    }

    /// A square icon button with a tooltip; whether it was clicked.
    fn icon_button(&mut self, r: Rect, id: &str, icon: Icon, tip: &str, on: bool, enabled: bool) -> bool {
        let pal = *self.pal;
        let resp = self.ui.interact(r, egui::Id::unique(("zorg-icon-btn", id)), if enabled { Sense::click() } else { Sense::hover() });
        kit::a11y(&resp, egui::Role::Button, enabled, tip);
        let p = self.ui.painter();
        let hover = resp.hovered() && enabled;
        if on || hover {
            p.rect_filled(r, 8.0, if on { alpha(pal.brand, 0.14) } else { pal.card_hover });
        }
        let fg = match (enabled, on || hover) {
            (false, _) => pal.faint,
            (true, true) => pal.brand,
            (true, false) => pal.dim,
        };
        icons::paint(p, Rect::from_center_size(r.center(), vec2(15.0, 15.0)), icon, fg);
        self.reg(id, r, tip);
        if resp.hovered() {
            resp.clone().on_hover_text(tip);
        }
        resp.clicked() && enabled
    }

    /// The session list: open, rename, delete, load more.
    fn sessions_list(&mut self, r: Rect, lists: &Lists) {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        p.rect_filled(r, 12.0, lerp(pal.bg, pal.card, 0.8));
        p.rect_stroke(r, 12.0, Stroke::new(1.0, pal.border), StrokeKind::Inside);
        // a click inside the list is not a click on the backdrop
        let _ = self.ui.interact(r, egui::Id::unique("zorg-sessions-bg"), Sense::click());
        let inner = r.shrink2(vec2(8.0, 8.0));
        let mut ui = self.ui.new_child(egui::UiBuilder::new().max_rect(inner).id_salt("zorg-sessions").layout(egui::Layout::top_down(egui::Align::Min)));
        ui.set_clip_rect(r.intersect(self.ui.clip_rect()));
        let mut cx = cx_with!(self, &mut ui);
        cx.sessions_body(lists);
    }

    fn sessions_body(&mut self, lists: &Lists) {
        let pal = *self.pal;
        let w = self.ui.available_width();
        let (hr, _) = self.ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
        let total = lists.sessions.map_or(0, |l| l.total);
        let head = if total > 0 { format!("SESSIONS · {total}") } else { "SESSIONS".to_string() };
        self.ui.painter().text(pos2(hr.min.x + 4.0, hr.center().y), Align2::LEFT_CENTER, head, Tokens::semibold(10.0), pal.faint);
        let rr = Rect::from_center_size(pos2(hr.max.x - 10.0, hr.center().y), vec2(20.0, 20.0));
        let rresp = self.ui.interact(rr, egui::Id::unique("zorg-sessions-refresh"), Sense::click());
        kit::a11y(&rresp, egui::Role::Button, !self.busy.sessions, "Refresh sessions");
        icons::paint(self.ui.painter(), rr.shrink(4.0), Icon::Reset, if rresp.hovered() { pal.brand } else { pal.dim });
        self.reg("zorg.sessions.refresh", rr, "Refresh sessions");
        if rresp.clicked() && !self.busy.sessions {
            self.actions.push(Action::LoadSessions(0));
        }
        let Some(list) = lists.sessions else {
            let (r, _) = self.ui.allocate_exact_size(vec2(w, 60.0), Sense::hover());
            if self.busy.sessions {
                kit::dots(self.ui, r.center(), pal.brand);
            } else {
                self.ui.painter().text(r.center(), Align2::CENTER_CENTER, "Couldn't load your sessions", Tokens::ui(11.0), pal.dim);
            }
            return;
        };
        if list.items.is_empty() {
            let gl = self.ui.painter().layout(
                "No sessions yet. Each chat is saved here as you generate, and in Direct Studio on the web.".into(),
                Tokens::ui(11.0),
                pal.dim,
                w - 16.0,
            );
            let (r, _) = self.ui.allocate_exact_size(vec2(w, gl.size().y + 20.0), Sense::hover());
            self.ui.painter().galley(pos2(r.min.x + 8.0, r.min.y + 10.0), gl, pal.dim);
            return;
        }
        let now = filmcraft_zorg::sessions::utc_from_millis(
            web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0)),
        );
        let current = lists.chat.session_id.clone();
        let running = lists.chat.running();
        let more = (list.items.len() as u64) < list.total;
        let ui: &mut egui::Ui = self.ui;
        egui::ScrollArea::vertical().id_salt("zorg-sessions-scroll").auto_shrink([false, false]).show(ui, |ui| {
            let mut cx = cx_with!(self, ui);
            for (n, x) in list.items.iter().enumerate() {
                let when = filmcraft_zorg::sessions::ago(&x.updated_at, now);
                cx.session_row(n, x, current.as_deref() == Some(x.id.as_str()), running, lists.media, &when);
            }
            if more {
                cx.ui.add_space(4.0);
                let label = if cx.busy.sessions { "Loading…" } else { "Load more" };
                let b = kit::ghost_button(cx.ui, &pal, vec2(w - 8.0, 28.0), label, None, !cx.busy.sessions, false);
                cx.reg("zorg.sessions.more", b.rect, "Load more");
                if b.clicked() {
                    cx.actions.push(Action::LoadSessions(list.items.len() as u64));
                }
            }
        });
    }

    fn session_row(&mut self, n: usize, x: &filmcraft_zorg::sessions::SessionSummary, on: bool, running: bool, media: &HashMap<String, String>, when: &str) {
        let pal = *self.pal;
        let w = self.ui.available_width();
        let renaming = self.d.renaming.as_ref().filter(|(id, _)| *id == x.id).map(|(_, t)| t.clone());
        let confirming = self.d.confirm_delete.as_deref() == Some(x.id.as_str());
        let h = if confirming { 104.0 } else { 54.0 };
        let (r, resp) = self.ui.allocate_exact_size(vec2(w, h), Sense::click());
        kit::a11y(&resp, egui::Role::Button, !on && !running, &x.title);
        let p = self.ui.painter().clone();
        if on || resp.hovered() {
            p.rect_filled(r, 9.0, if on { alpha(pal.brand, 0.13) } else { pal.card_hover });
        }
        if on {
            p.rect_filled(Rect::from_min_size(r.min + vec2(0.0, 10.0), vec2(3.0, 34.0)), 1.5, pal.brand);
        }
        // preview
        let pr = Rect::from_min_size(r.min + vec2(8.0, 7.0), vec2(40.0, 40.0));
        match &x.preview {
            Some((k, u)) => match media.get(u).and_then(|l| self.thumbs.get(l)) {
                Some(t) => kit::image_cover(&p, pr, 7.0, t),
                None => kit::kind_tile(&p, pr, 7.0, &pal, *k),
            },
            None => kit::kind_tile(&p, pr, 7.0, &pal, MediaKind::Video),
        }
        let tx = pr.max.x + 10.0;
        let tw = r.max.x - tx - 8.0;
        let hovered = resp.hovered() || self.ui.rect_contains_pointer(r);
        let icons_w = if hovered && renaming.is_none() && !confirming { 46.0 } else { 0.0 };
        if let Some(text) = renaming {
            self.session_rename(n, x, Rect::from_min_size(pos2(tx, r.min.y + 9.0), vec2(tw, 26.0)), text);
            return;
        }
        kit::text_line(
            &p,
            pos2(tx, r.min.y + 19.0),
            Align2::LEFT_CENTER,
            &x.title,
            Tokens::semibold(11.5),
            if on { pal.brand } else { pal.text },
            tw - icons_w,
        );
        let count = match x.generation_count {
            1 => "1 generation".to_string(),
            c => format!("{c} generations"),
        };
        let sub = if when.is_empty() { count } else { format!("{count} · {when}") };
        kit::text_line(&p, pos2(tx, r.min.y + 36.0), Align2::LEFT_CENTER, &sub, Tokens::ui(10.0), pal.faint, tw);
        self.reg(&format!("zorg.session.{n}"), Rect::from_min_size(r.min, vec2(w, 54.0)), &x.title);
        let icon_clicked = if confirming { self.session_confirm(n, x, r, tx) } else { hovered && self.session_icons(n, x, r) };
        if resp.clicked() && !icon_clicked && !on && !confirming {
            if running {
                self.actions.push(Action::Status("Wait for the running generation to finish before switching sessions".into()));
            } else {
                self.actions.push(Action::OpenSession(x.id.clone()));
            }
        }
    }

    /// Inline rename of a session: Enter saves, Escape cancels.
    fn session_rename(&mut self, n: usize, x: &filmcraft_zorg::sessions::SessionSummary, fr: Rect, mut text: String) {
        let pal = *self.pal;
        let te = egui::TextEdit::singleline(&mut text).id_salt(("zorg-rename", &x.id)).font(Tokens::ui(12.0)).desired_width(fr.width());
        let fresp = self.ui.put(fr, te);
        let fresp = crate::widgets::accessible_name(fresp, "Session title");
        self.reg(&format!("zorg.session.{n}.title"), fr, "Session title");
        if !fresp.has_focus() && !fresp.lost_focus() {
            fresp.request_focus();
        }
        let enter = fresp.lost_focus() && self.ui.input(|i| i.key_pressed(egui::Key::Enter));
        let escape = self.ui.input(|i| i.key_pressed(egui::Key::Escape));
        if escape {
            self.d.renaming = None;
        } else if enter {
            let t = text.trim().to_string();
            if !t.is_empty() && t != x.title {
                self.actions.push(Action::RenameSession(x.id.clone(), t));
            } else {
                self.d.renaming = None;
            }
        } else {
            self.d.renaming = Some((x.id.clone(), text));
        }
        self.ui.painter().text(pos2(fr.min.x, fr.max.y + 9.0), Align2::LEFT_CENTER, "Enter to save · Esc to cancel", Tokens::ui(9.5), pal.faint);
    }

    /// Rename and delete, shown on a hovered row; whether one was clicked.
    fn session_icons(&mut self, n: usize, x: &filmcraft_zorg::sessions::SessionSummary, r: Rect) -> bool {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        let mut clicked = false;
        for (i, (icon, what, id)) in [(Icon::Pen, "Rename", "rename"), (Icon::Trash, "Delete", "delete")].into_iter().enumerate() {
            let ir = Rect::from_center_size(pos2(r.max.x - 38.0 + i as f32 * 22.0, r.min.y + 19.0), vec2(20.0, 20.0));
            let iresp = self.ui.interact(ir, egui::Id::unique(("zorg-session-icon", &x.id, i)), Sense::click());
            kit::a11y(&iresp, egui::Role::Button, true, what);
            let col = match (iresp.hovered(), i) {
                (false, _) => pal.dim,
                (true, 0) => pal.brand,
                (true, _) => pal.danger,
            };
            icons::paint(&p, ir.shrink(4.0), icon, col);
            self.reg(&format!("zorg.session.{n}.{id}"), ir, what);
            if iresp.clicked() {
                clicked = true;
                if i == 0 {
                    self.d.renaming = Some((x.id.clone(), x.title.clone()));
                } else {
                    self.d.confirm_delete = Some(x.id.clone());
                }
            }
        }
        clicked
    }

    /// "Delete this session?" with Delete and Cancel; whether one was clicked.
    fn session_confirm(&mut self, n: usize, x: &filmcraft_zorg::sessions::SessionSummary, r: Rect, tx: f32) -> bool {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        // the question on its own line, the answers under it
        p.text(pos2(tx, r.min.y + 58.0), Align2::LEFT_CENTER, "Delete this session?", Tokens::ui(10.5), pal.danger);
        let mut clicked = false;
        for (i, (label, yes)) in [("Delete", true), ("Cancel", false)].into_iter().enumerate() {
            let br = Rect::from_min_size(pos2(tx + i as f32 * 66.0, r.min.y + 72.0), vec2(60.0, 22.0));
            let bresp = self.ui.interact(br, egui::Id::unique(("zorg-confirm-delete", &x.id, i)), Sense::click());
            kit::a11y(&bresp, egui::Role::Button, true, label);
            let col = if yes { pal.danger } else { pal.dim };
            p.rect_filled(br, 11.0, if bresp.hovered() { alpha(col, 0.2) } else { alpha(col, 0.08) });
            p.text(br.center(), Align2::CENTER_CENTER, label, Tokens::semibold(10.5), col);
            self.reg(&format!("zorg.session.{n}.{}", if yes { "confirmDelete" } else { "cancelDelete" }), br, label);
            if bresp.clicked() {
                clicked = true;
                self.d.confirm_delete = None;
                if yes {
                    self.actions.push(Action::DeleteSession(x.id.clone()));
                }
            }
        }
        clicked
    }

    /// Keep the model and its settings among what the chosen kind offers.
    fn fit_settings(&mut self, models: &[Model]) {
        if !models.iter().any(|m| m.id == self.d.model())
            && let Some(m) = models.first()
        {
            self.d.set_model(m.id.clone());
        }
        let m = models.iter().find(|m| m.id == self.d.model());
        let ratios = ratios_for(self.d.kind, m);
        if !ratios.is_empty() && !ratios.contains(&self.d.aspect_ratio) {
            self.d.aspect_ratio = ratios[0].clone();
        }
        if let Some(m) = m {
            if !m.resolutions.is_empty() && !m.resolutions.contains(&self.d.resolution) {
                self.d.resolution = m.resolutions[0].clone();
            }
            if !m.voices.is_empty() && !m.voices.contains(&self.d.voice) {
                self.d.voice = m.voices[0].clone();
            }
        }
        if self.d.kind == MediaKind::Video {
            let ds = durations_for(m);
            if !ds.iter().any(|d| (d - self.d.duration).abs() < 1e-6) {
                self.d.duration = ds[0];
            }
        }
        if m.is_some() {
            self.d.fit_roles(m);
        }
    }

    // ---------------------------------------------------------------- feed

    fn feed(&mut self, msgs: &[Msg]) {
        let scroll_end = std::mem::take(&mut self.d.scroll_end);
        let loading = self.busy.session_op;
        let ui: &mut egui::Ui = self.ui;
        egui::ScrollArea::vertical().id_salt("zorg-feed-scroll").stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width() - 8.0);
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            let mut cx = cx_with!(self, ui);
            if loading && msgs.is_empty() {
                let (r, _) = cx.ui.allocate_exact_size(vec2(cx.width(), 120.0), Sense::hover());
                kit::dots(cx.ui, r.center(), cx.pal.brand);
                return;
            }
            if msgs.is_empty() {
                cx.welcome();
                return;
            }
            cx.ui.add_space(6.0);
            for m in msgs {
                cx.user_msg(m);
                cx.reply(m);
            }
            cx.ui.add_space(8.0);
            if scroll_end {
                cx.ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
            }
        });
    }

    /// The empty chat: what to do, and a few ideas to start from.
    fn welcome(&mut self) {
        let pal = *self.pal;
        let w = self.width();
        let h = self.ui.available_height().max(150.0);
        let (r, _) = self.ui.allocate_exact_size(vec2(w, h), Sense::hover());
        let ideas: [&str; 3] = match self.d.kind {
            MediaKind::Image => [
                "A product shot of a ceramic mug on a sunlit kitchen table, soft shadows",
                "Flat-lay of summer skincare on wet sand, top-down, bright and airy",
                "A neon storefront on a rainy night street, cinematic reflections",
            ],
            MediaKind::Video => [
                "Slow dolly-in on a barista pouring latte art, warm morning light, steam rising",
                "Drone shot over a coastline at golden hour, waves rolling in",
                "A sneaker rotating on a pedestal, studio lights sweeping across it",
            ],
            MediaKind::Audio => [
                "Welcome back! Here are three tips to get more from your morning routine.",
                "New season, new styles. Shop the collection today.",
                "In this video, we'll show you how it's made, step by step.",
            ],
        };
        // a short feed (the docked panel) gets the compact version, so nothing is cut off
        let compact = r.height() < 400.0;
        let (row_h, gap) = if compact { (32.0, 6.0) } else { (38.0, 8.0) };
        let head = if compact { 44.0 } else { 140.0 };
        let block = head + 3.0 * (row_h + gap);
        let y0 = r.min.y + ((r.height() - block) / 2.0).max(8.0);
        let p = self.ui.painter().clone();
        let title = match self.d.kind {
            MediaKind::Image => "What should we picture?",
            MediaKind::Video => "What's the shot?",
            MediaKind::Audio => "What should the voice say?",
        };
        if compact {
            p.text(pos2(r.center().x, y0 + 10.0), Align2::CENTER_CENTER, title, Tokens::semibold(14.5), pal.text);
            p.text(pos2(r.center().x, y0 + 30.0), Align2::CENTER_CENTER, "Try one of these, or write your own below", Tokens::ui(11.0), pal.dim);
        } else {
            let c = pos2(r.center().x, y0 + 30.0);
            for (rad, a) in [(48.0, 0.03), (38.0, 0.05), (30.0, 0.08)] {
                p.circle_filled(c, rad, alpha(lerp(pal.brand, pal.brand2, 0.4), a));
            }
            kit::logo(&p, c, 21.0);
            p.text(pos2(r.center().x, y0 + 78.0), Align2::CENTER_CENTER, title, Tokens::semibold(17.0), pal.text);
            let mut job = egui::text::LayoutJob::simple(
                "Describe it below, attach references with + or drop media from the Project panel. Your creations land here and in the Direct Studio bin."
                    .into(),
                Tokens::ui(11.5),
                pal.dim,
                (w - 40.0).clamp(160.0, 380.0),
            );
            job.halign = egui::Align::Center;
            p.galley(pos2(r.center().x, y0 + 94.0), p.layout_job(job), pal.dim);
        }
        let cw = (w - 16.0).min(440.0);
        for (i, idea) in ideas.iter().enumerate() {
            let ir = Rect::from_min_size(pos2(r.center().x - cw / 2.0, y0 + head + i as f32 * (row_h + gap)), vec2(cw, row_h));
            let resp = self.ui.interact(ir, egui::Id::unique(("zorg-idea", i)), Sense::click());
            kit::a11y(&resp, egui::Role::Button, true, idea);
            p.rect_filled(ir, 10.0, if resp.hovered() { pal.card_hover } else { pal.card });
            p.rect_stroke(ir, 10.0, Stroke::new(1.0, if resp.hovered() { alpha(pal.brand, 0.6) } else { pal.border }), StrokeKind::Inside);
            icons::paint(&p, Rect::from_center_size(pos2(ir.min.x + 16.0, ir.center().y), vec2(11.0, 11.0)), Icon::Sparkle, pal.brand);
            kit::text_line(&p, pos2(ir.min.x + 30.0, ir.center().y), Align2::LEFT_CENTER, idea, Tokens::ui(11.5), pal.text, ir.width() - 40.0);
            self.reg(&format!("zorg.idea.{i}"), ir, idea);
            if resp.hovered() {
                self.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                self.d.prompt = idea.to_string();
            }
        }
    }

    /// Your request: the prompt in a bubble on the right, its references, and the settings.
    fn user_msg(&mut self, m: &Msg) {
        let pal = *self.pal;
        let t = &m.turn;
        let w = self.width();
        let maxw = (w * 0.82).min(560.0);
        let p = self.ui.painter().clone();
        let galley = p.layout(t.prompt.trim().to_string(), Tokens::ui(13.0), pal.text, maxw - 28.0);
        let thumb = 40.0;
        let refs_w = t.refs.len() as f32 * (thumb + 6.0);
        let refs_h = if t.refs.is_empty() { 0.0 } else { thumb + 8.0 };
        let bw = (galley.size().x.max(refs_w) + 28.0).min(maxw);
        let bh = galley.size().y + 20.0 + refs_h;
        let (r, _) = self.ui.allocate_exact_size(vec2(w, bh + 20.0), Sense::hover());
        let b = Rect::from_min_size(pos2(r.max.x - bw, r.min.y), vec2(bw, bh));
        let corners = CornerRadius { nw: 14, ne: 14, sw: 14, se: 4 };
        p.rect_filled(b, corners, alpha(pal.brand, if pal.light { 0.10 } else { 0.14 }));
        p.rect_stroke(b, corners, Stroke::new(1.0, alpha(pal.brand, 0.35)), StrokeKind::Inside);
        let text_h = galley.size().y;
        p.galley(pos2(b.min.x + 14.0, b.min.y + 10.0), galley, pal.text);
        let tags = filmcraft_zorg::reference_tag_list(t.refs.iter().map(|r| (r.kind.unwrap_or(MediaKind::Image), r.role)));
        for (i, rf) in t.refs.iter().enumerate() {
            let kind = rf.kind.unwrap_or(MediaKind::Image);
            let tr = Rect::from_min_size(pos2(b.min.x + 14.0 + i as f32 * (thumb + 6.0), b.min.y + 10.0 + text_h + 8.0), vec2(thumb, thumb));
            match m.ref_locals.get(i).cloned().flatten().and_then(|l| self.thumbs.get(&l)) {
                Some(tx) => kit::image_cover(&p, tr, 6.0, tx),
                None => kit::kind_tile(&p, tr, 6.0, &pal, kind),
            }
            let label = match (tags.get(i).cloned().flatten(), rf.role) {
                (Some(tag), _) => tag,
                (None, ReferenceRole::FirstFrame) => "FIRST".into(),
                (None, _) => "LAST".into(),
            };
            let edge = if rf.role == ReferenceRole::Reference { pal.kind(kind) } else { pal.amber };
            p.rect_stroke(tr, 6.0, Stroke::new(1.0, alpha(edge, 0.9)), StrokeKind::Inside);
            let resp = self.ui.interact(tr, egui::Id::unique(("zorg-msg-ref", &t.id, i)), Sense::hover());
            resp.on_hover_text(format!("{label}: {}", rf.name));
        }
        let meta = if t.settings.is_empty() { format!("{} · {}", t.kind().label(), m.model) } else { t.settings.clone() };
        kit::text_line(&p, pos2(b.max.x - 2.0, b.max.y + 10.0), Align2::RIGHT_CENTER, &meta, Tokens::ui(10.0), pal.faint, maxw);
    }

    /// Zorg's reply: progress while it works, the result (or what went wrong) when done.
    fn reply(&mut self, m: &Msg) {
        let pal = *self.pal;
        let t = &m.turn;
        let w = self.width();
        let x = 36.0;
        let cw = (w - x - 8.0).min(MEDIA_W);
        let tex = m.local.as_ref().and_then(|p| self.thumbs.get(p)).cloned();
        let aspect = t.aspect.as_deref().and_then(ratio_of);
        let done = t.status == TurnStatus::Done && !m.running;
        // the media's size: its own shape when it is here, else the one asked for
        let (mw, mh) = match t.kind() {
            MediaKind::Audio => (cw, 72.0),
            _ => {
                let a = tex.as_ref().map(|tx| tx.size_vec2()).filter(|s| s.y > 0.0).map(|s| s.x / s.y).or(aspect).unwrap_or(16.0 / 9.0);
                let h = (cw / a).min(MEDIA_MAX_H);
                ((h * a).min(cw), h)
            }
        };
        let failed = t.status == TurnStatus::Failed && !m.running;
        let error = t.error.clone().unwrap_or_else(|| "The generation failed".into());
        let body_h = if failed {
            let gl = self.ui.painter().layout(error.clone(), Tokens::ui(11.5), pal.danger, cw - 28.0);
            gl.size().y + 66.0
        } else if done {
            mh + 8.0 + self.action_rows(m, cw) as f32 * 30.0
        } else {
            mh
        };
        let (r, _) = self.ui.allocate_exact_size(vec2(w, 24.0 + body_h + 16.0), Sense::hover());
        let p = self.ui.painter().clone();
        kit::logo(&p, pos2(r.min.x + 13.0, r.min.y + 12.0), 12.0);
        let name_r = kit::text_line(&p, pos2(r.min.x + x, r.min.y + 12.0), Align2::LEFT_CENTER, "Zorg", Tokens::semibold(12.5), pal.text, 60.0);
        let mut sub = match t.refs.len() {
            0 => m.model.clone(),
            1 => format!("{} · 1 reference", m.model),
            n => format!("{} · {n} references", m.model),
        };
        if let Some(c) = t.credits {
            sub.push_str(&format!(" · {c} credit{}", if (c - 1.0).abs() < f64::EPSILON { "" } else { "s" }));
        }
        kit::text_line(&p, pos2(name_r.max.x + 8.0, r.min.y + 12.0), Align2::LEFT_CENTER, &sub, Tokens::ui(10.5), pal.faint, w - x - 80.0);
        let top = r.min.y + 24.0;
        let mr = Rect::from_min_size(pos2(r.min.x + x, top), vec2(mw, mh));
        if failed {
            self.failed(m, Rect::from_min_size(pos2(r.min.x + x, top), vec2(cw, body_h)), &error);
        } else if !done {
            let status = if m.status.is_empty() { "Working…" } else { m.status.as_str() };
            self.working(m, mr, status);
        } else {
            self.media(m, mr, tex.as_ref());
            self.result_actions(m, pos2(r.min.x + x, mr.max.y + 8.0), cw);
        }
    }

    /// A placeholder of the size asked for, shimmering, with the status and Cancel.
    fn working(&mut self, m: &Msg, mr: Rect, status: &str) {
        let pal = *self.pal;
        let kind = m.turn.kind();
        let p = self.ui.painter().clone();
        let t = self.ui.input(|i| i.time) as f32;
        let k = ((t * 1.6).sin() + 1.0) / 2.0;
        kit::gradient_rect(&p, mr, 14.0, lerp(pal.card, pal.brand, 0.06 + 0.06 * k), lerp(pal.card, pal.brand2, 0.12 - 0.06 * k));
        p.rect_stroke(mr, 14.0, Stroke::new(1.0, alpha(lerp(pal.brand, pal.brand2, k), 0.5)), StrokeKind::Inside);
        let band_w = mr.width() * 0.3;
        let bx = mr.min.x - band_w + (t * 0.45).fract() * (mr.width() + band_w);
        let band = Rect::from_min_max(pos2(bx.max(mr.min.x), mr.min.y), pos2((bx + band_w).min(mr.max.x), mr.max.y));
        if band.width() > 1.0 {
            p.rect_filled(band, 14.0, alpha(egui::Color32::WHITE, 0.035));
        }
        let c = mr.center();
        icons::paint(&p, Rect::from_center_size(pos2(c.x, c.y - 16.0), vec2(20.0, 20.0)), kit::kind_icon(kind), alpha(pal.kind(kind), 0.9));
        kit::dots(self.ui, pos2(c.x, c.y + 8.0), pal.brand);
        let status = if m.adding { "Adding to the Direct Studio bin…" } else { status };
        kit::text_line(&p, pos2(c.x, c.y + 28.0), Align2::CENTER_CENTER, status, Tokens::ui(11.0), pal.dim, mr.width() - 24.0);
        if let Some((d, tot)) = m.bytes.filter(|(_, t)| *t > 0) {
            let bar = Rect::from_min_size(pos2(mr.min.x + 14.0, mr.max.y - 14.0), vec2(mr.width() - 28.0, 4.0));
            kit::progress_bar(&p, bar, &pal, d as f32 / tot as f32);
        }
        if let Some(job) = m.job {
            let cr = Rect::from_min_size(pos2(mr.max.x - 66.0, mr.min.y + 8.0), vec2(58.0, 22.0));
            let resp = self.ui.interact(cr, egui::Id::unique(("zorg-cancel", job)), Sense::click());
            kit::a11y(&resp, egui::Role::Button, true, "Cancel");
            p.rect_filled(cr, 11.0, alpha(egui::Color32::BLACK, if resp.hovered() { 0.45 } else { 0.25 }));
            p.text(cr.center(), Align2::CENTER_CENTER, "Cancel", Tokens::semibold(10.5), if resp.hovered() { pal.danger } else { pal.text });
            self.reg(&format!("zorg.turn.{}.cancel", m.turn.id), cr, "Cancel");
            if resp.clicked() {
                self.actions.push(Action::CancelJob(job));
            }
        }
        self.ui.ctx().request_repaint();
    }

    fn failed(&mut self, m: &Msg, r: Rect, e: &str) {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        let corners = CornerRadius { nw: 4, ne: 14, sw: 14, se: 14 };
        p.rect_filled(r, corners, alpha(pal.danger, 0.08));
        p.rect_stroke(r, corners, Stroke::new(1.0, alpha(pal.danger, 0.4)), StrokeKind::Inside);
        icons::paint(&p, Rect::from_center_size(pos2(r.min.x + 20.0, r.min.y + 20.0), vec2(13.0, 13.0)), Icon::Info, pal.danger);
        let what = if e == "cancelled" { "Cancelled" } else { "This one didn't work" };
        p.text(pos2(r.min.x + 34.0, r.min.y + 20.0), Align2::LEFT_CENTER, what, Tokens::semibold(12.5), pal.text);
        let gl = p.layout(e.to_string(), Tokens::ui(11.5), pal.danger, r.width() - 28.0);
        p.galley(pos2(r.min.x + 14.0, r.min.y + 34.0), gl, pal.danger);
        let br = Rect::from_min_size(pos2(r.min.x + 14.0, r.max.y - 30.0), vec2(118.0, 22.0));
        let resp = self.ui.interact(br, egui::Id::unique(("zorg-retry", &m.turn.id)), Sense::click());
        kit::a11y(&resp, egui::Role::Button, true, "Edit and retry");
        let fg = if resp.hovered() { pal.brand } else { pal.text };
        icons::paint(&p, Rect::from_center_size(pos2(br.min.x + 8.0, br.center().y), vec2(11.0, 11.0)), Icon::Reset, fg);
        p.text(pos2(br.min.x + 20.0, br.center().y), Align2::LEFT_CENTER, "Edit and retry", Tokens::semibold(11.0), fg);
        self.reg(&format!("zorg.turn.{}.retry", m.turn.id), br, "Edit and retry");
        if resp.clicked() {
            self.actions.push(Action::Reuse(m.turn.id.clone()));
        }
    }

    /// The finished media: the picture (a video scrubs under the pointer), or a voice strip.
    /// A click plays it in the Source monitor (importing it into the bin first if needed).
    fn media(&mut self, m: &Msg, mr: Rect, tex: Option<&egui::TextureHandle>) {
        let pal = *self.pal;
        let kind = m.turn.kind();
        let resp = self.ui.interact(mr, egui::Id::unique(("zorg-media", &m.turn.id)), Sense::click());
        kit::a11y(&resp, egui::Role::Button, true, "Play in the Source monitor");
        let p = self.ui.painter().clone();
        let corners = CornerRadius { nw: 4, ne: 14, sw: 14, se: 14 };
        if kind == MediaKind::Audio {
            p.rect_filled(mr, corners, lerp(pal.card, pal.amber, 0.08));
            p.rect_stroke(mr, corners, Stroke::new(1.0, alpha(pal.amber, if resp.hovered() { 0.8 } else { 0.35 })), StrokeKind::Inside);
            let c = pos2(mr.min.x + 36.0, mr.center().y);
            p.circle_filled(c, 18.0, pal.amber);
            icons::paint(&p, Rect::from_center_size(c, vec2(14.0, 14.0)), Icon::Play, pal.on_brand);
            // a decorative waveform, the same for the same turn
            let n = ((mr.width() - 90.0) / 5.0).max(4.0) as usize;
            let mut seed = m.turn.id.bytes().fold(0x9E37_79B9_7F4A_7C15u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)) | 1;
            for i in 0..n {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let h = 8.0 + (seed % 100) as f32 / 100.0 * (mr.height() - 30.0) * (0.4 + 0.6 * ((i as f32 / n as f32) * 3.1).sin().abs());
                let x = mr.min.x + 68.0 + i as f32 * 5.0;
                p.rect_filled(Rect::from_center_size(pos2(x, mr.center().y), vec2(3.0, h)), 1.5, alpha(pal.amber, 0.75));
            }
        } else {
            let (scrubbed, at) = match &m.local {
                Some(path) if kind == MediaKind::Video && resp.hovered() => self.scrub_frame(path, mr),
                _ => (None, None),
            };
            match scrubbed.as_ref().or(tex) {
                Some(t) => image_cover_corners(&p, mr, corners, t),
                None => {
                    p.rect_filled(mr, corners, pal.well);
                    kit::dots(self.ui, mr.center(), pal.brand);
                }
            }
            p.rect_stroke(mr, corners, Stroke::new(1.0, if resp.hovered() { alpha(pal.brand, 0.8) } else { alpha(pal.border, 0.8) }), StrokeKind::Inside);
            match at {
                Some(f) => scrub_line(&p, mr, f, &pal),
                None if kind == MediaKind::Video => {
                    p.circle_filled(mr.center(), 22.0, alpha(egui::Color32::BLACK, 0.45));
                    icons::paint(&p, Rect::from_center_size(mr.center() + vec2(1.5, 0.0), vec2(18.0, 18.0)), Icon::Play, egui::Color32::WHITE);
                }
                None => {}
            }
            kit::badge(
                &p,
                pos2(mr.min.x + 8.0, mr.max.y - 8.0),
                Align2::LEFT_BOTTOM,
                &kind.label().to_uppercase(),
                egui::Color32::WHITE,
                alpha(egui::Color32::BLACK, 0.55),
            );
        }
        self.reg(&format!("zorg.turn.{}.preview", m.turn.id), mr, "Play in the Source monitor");
        if resp.hovered() {
            self.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            self.actions.push(play_action(m));
        }
    }

    /// The actions under a result: label, icon, enabled, what it does, automation id.
    fn result_pills(&self, m: &Msg) -> Vec<(&'static str, Icon, bool, Action, String)> {
        let id = &m.turn.id;
        let place = match m.item {
            Some(item) => Action::Place(item),
            None => Action::ImportTurn(id.clone(), "place"),
        };
        let mut pills = vec![
            ("Add to timeline", Icon::Plus, self.busy.has_seq, place, format!("zorg.turn.{id}.place")),
            ("Play", Icon::Play, true, play_action(m), format!("zorg.turn.{id}.play")),
        ];
        if m.turn.kind() != MediaKind::Audio {
            pills.push(("Use as reference", Icon::Link, true, Action::UseAsRef(id.clone()), format!("zorg.turn.{id}.useRef")));
        }
        pills.push(("Reuse prompt", Icon::Reset, true, Action::Reuse(id.clone()), format!("zorg.turn.{id}.reuse")));
        pills
    }

    fn pill_width(&self, label: &str) -> f32 {
        self.ui.painter().layout_no_wrap(label.to_string(), Tokens::semibold(10.5), self.pal.text).size().x + 30.0
    }

    /// Where each action goes in rows `cw` wide: (x offset, row).
    fn pill_layout(&self, m: &Msg, cw: f32) -> Vec<(f32, usize)> {
        let (mut x, mut row) = (0.0f32, 0usize);
        self.result_pills(m)
            .iter()
            .map(|(label, ..)| {
                let bw = self.pill_width(label);
                if x > 0.0 && x + bw > cw {
                    x = 0.0;
                    row += 1;
                }
                let at = (x, row);
                x += bw + 6.0;
                at
            })
            .collect()
    }

    fn action_rows(&self, m: &Msg, cw: f32) -> usize {
        self.pill_layout(m, cw).last().map_or(0, |(_, r)| r + 1)
    }

    /// Under a result: add it to the timeline, play it, use it as a reference, reuse the prompt
    /// (wrapping onto more rows in a narrow panel).
    fn result_actions(&mut self, m: &Msg, at: egui::Pos2, cw: f32) {
        let pal = *self.pal;
        let layout = self.pill_layout(m, cw);
        for ((label, icon, ok, action, id), (dx, row)) in self.result_pills(m).into_iter().zip(layout) {
            let bw = self.pill_width(label);
            let br = Rect::from_min_size(pos2(at.x + dx, at.y + row as f32 * 30.0), vec2(bw, 24.0));
            let resp = self.ui.interact(br, egui::Id::unique(("zorg-act", &id)), if ok { Sense::click() } else { Sense::hover() });
            kit::a11y(&resp, egui::Role::Button, ok, label);
            let p = self.ui.painter();
            let hover = resp.hovered() && ok;
            p.rect_filled(br, 12.0, if hover { alpha(pal.brand, 0.14) } else { pal.card });
            p.rect_stroke(br, 12.0, Stroke::new(1.0, if hover { alpha(pal.brand, 0.7) } else { pal.border }), StrokeKind::Inside);
            let fg = if !ok {
                pal.faint
            } else if hover {
                pal.brand
            } else {
                pal.text
            };
            icons::paint(p, Rect::from_center_size(pos2(br.min.x + 13.0, br.center().y), vec2(10.0, 10.0)), icon, fg);
            p.text(pos2(br.min.x + 22.0, br.center().y), Align2::LEFT_CENTER, label, Tokens::semibold(10.5), fg);
            self.reg(&id, br, label);
            if hover {
                self.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if !ok && resp.hovered() {
                resp.on_hover_text("Open a sequence first");
            } else if resp.clicked() && ok {
                self.actions.push(action);
            }
        }
    }

    /// While the pointer is over a video thumbnail at `r`: the frame under it (asked for now,
    /// decoded for the next frame) and where along the clip that is (0..1), for [`scrub_line`].
    pub(super) fn scrub_frame(&mut self, path: &str, r: Rect) -> (Option<egui::TextureHandle>, Option<f32>) {
        let Some(x) = self.ui.input(|i| i.pointer.hover_pos()).map(|p| p.x) else { return (None, None) };
        let f = ((x - r.min.x) / r.width().max(1.0)).clamp(0.0, 0.999);
        let slot = (f * f32::from(SCRUB)) as u8;
        self.d.scrub = Some((path.to_string(), slot));
        self.ui.ctx().request_repaint();
        (self.scrub.get(&format!("{path}#{slot}")).cloned(), Some(f))
    }

    // ---------------------------------------------------------------- composer

    /// The composer card: references, the prompt, the toolbar; its height.
    fn composer(&mut self, models: &[Model], model: Option<&Model>, error: Option<&str>) -> f32 {
        let pal = *self.pal;
        let top = self.ui.cursor().min.y;
        let w = self.width();
        let bg = self.ui.painter().add(egui::Shape::Noop);
        let inner = Rect::from_min_size(pos2(self.ui.cursor().min.x + 10.0, top + 8.0), vec2(w - 20.0, 2000.0));
        let mut cui = self.ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
        cui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        let (focus, problem) = {
            let mut cx = cx_with!(self, &mut cui);
            let problem = cx.composer_refs(model);
            let focus = cx.prompt_box(model, problem.is_none());
            cx.toolbar(models, model, problem.is_none(), error);
            (focus, problem)
        };
        let used = cui.min_rect();
        let card = Rect::from_min_max(pos2(self.ui.cursor().min.x, top), pos2(self.ui.cursor().min.x + w, used.max.y + 8.0));
        let enhancing = self.busy.enhance.is_some();
        let stroke = if enhancing {
            let t = self.ui.input(|i| i.time) as f32;
            Stroke::new(1.8, lerp(pal.brand, pal.brand2, ((t * 2.0).sin() + 1.0) / 2.0))
        } else if problem.is_some() {
            Stroke::new(1.2, alpha(pal.danger, 0.7))
        } else if focus {
            Stroke::new(1.5, alpha(pal.brand, 0.9))
        } else {
            Stroke::new(1.0, pal.border)
        };
        self.ui.painter().set(bg, egui::Shape::rect_filled(card, 16.0, pal.card));
        self.ui.painter().rect_stroke(card, 16.0, stroke, StrokeKind::Inside);
        self.ui.allocate_rect(card, Sense::hover());
        card.max.y - top + 2.0
    }

    /// The attached references, small, with their tags or frame roles; what's wrong for the model.
    fn composer_refs(&mut self, model: Option<&Model>) -> Option<String> {
        if self.d.kind == MediaKind::Audio {
            return None;
        }
        let pal = *self.pal;
        let problem = self
            .d
            .refs_problem(model)
            .or_else(|| (!self.d.refs.is_empty() && model.is_some_and(|m| !m.takes_references())).then(|| "This model takes no references".to_string()));
        if self.d.refs.is_empty() {
            return problem;
        }
        let refs = self.d.refs.clone();
        let tags = filmcraft_zorg::reference_tag_list(refs.iter().map(|r| (r.kind(), r.role)));
        let w = self.width();
        let per_row = ((w + 8.0) / (TILE + 8.0)).floor().max(1.0) as usize;
        let row_h = TILE;
        let rows = refs.len().div_ceil(per_row);
        let (area, _) = self.ui.allocate_exact_size(vec2(w, rows as f32 * (row_h + 6.0) - 6.0), Sense::hover());
        let mut edit = None;
        for (n, r) in refs.iter().enumerate() {
            let (c, row) = (n % per_row, n / per_row);
            let tr = Rect::from_min_size(pos2(area.min.x + (TILE + 8.0) * c as f32, area.min.y + (row_h + 6.0) * row as f32), vec2(TILE, TILE));
            let tag = tags.get(n).cloned().flatten();
            edit = self.small_ref(n, r, tag, tr).or(edit);
        }
        if let Some(e) = edit {
            self.d.apply_ref_edit(e);
        }
        if let Some(e) = &problem {
            let (r, _) = self.ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
            let p = self.ui.painter();
            icons::paint(p, Rect::from_center_size(pos2(r.min.x + 6.0, r.center().y), vec2(11.0, 11.0)), Icon::Info, pal.danger);
            kit::text_line(p, pos2(r.min.x + 16.0, r.center().y), Align2::LEFT_CENTER, e, Tokens::ui(10.5), pal.danger, w - 18.0);
        }
        problem
    }

    /// One reference in the composer: picture, tag (or FIRST / LAST) badge, remove. A click puts
    /// its tag in the prompt.
    fn small_ref(&mut self, n: usize, r: &RefDraft, tag: Option<String>, tr: Rect) -> Option<RefEdit> {
        let pal = *self.pal;
        let kind = r.kind();
        let resp = self.ui.interact(tr, egui::Id::unique(("zorg-ref", n)), Sense::click());
        let label = format!("{}: {}", role_label(r.role, tag.as_deref()), r.name);
        kit::a11y(&resp, egui::Role::Button, true, &label);
        let p = self.ui.painter().clone();
        let (scrubbed, at) = match &r.thumb {
            Some(t) if kind == MediaKind::Video && resp.hovered() => self.scrub_frame(t, tr),
            _ => (None, None),
        };
        match scrubbed.or_else(|| r.thumb.as_ref().and_then(|t| self.thumbs.get(t).cloned())) {
            Some(t) => kit::image_cover(&p, tr, 8.0, &t),
            None => kit::kind_tile(&p, tr, 8.0, &pal, kind),
        }
        if let Some(f) = at {
            scrub_line(&p, tr, f, &pal);
        }
        let edge = if r.role == ReferenceRole::Reference { pal.kind(kind) } else { pal.amber };
        p.rect_stroke(tr, 8.0, Stroke::new(if resp.hovered() { 2.0 } else { 1.2 }, alpha(edge, 0.9)), StrokeKind::Inside);
        let badge = match (&tag, r.role) {
            (Some(t), _) => t.clone(),
            (None, ReferenceRole::FirstFrame) => "FIRST".into(),
            (None, _) => "LAST".into(),
        };
        kit::badge(
            &p,
            pos2(tr.min.x + 3.0, tr.max.y - 3.0),
            Align2::LEFT_BOTTOM,
            &badge,
            egui::Color32::WHITE,
            alpha(lerp(edge, egui::Color32::BLACK, 0.4), 0.92),
        );
        let xr = Rect::from_center_size(pos2(tr.max.x - 9.0, tr.min.y + 9.0), vec2(16.0, 16.0));
        let xresp = self.ui.interact(xr, egui::Id::unique(("zorg-ref-x", n)), Sense::click());
        let remove = format!("Remove {}", r.name);
        kit::a11y(&xresp, egui::Role::Button, true, &remove);
        if resp.hovered() || xresp.hovered() {
            p.circle_filled(xr.center(), 8.0, alpha(egui::Color32::BLACK, if xresp.hovered() { 0.85 } else { 0.6 }));
            icons::paint(&p, xr.shrink(4.5), Icon::Close, egui::Color32::WHITE);
        }
        self.reg(&format!("zorg.ref.{n}.remove"), xr, &remove);
        self.reg(&format!("zorg.ref.{n}"), tr, &label);
        let edit = if xresp.clicked() {
            Some(RefEdit::Remove(n))
        } else if resp.clicked() {
            tag.clone().map(RefEdit::Tag)
        } else {
            None
        };
        if resp.hovered() && !xresp.hovered() {
            resp.on_hover_text(match &tag {
                Some(t) => format!("{} — click to put {t} in the prompt", r.name),
                None => format!("{} — the video starts or ends on this picture", r.name),
            });
        }
        edit
    }

    /// The prompt: grows with its text; Enter sends. Whether it has the keyboard focus.
    fn prompt_box(&mut self, model: Option<&Model>, refs_ok: bool) -> bool {
        let pal = *self.pal;
        let enhancing = self.busy.enhance.is_some();
        let hint = match self.d.kind {
            MediaKind::Image => "Describe the image (@image1 for a reference)",
            MediaKind::Video => "Describe the shot (@image1, @video1 for references)",
            MediaKind::Audio => "What should the voice say?",
        };
        let what = if self.d.kind == MediaKind::Audio { "Script" } else { "Prompt" };
        let w = self.width();
        let mut resp = None;
        egui::ScrollArea::vertical().id_salt("zorg-prompt-scroll").max_height(150.0).auto_shrink([false, true]).show(self.ui, |ui| {
            let te = egui::TextEdit::multiline(&mut self.d.prompt)
                .id_salt("zorg-prompt")
                .frame(egui::Frame::NONE)
                .hint_text(egui::RichText::new(hint).color(pal.faint))
                .font(Tokens::ui(13.5))
                .text_color(pal.text)
                .desired_width(w - 8.0)
                .desired_rows(2)
                .margin(egui::Margin::symmetric(2, 2))
                .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter))
                .interactive(!enhancing);
            resp = Some(crate::widgets::accessible_name(ui.add(te), what));
        });
        let Some(r) = resp else { return false };
        self.reg("zorg.prompt", r.rect.intersect(self.ui.clip_rect()), what);
        let focus = r.has_focus() || r.lost_focus();
        let enter = (r.has_focus() || r.lost_focus()) && self.ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
        if enter && self.ready(model, refs_ok) {
            self.actions.push(Action::Generate);
        }
        focus
    }

    fn ready(&self, model: Option<&Model>, refs_ok: bool) -> bool {
        !self.d.prompt.trim().is_empty() && self.busy.enhance.is_none() && model.is_some() && refs_ok
    }

    /// One row under the prompt: attach, kind, model and the settings (one chip each when they
    /// fit, else a single Settings chip), with Enhance and Send on the right.
    fn toolbar(&mut self, models: &[Model], model: Option<&Model>, refs_ok: bool, error: Option<&str>) {
        let w = self.width();
        let narrow = w < 520.0;
        let audio = self.d.kind == MediaKind::Audio;
        let send_w = 32.0;
        let enh_w = match (audio, narrow) {
            (true, _) => 0.0,
            (false, true) => 32.0,
            (false, false) => 96.0,
        };
        let right = send_w + if enh_w > 0.0 { enh_w + 6.0 } else { 0.0 } + 8.0;
        let all = self.chips(model, error.filter(|_| models.is_empty()));
        let (model_chip, settings) = all.split_first().map_or((None, &[][..]), |(m, rest)| (Some(m), rest));
        let painter = self.ui.painter().clone();
        let kind_w = if narrow { 3.0 * 28.0 + 4.0 } else { 3.0 * 28.0 + 4.0 + kind_label_w(self.d.kind) };
        let attach_w = 30.0;
        // what's left between kind and Enhance, for the model and the settings
        let room = w - right - attach_w - kind_w - 18.0;
        let model_full = model_chip.map_or(0.0, |c| chip_width(&painter, c));
        let each: Vec<f32> = settings.iter().map(|c| chip_width(&painter, c)).collect();
        let all_w = model_full + each.iter().map(|x| x + 6.0).sum::<f32>();
        let folded = !settings.is_empty() && all_w > room;
        let mut summary = folded.then(|| self.settings_summary(settings));
        // the model comes first; the settings chip shrinks to its icon when space is short
        let summary_full = summary.as_ref().map_or(0.0, |c| chip_width(&painter, c).min(170.0));
        let summary_w = if summary.is_some() && model_full.min(150.0) + 6.0 + summary_full > room {
            if let Some(c) = summary.as_mut() {
                c.label.clear();
            }
            38.0
        } else {
            summary_full
        };
        let model_w = if folded { model_full.min((room - summary_w - 6.0).max(70.0)) } else { model_full };
        let (area, _) = self.ui.allocate_exact_size(vec2(w, CHIP_H), Sense::hover());
        let mut x = area.min.x;
        let mut next = |cw: f32| {
            let r = Rect::from_min_size(pos2(x, area.min.y), vec2(cw, CHIP_H));
            x += cw + 6.0;
            r
        };
        let mut anchors: HashMap<Menu, Rect> = HashMap::new();
        let ar = next(attach_w);
        self.attach_button(ar);
        anchors.insert(Menu::Attach, ar);
        self.kind_switch(next(kind_w), narrow);
        if let Some(c) = model_chip {
            let r = next(model_w);
            anchors.insert(Menu::Model, r);
            self.chip(c, r);
        }
        match &summary {
            Some(c) => {
                let r = next(summary_w);
                anchors.insert(Menu::Settings, r);
                self.chip(c, r);
            }
            None => {
                for (c, cw) in settings.iter().zip(&each) {
                    let r = next(*cw);
                    if let Some(m) = c.menu {
                        anchors.insert(m, r);
                    }
                    self.chip(c, r);
                }
            }
        }
        // Enhance and Send on the right
        let sr = Rect::from_center_size(pos2(area.max.x - send_w / 2.0, area.center().y), vec2(send_w, send_w));
        self.send_button(sr, self.ready(model, refs_ok));
        if enh_w > 0.0 {
            let er = Rect::from_min_size(pos2(sr.min.x - 6.0 - enh_w, area.min.y), vec2(enh_w, CHIP_H));
            self.enhance_button(er, narrow);
        }
        // the open menu, above its control
        if let Some(m) = self.d.menu
            && let Some(anchor) = anchors.get(&m).copied()
        {
            self.menu_popup(m, anchor, models, model, error);
        }
    }

    /// The folded settings: their values in one chip ("16:9 · 720p · 5s").
    fn settings_summary(&self, settings: &[Chip]) -> Chip {
        let parts: Vec<&str> = settings.iter().filter(|c| c.toggle.is_none() && c.id != "zorg.imageMode").map(|c| c.label.as_str()).collect();
        Chip {
            id: "zorg.settings",
            label: if parts.is_empty() { "Settings".into() } else { parts.join(" · ") },
            icon: Some(Icon::Adjust),
            aspect: None,
            menu: Some(Menu::Settings),
            toggle: None,
            tip: Some("Settings: aspect ratio, resolution, duration, sound, voice…".into()),
        }
    }

    fn chips(&self, m: Option<&Model>, error: Option<&str>) -> Vec<Chip> {
        let d = &self.d;
        let none = match (self.busy.models, error) {
            (true, _) => "Loading models…",
            (false, Some(_)) => "Models unavailable",
            (false, None) => "Choose a model",
        };
        let mut out = vec![Chip {
            id: "zorg.model",
            // the chip shows the model, not its maker ("Black Forest Labs: FLUX 3" → "FLUX 3")
            label: m.map_or_else(|| none.to_string(), |m| short_model_name(&m.name).to_string()),
            icon: Some(Icon::Sparkle),
            aspect: None,
            menu: Some(Menu::Model),
            toggle: None,
            tip: m.map(|m| format!("Model: {}", m.name)),
        }];
        let ratios = ratios_for(d.kind, m);
        if !ratios.is_empty() {
            out.push(Chip {
                id: "zorg.aspectRatio",
                label: d.aspect_ratio.clone(),
                icon: None,
                aspect: Some(d.aspect_ratio.clone()),
                menu: Some(Menu::Ratio),
                toggle: None,
                tip: None,
            });
        }
        if d.kind != MediaKind::Audio && m.is_some_and(|m| m.resolutions.len() > 1) {
            out.push(Chip {
                id: "zorg.resolution",
                label: d.resolution.clone(),
                icon: None,
                aspect: None,
                menu: Some(Menu::Resolution),
                toggle: None,
                tip: None,
            });
        }
        if d.kind == MediaKind::Video && m.is_some_and(|m| !m.frames.is_empty() && m.reference_kinds.contains(&MediaKind::Image)) {
            let (label, icon) = if d.frames_mode { ("First → last frame", Icon::Film) } else { ("References", Icon::Link) };
            out.push(Chip { id: "zorg.imageMode", label: label.into(), icon: Some(icon), aspect: None, menu: Some(Menu::ImageMode), toggle: None, tip: None });
        }
        if d.kind == MediaKind::Video {
            out.push(Chip {
                id: "zorg.duration",
                label: secs(d.duration),
                icon: Some(Icon::Stopwatch),
                aspect: None,
                menu: Some(Menu::Duration),
                toggle: None,
                tip: None,
            });
            if m.is_some_and(|m| m.generate_audio) {
                let on = d.generate_audio;
                out.push(Chip {
                    id: "zorg.generateAudio",
                    label: if on { "Sound".into() } else { "Silent".into() },
                    icon: Some(if on { Icon::Speaker } else { Icon::Mute }),
                    aspect: None,
                    menu: None,
                    toggle: Some(on),
                    tip: Some(if on { "Sound on: music, ambience and effects to match".into() } else { "Silent video".into() }),
                });
            }
        }
        if d.kind == MediaKind::Audio {
            let voice = if d.voice.trim().is_empty() { "Default voice".to_string() } else { d.voice.clone() };
            out.push(Chip { id: "zorg.voice", label: voice, icon: Some(Icon::Mic), aspect: None, menu: Some(Menu::Voice), toggle: None, tip: None });
            out.push(Chip {
                id: "zorg.speed",
                label: format!("{:.2}×", d.speed),
                icon: Some(Icon::Stopwatch),
                aspect: None,
                menu: Some(Menu::Speed),
                toggle: None,
                tip: Some("Speaking speed".into()),
            });
        }
        out
    }

    fn chip(&mut self, c: &Chip, r: Rect) {
        let pal = *self.pal;
        let resp = self.ui.interact(r, egui::Id::unique(("zorg-chip", c.id)), Sense::click());
        let open = c.menu.is_some() && self.d.menu == c.menu;
        let on = c.toggle == Some(true);
        let role = if c.toggle.is_some() { egui::Role::CheckBox } else { egui::Role::ComboBox };
        kit::a11y(&resp, role, true, &c.label);
        let p = self.ui.painter();
        let hover = resp.hovered();
        p.rect_filled(
            r,
            CHIP_H / 2.0,
            if open || on {
                alpha(pal.brand, 0.14)
            } else if hover {
                pal.card_hover
            } else {
                pal.well
            },
        );
        p.rect_stroke(r, CHIP_H / 2.0, Stroke::new(1.0, if open || hover || on { alpha(pal.brand, 0.7) } else { pal.border }), StrokeKind::Inside);
        let fg = if open || on { pal.brand } else { pal.text };
        let mut x = r.min.x + 11.0;
        if let Some(i) = c.icon {
            icons::paint(
                p,
                Rect::from_center_size(pos2(x + 6.0, r.center().y), vec2(12.0, 12.0)),
                i,
                if c.toggle == Some(false) { pal.dim } else { pal.brand },
            );
            x += 18.0;
        }
        if let Some(a) = &c.aspect {
            let ar = ratio_of(a).unwrap_or(1.0);
            let (aw, ah) = if ar >= 1.0 { (13.0, 13.0 / ar) } else { (13.0 * ar, 13.0) };
            p.rect_stroke(Rect::from_center_size(pos2(x + 6.5, r.center().y), vec2(aw.max(4.0), ah.max(4.0))), 2.0, Stroke::new(1.4, fg), StrokeKind::Inside);
            x += 19.0;
        }
        let label_w = r.max.x - x - if c.menu.is_some() { 22.0 } else { 10.0 };
        if !c.label.is_empty() {
            kit::text_line(p, pos2(x, r.center().y), Align2::LEFT_CENTER, &c.label, Tokens::semibold(11.5), fg, label_w);
        }
        if c.menu.is_some() && !c.label.is_empty() {
            icons::paint(p, Rect::from_center_size(pos2(r.max.x - 13.0, r.center().y), vec2(9.0, 9.0)), Icon::ChevronDown, pal.dim);
        }
        let name = if c.label.is_empty() { "Settings" } else { c.label.as_str() };
        self.reg(c.id, r, name);
        if resp.hovered()
            && !open
            && let Some(tip) = &c.tip
        {
            resp.clone().on_hover_text(tip);
        }
        if hover {
            self.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            match (c.menu, c.toggle) {
                (_, Some(v)) => self.d.generate_audio = !v,
                (Some(m), _) => self.d.menu = if open { None } else { Some(m) },
                _ => {}
            }
        }
    }

    fn attach_button(&mut self, r: Rect) {
        let pal = *self.pal;
        let ok = self.d.kind != MediaKind::Audio;
        let resp = self.ui.interact(r, egui::Id::unique("zorg-attach"), if ok { Sense::click() } else { Sense::hover() });
        kit::a11y(&resp, egui::Role::Button, ok, "Add reference");
        let open = self.d.menu == Some(Menu::Attach);
        let p = self.ui.painter();
        let c = r.center();
        p.circle_filled(
            c,
            CHIP_H / 2.0,
            if open {
                alpha(pal.brand, 0.18)
            } else if resp.hovered() && ok {
                pal.card_hover
            } else {
                pal.well
            },
        );
        p.circle_stroke(c, CHIP_H / 2.0 - 0.5, Stroke::new(1.0, if open || (resp.hovered() && ok) { alpha(pal.brand, 0.7) } else { pal.border }));
        icons::paint(p, Rect::from_center_size(c, vec2(14.0, 14.0)), Icon::Plus, if ok { pal.brand } else { pal.faint });
        let n = self.d.refs.len();
        if n > 0 && ok {
            let bc = pos2(r.max.x - 3.0, r.min.y + 3.0);
            p.circle_filled(bc, 7.5, pal.brand);
            p.text(bc, Align2::CENTER_CENTER, n.to_string(), Tokens::semibold(9.0), pal.on_brand);
        }
        self.reg("zorg.refs.add", r, "Add reference");
        if resp.hovered() && ok {
            resp.clone().on_hover_text("Add reference media: project media, your Zorg library, the frame at the playhead or a file");
        }
        if resp.clicked() && ok {
            self.d.menu = if open { None } else { Some(Menu::Attach) };
            self.d.refs_project = false;
        }
    }

    /// Image / Video / Audio as three icons; the chosen one also shows its name.
    fn kind_switch(&mut self, r: Rect, compact: bool) {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        p.rect_filled(r, CHIP_H / 2.0, pal.well);
        p.rect_stroke(r, CHIP_H / 2.0, Stroke::new(1.0, pal.border), StrokeKind::Inside);
        let mut x = r.min.x + 2.0;
        for k in MediaKind::ALL {
            let on = self.d.kind == k;
            let sw = 26.0 + if on && !compact { kind_label_w(k) } else { 0.0 };
            let sr = Rect::from_min_size(pos2(x, r.min.y + 2.0), vec2(sw, CHIP_H - 4.0));
            let resp = self.ui.interact(sr, egui::Id::unique(("zorg-kind", k.id())), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, k.label()));
            let hue = pal.kind(k);
            if on {
                p.rect_filled(sr, (CHIP_H - 4.0) / 2.0, alpha(hue, 0.2));
            } else if resp.hovered() {
                p.rect_filled(sr, (CHIP_H - 4.0) / 2.0, pal.card_hover);
            }
            icons::paint(&p, Rect::from_center_size(pos2(sr.min.x + 13.0, sr.center().y), vec2(13.0, 13.0)), kit::kind_icon(k), if on { hue } else { pal.dim });
            if on && !compact {
                p.text(pos2(sr.min.x + 24.0, sr.center().y), Align2::LEFT_CENTER, k.label(), Tokens::semibold(11.5), hue);
            }
            self.reg(&format!("zorg.kind.{}", k.id()), sr, k.label());
            if resp.hovered() {
                if !on || compact {
                    resp.clone().on_hover_text(k.label());
                }
                self.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() && !on {
                self.d.kind = k;
                self.d.menu = None;
            }
            x += sw + 2.0;
        }
    }

    /// Enhance: a labelled pill, or an icon when space is short; Stop while it writes.
    fn enhance_button(&mut self, r: Rect, compact: bool) {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        let radius = CHIP_H / 2.0;
        match self.busy.enhance {
            Some(job) => {
                let resp = self.ui.interact(r, egui::Id::unique("zorg-enhance-stop"), Sense::click());
                kit::a11y(&resp, egui::Role::Button, true, "Stop enhancing");
                kit::gradient_rect(&p, r, radius, alpha(pal.brand, 0.22), alpha(pal.brand2, 0.22));
                if compact {
                    kit::dots(self.ui, r.center(), pal.text);
                } else {
                    kit::dots(self.ui, pos2(r.min.x + 18.0, r.center().y), pal.text);
                    p.text(pos2(r.min.x + 34.0, r.center().y), Align2::LEFT_CENTER, "Writing…", Tokens::semibold(11.0), pal.text);
                    icons::paint(&p, Rect::from_center_size(pos2(r.max.x - 12.0, r.center().y), vec2(9.0, 9.0)), Icon::Close, pal.dim);
                }
                self.reg("zorg.enhance.cancel", r, "Stop enhancing");
                if resp.hovered() {
                    resp.clone().on_hover_text("Stop enhancing");
                }
                if resp.clicked() {
                    self.actions.push(Action::CancelJob(job));
                }
            }
            None => {
                let ok = !self.d.prompt.trim().is_empty();
                let resp = self.ui.interact(r, egui::Id::unique("zorg-enhance"), if ok { Sense::click() } else { Sense::hover() });
                kit::a11y(&resp, egui::Role::Button, ok, "Enhance prompt");
                let hover = resp.hovered() && ok;
                p.rect_filled(r, radius, if hover { alpha(pal.brand2, 0.18) } else { pal.well });
                p.rect_stroke(r, radius, Stroke::new(1.0, if ok { alpha(pal.brand2, if hover { 0.9 } else { 0.55 }) } else { pal.border }), StrokeKind::Inside);
                let ic = if ok { pal.brand2 } else { pal.faint };
                if compact {
                    icons::paint(&p, Rect::from_center_size(r.center(), vec2(13.0, 13.0)), Icon::Sparkle, ic);
                } else {
                    let fg = if ok { lerp(pal.brand2, pal.text, 0.35) } else { pal.faint };
                    icons::paint(&p, Rect::from_center_size(pos2(r.min.x + 17.0, r.center().y), vec2(12.0, 12.0)), Icon::Sparkle, ic);
                    p.text(pos2(r.min.x + 29.0, r.center().y), Align2::LEFT_CENTER, "Enhance", Tokens::semibold(11.5), fg);
                }
                self.reg("zorg.enhance", r, "Enhance prompt");
                if resp.hovered() {
                    resp.clone().on_hover_text("Enhance: rewrite the prompt for this model with your Zorg skills");
                }
                if hover {
                    self.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    self.actions.push(Action::Enhance);
                }
            }
        }
    }

    fn send_button(&mut self, r: Rect, ready: bool) {
        let pal = *self.pal;
        let resp = self.ui.interact(r, egui::Id::unique("zorg-send"), if ready { Sense::click() } else { Sense::hover() });
        let label = format!("Generate {}", self.d.kind.label().to_lowercase());
        kit::a11y(&resp, egui::Role::Button, ready, &label);
        let p = self.ui.painter();
        let c = r.center();
        if ready {
            let lift = if resp.hovered() { 0.15 } else { 0.0 };
            kit::gradient_circle(p, c, r.width() / 2.0, lerp(pal.brand, egui::Color32::WHITE, lift), lerp(pal.brand2, egui::Color32::WHITE, lift));
        } else {
            p.circle_filled(c, r.width() / 2.0, pal.card_hover);
        }
        icons::paint(p, Rect::from_center_size(c, vec2(15.0, 15.0)), Icon::ArrowUp, if ready { egui::Color32::WHITE } else { pal.faint });
        self.reg("zorg.generate", r, &label);
        if resp.hovered() && ready {
            self.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            resp.clone().on_hover_text(format!("{label}: Enter (Shift+Enter for a new line). Uses your Zorg credits."));
        }
        if resp.clicked() && ready {
            self.actions.push(Action::Generate);
        }
    }

    // ---------------------------------------------------------------- menus

    /// The open menu, floating above `anchor`; closes on a click outside or Escape.
    fn menu_popup(&mut self, m: Menu, anchor: Rect, models: &[Model], model: Option<&Model>, error: Option<&str>) {
        let pal = *self.pal;
        let ctx = self.ui.ctx().clone();
        let width: f32 = match m {
            Menu::Model => 340.0,
            Menu::Attach => 300.0,
            Menu::Speed => 240.0,
            Menu::ImageMode => 300.0,
            Menu::Settings => 300.0,
            _ => 170.0,
        };
        let frame = egui::Frame::new()
            .fill(lerp(pal.bg, pal.card_hover, 0.9))
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(12.0)
            .inner_margin(8.0)
            .shadow(self.ui.visuals().popup_shadow);
        // open towards the middle of the panel, so it stays inside it
        let panel = self.ui.clip_rect();
        let (pivot, at) = if anchor.center().x > panel.center().x {
            (Align2::RIGHT_BOTTOM, pos2(anchor.max.x.min(panel.max.x - 4.0), anchor.min.y - 6.0))
        } else {
            (Align2::LEFT_BOTTOM, pos2(anchor.min.x.max(panel.min.x + 4.0), anchor.min.y - 6.0))
        };
        let width: f32 = width.min(panel.width() - 24.0);
        let area = egui::Area::new(egui::Id::unique(("zorg-menu", format!("{m:?}")))).order(egui::Order::Foreground).pivot(pivot).fixed_pos(at).constrain(true);
        let shown = area.show(&ctx, |ui| {
            frame.show(ui, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
                let mut cx = cx_with!(self, ui);
                match m {
                    Menu::Attach => cx.attach_menu(model),
                    Menu::Model => cx.model_menu(models, error),
                    Menu::Ratio => {
                        let opts = ratios_for(cx.d.kind, model);
                        if let Some(v) = cx.choice_list("zorg.aspectRatio", &opts, &cx.d.aspect_ratio.clone(), true) {
                            cx.d.aspect_ratio = v;
                        }
                    }
                    Menu::Resolution => {
                        let opts = model.map(|m| m.resolutions.clone()).unwrap_or_default();
                        if let Some(v) = cx.choice_list("zorg.resolution", &opts, &cx.d.resolution.clone(), false) {
                            cx.d.resolution = v;
                        }
                    }
                    Menu::Duration => {
                        let ds = durations_for(model);
                        let opts: Vec<String> = ds.iter().map(|d| secs(*d)).collect();
                        if let Some(v) = cx.choice_list("zorg.duration", &opts, &secs(cx.d.duration), false)
                            && let Some(i) = opts.iter().position(|o| *o == v)
                        {
                            cx.d.duration = ds[i];
                        }
                    }
                    Menu::Voice => cx.voice_menu(model),
                    Menu::Speed => cx.speed_menu(),
                    Menu::ImageMode => cx.image_mode_menu(model),
                    Menu::Settings => cx.settings_menu(model),
                }
            });
        });
        let rect = shown.response.rect;
        let pressed_outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p) && !anchor.contains(p)));
        if pressed_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.d.menu = None;
        }
    }

    /// Rows of options with a check on the chosen one, scrolling when there are many (Seedance
    /// 2.5 has 28 durations); the clicked option, which closes the menu.
    fn choice_list(&mut self, id: &str, opts: &[String], current: &str, aspect: bool) -> Option<String> {
        let mut pick = None;
        let ui: &mut egui::Ui = self.ui;
        egui::ScrollArea::vertical().id_salt(("zorg-choice", id)).max_height(330.0).show(ui, |ui| {
            let mut cx = cx_with!(self, ui);
            pick = cx.choice_rows(id, opts, current, aspect);
        });
        if pick.is_some() {
            self.d.menu = None;
        }
        pick
    }

    fn choice_rows(&mut self, id: &str, opts: &[String], current: &str, aspect: bool) -> Option<String> {
        let pal = *self.pal;
        let w = self.ui.available_width();
        let mut pick = None;
        for o in opts {
            let (r, resp) = self.ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
            let on = o == current;
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, o.clone()));
            let p = self.ui.painter();
            if on || resp.hovered() {
                p.rect_filled(r, 7.0, if on { alpha(pal.brand, 0.12) } else { pal.card_hover });
            }
            let fg = if on { pal.brand } else { pal.text };
            let mut x = r.min.x + 10.0;
            if aspect {
                let ar = ratio_of(o).unwrap_or(1.0);
                let (aw, ah) = if ar >= 1.0 { (14.0, 14.0 / ar) } else { (14.0 * ar, 14.0) };
                p.rect_stroke(
                    Rect::from_center_size(pos2(x + 7.0, r.center().y), vec2(aw.max(4.0), ah.max(4.0))),
                    2.0,
                    Stroke::new(1.4, fg),
                    StrokeKind::Inside,
                );
                x += 22.0;
            }
            p.text(pos2(x, r.center().y), Align2::LEFT_CENTER, o, Tokens::semibold(12.0), fg);
            if on {
                kit::check(p, pos2(r.max.x - 14.0, r.center().y), 7.0, &pal);
            }
            let rect = r.intersect(self.ui.clip_rect());
            self.auto.add(&format!("{id}.{o}"), rect, o);
            if resp.clicked() {
                pick = Some(o.clone());
            }
        }
        pick
    }

    fn model_menu(&mut self, models: &[Model], error: Option<&str>) {
        let pal = *self.pal;
        let w = self.ui.available_width();
        let (hr, _) = self.ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
        let note = if self.busy.models { "Loading…".to_string() } else { format!("{} {} models", models.len(), self.d.kind.id()) };
        self.ui.painter().text(pos2(hr.min.x + 6.0, hr.center().y), Align2::LEFT_CENTER, note.to_uppercase(), Tokens::semibold(10.0), pal.faint);
        let rr = Rect::from_center_size(pos2(hr.max.x - 12.0, hr.center().y), vec2(20.0, 20.0));
        let rresp = self.ui.interact(rr, egui::Id::unique("zorg-models-refresh"), Sense::click());
        kit::a11y(&rresp, egui::Role::Button, !self.busy.models, "Refresh models");
        icons::paint(self.ui.painter(), rr.shrink(4.0), Icon::Reset, if rresp.hovered() { pal.brand } else { pal.dim });
        self.reg("zorg.models.refresh", rr, "Refresh models");
        if rresp.clicked() && !self.busy.models {
            self.actions.push(Action::LoadModels(true));
        }
        if models.is_empty()
            && let Some(e) = error.filter(|_| !self.busy.models)
        {
            let gl = self.ui.painter().layout(e.to_string(), Tokens::ui(11.0), pal.danger, w - 12.0);
            let (r, _) = self.ui.allocate_exact_size(vec2(w, gl.size().y + 12.0), Sense::hover());
            self.ui.painter().galley(pos2(r.min.x + 6.0, r.min.y + 6.0), gl, pal.danger);
        }
        // a catalogue can be long (68 image models): search by name, id or description
        let f = kit::Field { id: "zorg-model-search", name: "Search models", hint: "Search models", icon: Some(Icon::Search), password: false };
        let sr = kit::field(self.ui, &pal, &f, &mut self.d.model_search);
        self.reg("zorg.models.search", sr.rect, "Search models");
        if self.ui.memory(|m| m.focused().is_none()) {
            sr.request_focus();
        }
        let words: Vec<String> = self.d.model_search.split_whitespace().map(str::to_lowercase).collect();
        // names and ids first; descriptions only when no name matches ("pro" is in many of them)
        let matches = |m: &Model, desc: bool| {
            let hay = if desc { format!("{} {} {}", m.name, m.id, m.description) } else { format!("{} {}", m.name, m.id) }.to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        };
        let mut shown: Vec<&Model> = models.iter().filter(|m| matches(m, false)).collect();
        if shown.is_empty() {
            shown = models.iter().filter(|m| matches(m, true)).collect();
        }
        if shown.is_empty() && !models.is_empty() {
            let (r, _) = self.ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
            self.ui.painter().text(r.center(), Align2::CENTER_CENTER, "No model matches", Tokens::ui(11.0), pal.dim);
        }
        let enter = sr.lost_focus() && self.ui.input(|i| i.key_pressed(egui::Key::Enter));
        let mut pick = if enter { shown.first().map(|m| m.id.clone()) } else { None };
        egui::ScrollArea::vertical().id_salt("zorg-model-menu").max_height(330.0).show(self.ui, |ui| {
            for (n, m) in shown.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(w, 46.0), Sense::click());
                let on = m.id == self.d.model();
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, m.name.clone()));
                let p = ui.painter();
                if on || resp.hovered() {
                    p.rect_filled(r, 8.0, if on { alpha(pal.brand, 0.12) } else { pal.card_hover });
                }
                kit::text_line(
                    p,
                    pos2(r.min.x + 10.0, r.center().y - 8.0),
                    Align2::LEFT_CENTER,
                    &m.name,
                    Tokens::semibold(12.5),
                    if on { pal.brand } else { pal.text },
                    w - 70.0,
                );
                let desc = if m.description.is_empty() { m.id.as_str() } else { m.description.as_str() };
                kit::text_line(p, pos2(r.min.x + 10.0, r.center().y + 9.0), Align2::LEFT_CENTER, desc, Tokens::ui(10.5), pal.dim, w - 70.0);
                if m.takes_references() {
                    icons::paint(p, Rect::from_center_size(pos2(r.max.x - 36.0, r.center().y), vec2(11.0, 11.0)), Icon::Link, pal.faint);
                }
                if on {
                    kit::check(p, pos2(r.max.x - 14.0, r.center().y), 7.0, &pal);
                }
                let rect = r.intersect(ui.clip_rect());
                self.auto.add(&format!("zorg.model.{n}"), rect, &m.name);
                if resp.clicked() {
                    pick = Some(m.id.clone());
                }
            }
        });
        if let Some(id) = pick {
            self.d.set_model(id);
            self.d.menu = None;
            self.d.model_search.clear();
        }
    }

    fn voice_menu(&mut self, m: Option<&Model>) {
        let voices = m.map(|m| m.voices.clone()).unwrap_or_default();
        if voices.is_empty() {
            let pal = *self.pal;
            let f = kit::Field { id: "zorg-voice", name: "Voice", hint: "Voice id (empty: default)", icon: Some(Icon::Mic), password: false };
            let r = kit::field(self.ui, &pal, &f, &mut self.d.voice);
            self.reg("zorg.voice.field", r.rect, "Voice");
            return;
        }
        let cur = self.d.voice.clone();
        if let Some(v) = self.choice_list("zorg.voice", &voices, &cur, false) {
            self.d.voice = v;
        }
    }

    /// Every setting of the model in one menu, as chips under small headings.
    fn settings_menu(&mut self, m: Option<&Model>) {
        let pal = *self.pal;
        let kind = self.d.kind;
        let ui: &mut egui::Ui = self.ui;
        egui::ScrollArea::vertical().id_salt("zorg-settings-menu").max_height(420.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
            let mut cx = cx_with!(self, ui);
            let ratios = ratios_for(kind, m);
            if !ratios.is_empty() {
                let cur = cx.d.aspect_ratio.clone();
                if let Some(v) = cx.setting_chips("Aspect ratio", "zorg.aspectRatio", &ratios, &cur, kit::Glyph::Aspect) {
                    cx.d.aspect_ratio = v;
                }
            }
            if kind != MediaKind::Audio
                && let Some(res) = m.map(|m| m.resolutions.clone()).filter(|r| r.len() > 1)
            {
                let cur = cx.d.resolution.clone();
                if let Some(v) = cx.setting_chips("Resolution", "zorg.resolution", &res, &cur, kit::Glyph::None) {
                    cx.d.resolution = v;
                }
            }
            if kind == MediaKind::Video {
                let ds = durations_for(m);
                let labels: Vec<String> = ds.iter().map(|d| secs(*d)).collect();
                let cur = secs(cx.d.duration);
                if let Some(v) = cx.setting_chips("Duration", "zorg.duration", &labels, &cur, kit::Glyph::None)
                    && let Some(i) = labels.iter().position(|l| *l == v)
                {
                    cx.d.duration = ds[i];
                }
                if m.is_some_and(|m| m.generate_audio) {
                    let opts = vec!["Sound".to_string(), "Silent".to_string()];
                    let cur = if cx.d.generate_audio { "Sound" } else { "Silent" }.to_string();
                    if let Some(v) = cx.setting_chips("Audio", "zorg.sound", &opts, &cur, kit::Glyph::None) {
                        cx.d.generate_audio = v == "Sound";
                    }
                }
                if m.is_some_and(|m| !m.frames.is_empty() && m.reference_kinds.contains(&MediaKind::Image)) {
                    let opts = vec!["References".to_string(), "First → last frame".to_string()];
                    let cur = if cx.d.frames_mode { &opts[1] } else { &opts[0] }.clone();
                    if let Some(v) = cx.setting_chips("Pictures are", "zorg.imageMode", &opts, &cur, kit::Glyph::None) {
                        cx.d.frames_mode = v == opts[1];
                        cx.d.fit_roles(m);
                    }
                }
            }
            if kind == MediaKind::Audio {
                let voices = m.map(|m| m.voices.clone()).unwrap_or_default();
                if !voices.is_empty() {
                    let cur = cx.d.voice.clone();
                    if let Some(v) = cx.setting_chips("Voice", "zorg.voice", &voices, &cur, kit::Glyph::None) {
                        cx.d.voice = v;
                    }
                }
                kit::section(cx.ui, &pal, "Speed", Some(&format!("{:.2}×", cx.d.speed)));
                let w = cx.ui.available_width();
                cx.ui.spacing_mut().slider_width = w - 8.0;
                let s = cx.ui.add(egui::Slider::new(&mut cx.d.speed, 0.5..=2.0).step_by(0.05).show_value(false));
                let s = crate::widgets::accessible_name(s, "Speed");
                cx.reg("zorg.speed.slider", s.rect, "Speed");
            }
        });
    }

    /// A heading and wrapping chips; the chosen value when one is clicked (the menu stays open).
    fn setting_chips(&mut self, title: &str, id: &str, opts: &[String], cur: &str, glyph: kit::Glyph) -> Option<String> {
        let pal = *self.pal;
        kit::section(self.ui, &pal, title, None);
        let (clicked, rects) = kit::chips(self.ui, &pal, opts, cur, glyph);
        for (r, v) in rects {
            let rect = r.intersect(self.ui.clip_rect());
            self.auto.add(&format!("{id}.{v}"), rect, &format!("{title} {v}"));
        }
        clicked
    }

    /// How attached pictures are used: references, or the first and last frame.
    fn image_mode_menu(&mut self, model: Option<&Model>) {
        let pal = *self.pal;
        let w = self.ui.available_width();
        let frames = model.map_or(2, |m| m.frames.len());
        let frames_note = if frames == 1 { "The video starts on your picture" } else { "The video starts on the first picture and ends on the second" };
        let opts = [
            ("zorg.imageMode.reference", "References", "Guide the subject, style or motion; tag them @image1, @video1…", Icon::Link, false),
            ("zorg.imageMode.frames", "First → last frame", frames_note, Icon::Film, true),
        ];
        for (id, title, note, icon, frames_mode) in opts {
            let (r, resp) = self.ui.allocate_exact_size(vec2(w, 46.0), Sense::click());
            let on = self.d.frames_mode == frames_mode;
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, title));
            let p = self.ui.painter();
            if on || resp.hovered() {
                p.rect_filled(r, 8.0, if on { alpha(pal.brand, 0.12) } else { pal.card_hover });
            }
            icons::paint(p, Rect::from_center_size(pos2(r.min.x + 16.0, r.center().y), vec2(13.0, 13.0)), icon, if on { pal.brand } else { pal.dim });
            kit::text_line(
                p,
                pos2(r.min.x + 32.0, r.center().y - 8.0),
                Align2::LEFT_CENTER,
                title,
                Tokens::semibold(12.0),
                if on { pal.brand } else { pal.text },
                w - 60.0,
            );
            kit::text_line(p, pos2(r.min.x + 32.0, r.center().y + 9.0), Align2::LEFT_CENTER, note, Tokens::ui(10.0), pal.dim, w - 60.0);
            if on {
                kit::check(p, pos2(r.max.x - 14.0, r.center().y), 7.0, &pal);
            }
            self.reg(id, r, title);
            if resp.clicked() {
                self.d.frames_mode = frames_mode;
                self.d.fit_roles(model);
                self.d.menu = None;
            }
        }
    }

    fn speed_menu(&mut self) {
        let pal = *self.pal;
        let w = self.ui.available_width();
        let (r, _) = self.ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
        self.ui.painter().text(
            pos2(r.min.x + 4.0, r.center().y),
            Align2::LEFT_CENTER,
            format!("Speed  {:.2}×", self.d.speed),
            Tokens::semibold(11.5),
            pal.text,
        );
        self.ui.spacing_mut().slider_width = w - 8.0;
        let s = self.ui.add(egui::Slider::new(&mut self.d.speed, 0.5..=2.0).step_by(0.05).show_value(false));
        let s = crate::widgets::accessible_name(s, "Speed");
        self.reg("zorg.speed.slider", s.rect, "Speed");
    }

    /// Where a reference can come from; project media opens as a list in the menu.
    fn attach_menu(&mut self, model: Option<&Model>) {
        let pal = *self.pal;
        let w = self.ui.available_width();
        if let Some(m) = model {
            let note = super::ref_note(m, self.d.kind == MediaKind::Video);
            let (r, _) = self.ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
            let text = if note.is_empty() { format!("{} takes no references", m.name) } else { format!("{} takes {note}", m.name) };
            kit::text_line(self.ui.painter(), pos2(r.min.x + 6.0, r.center().y), Align2::LEFT_CENTER, &text, Tokens::ui(10.5), pal.faint, w - 8.0);
        }
        let opts: [(&str, &str, Icon, bool); 4] = [
            ("zorg.refs.project", "Project media", Icon::Folder, true),
            ("zorg.refs.assets", "Zorg library", Icon::Grid, true),
            ("zorg.refs.frame", "Frame at playhead", Icon::Camera, self.busy.has_seq),
            ("zorg.refs.file", "Choose file…", Icon::Import, true),
        ];
        for (id, label, icon, ok) in opts {
            let (r, resp) = self.ui.allocate_exact_size(vec2(w, 32.0), if ok { Sense::click() } else { Sense::hover() });
            kit::a11y(&resp, egui::Role::Button, ok, label);
            let open = id == "zorg.refs.project" && self.d.refs_project;
            let p = self.ui.painter();
            if open || (resp.hovered() && ok) {
                p.rect_filled(r, 7.0, if open { alpha(pal.brand, 0.12) } else { pal.card_hover });
            }
            icons::paint(p, Rect::from_center_size(pos2(r.min.x + 16.0, r.center().y), vec2(13.0, 13.0)), icon, if ok { pal.brand } else { pal.faint });
            p.text(pos2(r.min.x + 32.0, r.center().y), Align2::LEFT_CENTER, label, Tokens::semibold(12.0), if ok { pal.text } else { pal.faint });
            if id == "zorg.refs.project" {
                icons::paint(
                    p,
                    Rect::from_center_size(pos2(r.max.x - 14.0, r.center().y), vec2(9.0, 9.0)),
                    if open { Icon::ChevronDown } else { Icon::ChevronRight },
                    pal.dim,
                );
            }
            self.reg(id, r, label);
            if resp.clicked() && ok {
                match id {
                    "zorg.refs.project" => self.d.refs_project = !self.d.refs_project,
                    "zorg.refs.assets" => {
                        self.d.picking = true;
                        self.d.tab = Tab::Assets;
                        self.d.menu = None;
                        if self.d.asset_kind.is_none() {
                            self.d.asset_kind = Some(MediaKind::Image);
                            self.d.asset_page = 1;
                            self.actions.push(Action::LoadAssets);
                        }
                    }
                    "zorg.refs.frame" => {
                        self.actions.push(Action::CaptureFrame);
                        self.d.menu = None;
                    }
                    _ => {
                        self.actions.push(Action::ChooseFiles);
                        self.d.menu = None;
                    }
                }
            }
        }
        if self.d.refs_project {
            self.project_list(model);
        }
    }

    /// Project media to pick a reference from.
    fn project_list(&mut self, model: Option<&Model>) {
        let pal = *self.pal;
        let video = self.d.kind == MediaKind::Video;
        let usable: Vec<&super::ProjItem> = self.projects.iter().filter(|p| !roles_for(model, p.kind, video).is_empty()).collect();
        let w = self.ui.available_width();
        if usable.is_empty() {
            let (r, _) = self.ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
            self.ui.painter().text(r.center(), Align2::CENTER_CENTER, "No project media this model can use", Tokens::ui(11.0), pal.dim);
            return;
        }
        let mut add = None;
        egui::ScrollArea::vertical().id_salt("zorg-ref-project").max_height(230.0).show(self.ui, |ui| {
            for (n, it) in usable.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(w, 40.0), Sense::click());
                kit::a11y(&resp, egui::Role::Button, true, &it.name);
                let already = self.d.refs.iter().any(|x| x.item == Some(it.item));
                let p = ui.painter();
                if resp.hovered() || already {
                    p.rect_filled(r, 7.0, if already { alpha(pal.brand, 0.1) } else { pal.card_hover });
                }
                let tr = Rect::from_min_size(pos2(r.min.x + 4.0, r.min.y + 4.0), vec2(54.0, 32.0));
                match self.thumbs.get(&it.path) {
                    Some(t) => kit::image_cover(p, tr, 5.0, t),
                    None => kit::kind_tile(p, tr, 5.0, &pal, it.kind),
                }
                kit::text_line(p, pos2(r.min.x + 66.0, r.center().y - 7.0), Align2::LEFT_CENTER, &it.name, Tokens::semibold(11.5), pal.text, w - 100.0);
                kit::text_line(
                    p,
                    pos2(r.min.x + 66.0, r.center().y + 8.0),
                    Align2::LEFT_CENTER,
                    it.kind.label(),
                    Tokens::ui(10.0),
                    pal.kind(it.kind),
                    w - 100.0,
                );
                if already {
                    kit::check(p, pos2(r.max.x - 14.0, r.center().y), 7.0, &pal);
                } else if resp.hovered() {
                    icons::paint(p, Rect::from_center_size(pos2(r.max.x - 14.0, r.center().y), vec2(11.0, 11.0)), Icon::Plus, pal.brand);
                }
                let rect = r.intersect(ui.clip_rect());
                self.auto.add(&format!("zorg.refs.project.{n}"), rect, &it.name);
                if resp.clicked() {
                    add = Some((it.item, already));
                }
            }
        });
        match add {
            Some((item, true)) => self.d.refs.retain(|x| x.item != Some(item)),
            Some((item, false)) => self.actions.push(Action::AddItem(item)),
            None => {}
        }
    }
}

/// A model's name without its maker in front ("Google: Nano Banana Pro" → "Nano Banana Pro").
fn short_model_name(name: &str) -> &str {
    name.split_once(": ").map_or(name, |(_, n)| n).trim()
}

/// Play a result in the Source monitor: at once when it is in the project, else after importing.
fn play_action(m: &Msg) -> Action {
    match m.item {
        Some(item) => Action::Preview(item),
        None => Action::ImportTurn(m.turn.id.clone(), "play"),
    }
}

fn kind_label_w(k: MediaKind) -> f32 {
    match k {
        MediaKind::Image => 44.0,
        MediaKind::Video => 42.0,
        MediaKind::Audio => 42.0,
    }
}

fn chip_width(p: &egui::Painter, c: &Chip) -> f32 {
    let g = p.layout_no_wrap(c.label.clone(), Tokens::semibold(11.5), egui::Color32::WHITE);
    let extra = 22.0 + if c.icon.is_some() { 18.0 } else { 0.0 } + if c.aspect.is_some() { 19.0 } else { 0.0 } + if c.menu.is_some() { 14.0 } else { 0.0 };
    (g.size().x + extra).min(220.0)
}

/// [`kit::image_cover`] with its own corner rounding.
fn image_cover_corners(p: &egui::Painter, r: Rect, corners: CornerRadius, tex: &egui::TextureHandle) {
    let size = tex.size_vec2();
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let (ra, ia) = (r.width() / r.height(), size.x / size.y);
    let uv = if ia > ra {
        let w = ra / ia;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
    } else {
        let h = ia / ra;
        Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
    };
    p.add(egui::epaint::RectShape::filled(r, corners, egui::Color32::WHITE).with_texture(tex.id(), uv));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_ratios_read_as_width_over_height() {
        assert!(ratio_of("16:9").is_some_and(|r| r > 1.0));
        assert!(ratio_of("9:16").is_some_and(|r| r < 1.0));
        assert!(ratio_of("auto").is_none() && ratio_of("0:1").is_none());
    }
}
