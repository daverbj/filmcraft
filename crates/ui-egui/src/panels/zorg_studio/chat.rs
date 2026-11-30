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
use filmcraft_engine::zorg_studio::Generation;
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
}

/// What was sent with a generation, for its message (kept by the panel).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SentMsg {
    pub job: u64,
    /// "Video · Seedance 2.0 · 16:9 · 5s".
    pub settings: String,
    pub aspect: Option<String>,
    pub refs: Vec<RefDraft>,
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

fn secs(d: f64) -> String {
    if d.fract() == 0.0 { format!("{d:.0}s") } else { format!("{d}s") }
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
}

impl Cx<'_> {
    /// The whole Create tab in `area`: the feed above, the composer pinned below.
    pub(super) fn chat(
        &mut self,
        area: Rect,
        models: &[Model],
        error: Option<&str>,
        gens: &[Generation],
        progress: &HashMap<u64, (u64, u64)>,
        names: &HashMap<String, String>,
    ) {
        self.fit_settings(models);
        let model = models.iter().find(|m| m.id == self.d.model()).cloned();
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
            cx.feed(gens, progress, names);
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

    fn feed(&mut self, gens: &[Generation], progress: &HashMap<u64, (u64, u64)>, names: &HashMap<String, String>) {
        let scroll_end = std::mem::take(&mut self.d.scroll_end);
        let ui: &mut egui::Ui = self.ui;
        egui::ScrollArea::vertical().id_salt("zorg-feed-scroll").stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width() - 8.0);
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            let mut cx = cx_with!(self, ui);
            if gens.is_empty() {
                cx.welcome();
                return;
            }
            cx.ui.add_space(6.0);
            for g in gens.iter().rev() {
                let model = names.get(&g.model).map_or(g.model.as_str(), String::as_str);
                cx.user_msg(g, model);
                cx.reply(g, model, progress.get(&g.job).copied());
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
        let h = self.ui.available_height().max(300.0);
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
        let block = 150.0 + 3.0 * 46.0;
        let y0 = r.min.y + ((r.height() - block) / 2.0).max(12.0);
        let p = self.ui.painter().clone();
        let c = pos2(r.center().x, y0 + 30.0);
        for (rad, a) in [(48.0, 0.03), (38.0, 0.05), (30.0, 0.08)] {
            p.circle_filled(c, rad, alpha(lerp(pal.brand, pal.brand2, 0.4), a));
        }
        kit::logo(&p, c, 21.0, pal.brand, pal.brand2);
        let title = match self.d.kind {
            MediaKind::Image => "What should we picture?",
            MediaKind::Video => "What's the shot?",
            MediaKind::Audio => "What should the voice say?",
        };
        p.text(pos2(r.center().x, y0 + 78.0), Align2::CENTER_CENTER, title, Tokens::semibold(17.0), pal.text);
        let mut job = egui::text::LayoutJob::simple(
            "Describe it below. Attach references with + or drop media from the Project panel; your creations land here and in the Zorg Studio bin.".into(),
            Tokens::ui(11.5),
            pal.dim,
            (w - 40.0).clamp(160.0, 380.0),
        );
        job.halign = egui::Align::Center;
        p.galley(pos2(r.center().x, y0 + 94.0), p.layout_job(job), pal.dim);
        let cw = (w - 20.0).min(420.0);
        for (i, idea) in ideas.iter().enumerate() {
            let ir = Rect::from_min_size(pos2(r.center().x - cw / 2.0, y0 + 140.0 + i as f32 * 46.0), vec2(cw, 38.0));
            let resp = self.ui.interact(ir, egui::Id::unique(("zorg-idea", i)), Sense::click());
            kit::a11y(&resp, egui::Role::Button, true, idea);
            p.rect_filled(ir, 10.0, if resp.hovered() { pal.card_hover } else { pal.card });
            p.rect_stroke(ir, 10.0, Stroke::new(1.0, if resp.hovered() { alpha(pal.brand, 0.6) } else { pal.border }), StrokeKind::Inside);
            icons::paint(&p, Rect::from_center_size(pos2(ir.min.x + 18.0, ir.center().y), vec2(12.0, 12.0)), Icon::Sparkle, pal.brand);
            kit::text_line(&p, pos2(ir.min.x + 34.0, ir.center().y), Align2::LEFT_CENTER, idea, Tokens::ui(11.5), pal.text, ir.width() - 44.0);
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
    fn user_msg(&mut self, g: &Generation, model: &str) {
        let pal = *self.pal;
        let w = self.width();
        let sent = self.d.sent.iter().find(|s| s.job == g.job).cloned();
        let maxw = (w * 0.82).min(560.0);
        let p = self.ui.painter().clone();
        let galley = p.layout(g.prompt.trim().to_string(), Tokens::ui(13.0), pal.text, maxw - 28.0);
        let refs = sent.as_ref().map(|s| s.refs.clone()).unwrap_or_default();
        let thumb = 40.0;
        let refs_w = refs.len() as f32 * (thumb + 6.0);
        let refs_h = if refs.is_empty() { 0.0 } else { thumb + 8.0 };
        let bw = (galley.size().x.max(refs_w) + 28.0).min(maxw);
        let bh = galley.size().y + 20.0 + refs_h;
        let (r, _) = self.ui.allocate_exact_size(vec2(w, bh + 20.0), Sense::hover());
        let b = Rect::from_min_size(pos2(r.max.x - bw, r.min.y), vec2(bw, bh));
        let corners = CornerRadius { nw: 14, ne: 14, sw: 14, se: 4 };
        p.rect_filled(b, corners, alpha(pal.brand, if pal.light { 0.10 } else { 0.14 }));
        p.rect_stroke(b, corners, Stroke::new(1.0, alpha(pal.brand, 0.35)), StrokeKind::Inside);
        let text_h = galley.size().y;
        p.galley(pos2(b.min.x + 14.0, b.min.y + 10.0), galley, pal.text);
        let tags = filmcraft_zorg::reference_tag_list(refs.iter().map(|r| (r.kind(), r.role)));
        for (i, rf) in refs.iter().enumerate() {
            let tr = Rect::from_min_size(pos2(b.min.x + 14.0 + i as f32 * (thumb + 6.0), b.min.y + 10.0 + text_h + 8.0), vec2(thumb, thumb));
            match rf.thumb.as_ref().and_then(|t| self.thumbs.get(t)) {
                Some(t) => kit::image_cover(&p, tr, 6.0, t),
                None => kit::kind_tile(&p, tr, 6.0, &pal, rf.kind()),
            }
            let tag = tags.get(i).cloned().flatten();
            let label = match (&tag, rf.role) {
                (Some(t), _) => t.clone(),
                (None, ReferenceRole::FirstFrame) => "FIRST".into(),
                (None, _) => "LAST".into(),
            };
            let edge = if rf.role == ReferenceRole::Reference { pal.kind(rf.kind()) } else { pal.amber };
            p.rect_stroke(tr, 6.0, Stroke::new(1.0, alpha(edge, 0.9)), StrokeKind::Inside);
            let resp = self.ui.interact(tr, egui::Id::unique(("zorg-msg-ref", g.job, i)), Sense::hover());
            resp.on_hover_text(format!("{label}: {}", rf.name));
        }
        let meta = sent.map(|s| s.settings).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{} · {model}", g.kind.label()));
        kit::text_line(&p, pos2(b.max.x - 2.0, b.max.y + 10.0), Align2::RIGHT_CENTER, &meta, Tokens::ui(10.0), pal.faint, maxw);
    }

    /// Zorg's reply: progress while it works, the result (or what went wrong) when done.
    fn reply(&mut self, g: &Generation, model: &str, bytes: Option<(u64, u64)>) {
        let pal = *self.pal;
        let w = self.width();
        let x = 36.0;
        let cw = (w - x - 8.0).min(MEDIA_W);
        let tex = g.paths.first().and_then(|p| self.thumbs.get(p)).cloned();
        let aspect = self.d.sent.iter().find(|s| s.job == g.job).and_then(|s| s.aspect.as_deref().and_then(ratio_of));
        let done = g.done && g.error.is_none() && !g.items.is_empty();
        // the media's size: its own shape when it is here, else the one asked for
        let (mw, mh) = match g.kind {
            MediaKind::Audio => (cw, 72.0),
            _ => {
                let a = tex.as_ref().map(|t| t.size_vec2()).filter(|s| s.y > 0.0).map(|s| s.x / s.y).or(aspect).unwrap_or(16.0 / 9.0);
                let h = (cw / a).min(MEDIA_MAX_H);
                ((h * a).min(cw), h)
            }
        };
        let body_h = match (&g.error, done) {
            (Some(e), _) => {
                let gl = self.ui.painter().layout(e.clone(), Tokens::ui(11.5), pal.danger, cw - 28.0);
                gl.size().y + 66.0
            }
            (None, true) => mh + 8.0 + self.action_rows(g, cw) as f32 * 30.0,
            (None, false) => mh,
        };
        let (r, _) = self.ui.allocate_exact_size(vec2(w, 24.0 + body_h + 16.0), Sense::hover());
        let p = self.ui.painter().clone();
        kit::logo(&p, pos2(r.min.x + 13.0, r.min.y + 12.0), 12.0, pal.brand, pal.brand2);
        let name_r = kit::text_line(&p, pos2(r.min.x + x, r.min.y + 12.0), Align2::LEFT_CENTER, "Zorg", Tokens::semibold(12.5), pal.text, 60.0);
        let mut sub = match g.references {
            0 => model.to_string(),
            1 => format!("{model} · 1 reference"),
            n => format!("{model} · {n} references"),
        };
        if let Some(c) = g.credits {
            sub.push_str(&format!(" · {c} credits"));
        }
        kit::text_line(&p, pos2(name_r.max.x + 8.0, r.min.y + 12.0), Align2::LEFT_CENTER, &sub, Tokens::ui(10.5), pal.faint, w - x - 80.0);
        let top = r.min.y + 24.0;
        let mr = Rect::from_min_size(pos2(r.min.x + x, top), vec2(mw, mh));
        if let Some(e) = &g.error {
            self.failed(g, Rect::from_min_size(pos2(r.min.x + x, top), vec2(cw, body_h)), e);
        } else if !done {
            let status = if g.done { "Adding to the Zorg Studio bin…" } else { g.status.as_str() };
            self.working(g, mr, status, bytes);
        } else {
            self.media(g, mr, tex.as_ref());
            self.result_actions(g, pos2(r.min.x + x, mr.max.y + 8.0), cw);
        }
    }

    /// A placeholder of the size asked for, shimmering, with the status and Cancel.
    fn working(&mut self, g: &Generation, mr: Rect, status: &str, bytes: Option<(u64, u64)>) {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        let t = self.ui.input(|i| i.time) as f32;
        let k = ((t * 1.6).sin() + 1.0) / 2.0;
        kit::gradient_rect(&p, mr, 14.0, lerp(pal.card, pal.brand, 0.06 + 0.06 * k), lerp(pal.card, pal.brand2, 0.12 - 0.06 * k));
        p.rect_stroke(mr, 14.0, Stroke::new(1.0, alpha(lerp(pal.brand, pal.brand2, k), 0.5)), StrokeKind::Inside);
        // a soft band sweeping across
        let band_w = mr.width() * 0.3;
        let bx = mr.min.x - band_w + (t * 0.45).fract() * (mr.width() + band_w);
        let band = Rect::from_min_max(pos2(bx.max(mr.min.x), mr.min.y), pos2((bx + band_w).min(mr.max.x), mr.max.y));
        if band.width() > 1.0 {
            p.rect_filled(band, 14.0, alpha(egui::Color32::WHITE, 0.035));
        }
        let c = mr.center();
        icons::paint(&p, Rect::from_center_size(pos2(c.x, c.y - 16.0), vec2(20.0, 20.0)), kit::kind_icon(g.kind), alpha(pal.kind(g.kind), 0.9));
        kit::dots(self.ui, pos2(c.x, c.y + 8.0), pal.brand);
        kit::text_line(&p, pos2(c.x, c.y + 28.0), Align2::CENTER_CENTER, status, Tokens::ui(11.0), pal.dim, mr.width() - 24.0);
        if let Some((d, tot)) = bytes.filter(|(_, t)| *t > 0) {
            let bar = Rect::from_min_size(pos2(mr.min.x + 14.0, mr.max.y - 14.0), vec2(mr.width() - 28.0, 4.0));
            kit::progress_bar(&p, bar, &pal, d as f32 / tot as f32);
        }
        if !g.done {
            let cr = Rect::from_min_size(pos2(mr.max.x - 66.0, mr.min.y + 8.0), vec2(58.0, 22.0));
            let resp = self.ui.interact(cr, egui::Id::unique(("zorg-cancel", g.job)), Sense::click());
            kit::a11y(&resp, egui::Role::Button, true, "Cancel");
            p.rect_filled(cr, 11.0, alpha(egui::Color32::BLACK, if resp.hovered() { 0.45 } else { 0.25 }));
            p.text(cr.center(), Align2::CENTER_CENTER, "Cancel", Tokens::semibold(10.5), if resp.hovered() { pal.danger } else { pal.text });
            self.reg(&format!("zorg.generation.{}.cancel", g.job), cr, "Cancel");
            if resp.clicked() {
                self.actions.push(Action::CancelJob(g.job));
            }
        }
        self.ui.ctx().request_repaint();
    }

    fn failed(&mut self, g: &Generation, r: Rect, e: &str) {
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
        let resp = self.ui.interact(br, egui::Id::unique(("zorg-retry", g.job)), Sense::click());
        kit::a11y(&resp, egui::Role::Button, true, "Edit and retry");
        let fg = if resp.hovered() { pal.brand } else { pal.text };
        icons::paint(&p, Rect::from_center_size(pos2(br.min.x + 8.0, br.center().y), vec2(11.0, 11.0)), Icon::Reset, fg);
        p.text(pos2(br.min.x + 20.0, br.center().y), Align2::LEFT_CENTER, "Edit and retry", Tokens::semibold(11.0), fg);
        self.reg(&format!("zorg.generation.{}.retry", g.job), br, "Edit and retry");
        if resp.clicked() {
            self.actions.push(Action::Reuse(g.job));
        }
    }

    /// The finished media: the picture (a video scrubs under the pointer), or a voice strip.
    /// A click plays it in the Source monitor.
    fn media(&mut self, g: &Generation, mr: Rect, tex: Option<&egui::TextureHandle>) {
        let pal = *self.pal;
        let item = g.items.first().copied();
        let resp = self.ui.interact(mr, egui::Id::unique(("zorg-media", g.job)), Sense::click());
        kit::a11y(&resp, egui::Role::Button, item.is_some(), "Play in the Source monitor");
        let p = self.ui.painter().clone();
        let corners = CornerRadius { nw: 4, ne: 14, sw: 14, se: 14 };
        if g.kind == MediaKind::Audio {
            p.rect_filled(mr, corners, lerp(pal.card, pal.amber, 0.08));
            p.rect_stroke(mr, corners, Stroke::new(1.0, alpha(pal.amber, if resp.hovered() { 0.8 } else { 0.35 })), StrokeKind::Inside);
            let c = pos2(mr.min.x + 36.0, mr.center().y);
            p.circle_filled(c, 18.0, pal.amber);
            icons::paint(&p, Rect::from_center_size(c, vec2(14.0, 14.0)), Icon::Play, pal.on_brand);
            // a decorative waveform, the same for the same generation
            let n = ((mr.width() - 90.0) / 5.0).max(4.0) as usize;
            let mut seed = g.job.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            for i in 0..n {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let h = 8.0 + (seed % 100) as f32 / 100.0 * (mr.height() - 30.0) * (0.4 + 0.6 * ((i as f32 / n as f32) * 3.1).sin().abs());
                let x = mr.min.x + 68.0 + i as f32 * 5.0;
                p.rect_filled(Rect::from_center_size(pos2(x, mr.center().y), vec2(3.0, h)), 1.5, alpha(pal.amber, 0.75));
            }
        } else {
            let (scrubbed, at) = match g.paths.first() {
                Some(path) if g.kind == MediaKind::Video && resp.hovered() => self.scrub_frame(path, mr),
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
                None if g.kind == MediaKind::Video => {
                    p.circle_filled(mr.center(), 22.0, alpha(egui::Color32::BLACK, 0.45));
                    icons::paint(&p, Rect::from_center_size(mr.center() + vec2(1.5, 0.0), vec2(18.0, 18.0)), Icon::Play, egui::Color32::WHITE);
                }
                None => {}
            }
            kit::badge(
                &p,
                pos2(mr.min.x + 8.0, mr.max.y - 8.0),
                Align2::LEFT_BOTTOM,
                &g.kind.label().to_uppercase(),
                egui::Color32::WHITE,
                alpha(egui::Color32::BLACK, 0.55),
            );
        }
        if let Some(item) = item {
            self.reg(&format!("zorg.generation.{}.preview", g.job), mr, "Play in the Source monitor");
            if resp.hovered() {
                self.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                self.actions.push(Action::Preview(item));
            }
            if g.kind != MediaKind::Video || !resp.hovered() {
                resp.on_hover_text("Click to play it in the Source monitor");
            }
        }
    }

    /// The actions under a result: label, icon, enabled, what it does, automation id.
    fn result_pills(&self, g: &Generation) -> Vec<(&'static str, Icon, bool, Action, String)> {
        let Some(&item) = g.items.first() else { return Vec::new() };
        let mut pills = vec![
            ("Add to timeline", Icon::Plus, self.busy.has_seq, Action::Place(item), format!("zorg.generation.{}.place", g.job)),
            ("Play", Icon::Play, true, Action::Preview(item), format!("zorg.generation.{}.play", g.job)),
        ];
        if g.kind != MediaKind::Audio {
            pills.push(("Use as reference", Icon::Link, true, Action::UseAsRef(g.job), format!("zorg.generation.{}.useRef", g.job)));
        }
        pills.push(("Reuse prompt", Icon::Reset, true, Action::Reuse(g.job), format!("zorg.generation.{}.reuse", g.job)));
        pills
    }

    fn pill_width(&self, label: &str) -> f32 {
        self.ui.painter().layout_no_wrap(label.to_string(), Tokens::semibold(10.5), self.pal.text).size().x + 30.0
    }

    /// Where each action goes in rows `cw` wide: (x offset, row).
    fn pill_layout(&self, g: &Generation, cw: f32) -> Vec<(f32, usize)> {
        let (mut x, mut row) = (0.0f32, 0usize);
        self.result_pills(g)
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

    fn action_rows(&self, g: &Generation, cw: f32) -> usize {
        self.pill_layout(g, cw).last().map_or(0, |(_, r)| r + 1)
    }

    /// Under a result: add it to the timeline, play it, use it as a reference, reuse the prompt
    /// (wrapping onto more rows in a narrow panel).
    fn result_actions(&mut self, g: &Generation, at: egui::Pos2, cw: f32) {
        let pal = *self.pal;
        let layout = self.pill_layout(g, cw);
        for ((label, icon, ok, action, id), (dx, row)) in self.result_pills(g).into_iter().zip(layout) {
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
        let inner = Rect::from_min_size(pos2(self.ui.cursor().min.x + 12.0, top + 10.0), vec2(w - 24.0, 2000.0));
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
        let card = Rect::from_min_max(pos2(self.ui.cursor().min.x, top), pos2(self.ui.cursor().min.x + w, used.max.y + 10.0));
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
        let (hr, _) = self.ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
        let hint = "Enter to generate · Shift+Enter for a new line · uses your Zorg credits";
        kit::text_line(self.ui.painter(), pos2(hr.center().x, hr.center().y), Align2::CENTER_CENTER, hint, Tokens::ui(10.0), pal.faint, w);
        self.ui.min_rect().max.y.max(hr.max.y) - top + 4.0
    }

    /// The attached references, small, with their tags or frame roles; what's wrong for the model.
    fn composer_refs(&mut self, model: Option<&Model>) -> Option<String> {
        if self.d.kind == MediaKind::Audio {
            return None;
        }
        let pal = *self.pal;
        let video = self.d.kind == MediaKind::Video;
        let problem = self
            .d
            .refs_problem(model)
            .or_else(|| (!self.d.refs.is_empty() && model.is_some_and(|m| !m.takes_references())).then(|| "This model takes no references".to_string()));
        if self.d.refs.is_empty() {
            return problem;
        }
        let refs = self.d.refs.clone();
        let tags = filmcraft_zorg::reference_tag_list(refs.iter().map(|r| (r.kind(), r.role)));
        let any_roles = refs.iter().any(|r| roles_for(model, r.kind(), video).len() > 1);
        let w = self.width();
        let per_row = ((w + 8.0) / (TILE + 8.0)).floor().max(1.0) as usize;
        let row_h = TILE + if any_roles { 18.0 } else { 0.0 };
        let rows = refs.len().div_ceil(per_row);
        let (area, _) = self.ui.allocate_exact_size(vec2(w, rows as f32 * (row_h + 6.0) - 6.0), Sense::hover());
        let mut edit = None;
        for (n, r) in refs.iter().enumerate() {
            let (c, row) = (n % per_row, n / per_row);
            let tr = Rect::from_min_size(pos2(area.min.x + (TILE + 8.0) * c as f32, area.min.y + (row_h + 6.0) * row as f32), vec2(TILE, TILE));
            let tag = tags.get(n).cloned().flatten();
            edit = self.small_ref(n, r, tag, tr, roles_for(model, r.kind(), video)).or(edit);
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

    /// One reference in the composer: picture, tag badge, remove; role under it when there is a
    /// choice. A click puts its tag in the prompt.
    fn small_ref(&mut self, n: usize, r: &RefDraft, tag: Option<String>, tr: Rect, roles: Vec<ReferenceRole>) -> Option<RefEdit> {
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
        let mut edit = if xresp.clicked() {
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
        if roles.len() > 1 {
            let lr = Rect::from_min_size(pos2(tr.min.x, tr.max.y + 2.0), vec2(TILE, 15.0));
            let name = match r.role {
                ReferenceRole::Reference => "Ref",
                ReferenceRole::FirstFrame => "First",
                ReferenceRole::LastFrame => "Last",
            };
            let rresp = self.ui.interact(lr, egui::Id::unique(("zorg-ref-role", n)), Sense::click());
            let full = role_label(r.role, None);
            kit::a11y(&rresp, egui::Role::Button, true, &format!("Use as: {full}"));
            let fg = if rresp.hovered() { pal.brand } else { pal.dim };
            p.text(pos2(lr.min.x + 1.0, lr.center().y), Align2::LEFT_CENTER, name, Tokens::semibold(9.5), fg);
            icons::paint(&p, Rect::from_center_size(pos2(lr.max.x - 5.0, lr.center().y), vec2(7.0, 7.0)), Icon::ChevronDown, fg);
            self.reg(&format!("zorg.ref.{n}.role"), lr, &format!("Use as: {full}"));
            if rresp.clicked() {
                let i = roles.iter().position(|x| *x == r.role).map_or(0, |i| (i + 1) % roles.len());
                edit = Some(RefEdit::Role(n, roles[i]));
            }
        }
        edit
    }

    /// The prompt: grows with its text; Enter sends. Whether it has the keyboard focus.
    fn prompt_box(&mut self, model: Option<&Model>, refs_ok: bool) -> bool {
        let pal = *self.pal;
        let enhancing = self.busy.enhance.is_some();
        let hint = match self.d.kind {
            MediaKind::Image => "Describe the image… type @image1 to point at a reference",
            MediaKind::Video => "Describe the shot… type @image1 or @video1 to point at a reference",
            MediaKind::Audio => "Type what the voice should say…",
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

    /// The controls under the prompt, wrapping, with Enhance and Send on the right.
    fn toolbar(&mut self, models: &[Model], model: Option<&Model>, refs_ok: bool, error: Option<&str>) {
        let pal = *self.pal;
        let w = self.width();
        let right_w = if self.d.kind == MediaKind::Audio { 46.0 } else { 150.0 };
        let chips = self.chips(model, error.filter(|_| models.is_empty()));
        // lay the chips out left to right, wrapping before the Enhance / Send zone
        let left_w = w - right_w - 8.0;
        let kind_w = 3.0 * 30.0 + kind_label_w(self.d.kind);
        let mut widths: Vec<f32> = vec![34.0, kind_w];
        let painter = self.ui.painter().clone();
        for c in &chips {
            widths.push(chip_width(&painter, c));
        }
        let mut pos: Vec<(f32, usize)> = Vec::new();
        let (mut x, mut row) = (0.0f32, 0usize);
        for cw in &widths {
            if x > 0.0 && x + cw > left_w {
                x = 0.0;
                row += 1;
            }
            pos.push((x, row));
            x += cw + 6.0;
        }
        let rows = row + 1;
        let (area, _) = self.ui.allocate_exact_size(vec2(w, rows as f32 * (CHIP_H + 6.0) - 6.0), Sense::hover());
        let at = |i: usize| {
            let (x, r) = pos[i];
            Rect::from_min_size(pos2(area.min.x + x, area.min.y + r as f32 * (CHIP_H + 6.0)), vec2(widths[i], CHIP_H))
        };
        let mut anchors: HashMap<Menu, Rect> = HashMap::new();
        // attach
        let ar = at(0);
        self.attach_button(ar);
        anchors.insert(Menu::Attach, ar);
        // kind
        self.kind_switch(at(1));
        for (i, c) in chips.iter().enumerate() {
            let r = at(i + 2);
            if let Some(m) = c.menu {
                anchors.insert(m, r);
            }
            self.chip(c, r);
        }
        // Enhance and Send, on the first row's right
        let sr = Rect::from_min_size(pos2(area.max.x - 34.0, area.min.y - 2.0), vec2(34.0, 34.0));
        self.send_button(sr, self.ready(model, refs_ok));
        if self.d.kind != MediaKind::Audio {
            let er = Rect::from_min_size(pos2(sr.min.x - 108.0, area.min.y), vec2(100.0, CHIP_H));
            self.enhance_button(er);
        }
        // the open menu, above its control
        if let Some(m) = self.d.menu
            && let Some(anchor) = anchors.get(&m).copied()
        {
            self.menu_popup(m, anchor, models, model, error);
        }
        let _ = pal;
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
            label: m.map_or_else(|| none.to_string(), |m| m.name.clone()),
            icon: Some(Icon::Sparkle),
            aspect: None,
            menu: Some(Menu::Model),
            toggle: None,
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
            });
        }
        if d.kind != MediaKind::Audio && m.is_some_and(|m| m.resolutions.len() > 1) {
            out.push(Chip { id: "zorg.resolution", label: d.resolution.clone(), icon: None, aspect: None, menu: Some(Menu::Resolution), toggle: None });
        }
        if d.kind == MediaKind::Video {
            out.push(Chip {
                id: "zorg.duration",
                label: secs(d.duration),
                icon: Some(Icon::Stopwatch),
                aspect: None,
                menu: Some(Menu::Duration),
                toggle: None,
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
                });
            }
        }
        if d.kind == MediaKind::Audio {
            let voice = if d.voice.trim().is_empty() { "Default voice".to_string() } else { d.voice.clone() };
            out.push(Chip { id: "zorg.voice", label: voice, icon: Some(Icon::Mic), aspect: None, menu: Some(Menu::Voice), toggle: None });
            out.push(Chip {
                id: "zorg.speed",
                label: format!("{:.2}×", d.speed),
                icon: Some(Icon::Stopwatch),
                aspect: None,
                menu: Some(Menu::Speed),
                toggle: None,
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
        kit::text_line(p, pos2(x, r.center().y), Align2::LEFT_CENTER, &c.label, Tokens::semibold(11.5), fg, label_w);
        if c.menu.is_some() {
            icons::paint(p, Rect::from_center_size(pos2(r.max.x - 13.0, r.center().y), vec2(9.0, 9.0)), Icon::ChevronDown, pal.dim);
        }
        self.reg(c.id, r, &c.label);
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
    fn kind_switch(&mut self, r: Rect) {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        p.rect_filled(r, CHIP_H / 2.0, pal.well);
        p.rect_stroke(r, CHIP_H / 2.0, Stroke::new(1.0, pal.border), StrokeKind::Inside);
        let mut x = r.min.x + 2.0;
        for k in MediaKind::ALL {
            let on = self.d.kind == k;
            let sw = 26.0 + if on { kind_label_w(k) } else { 0.0 };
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
            if on {
                p.text(pos2(sr.min.x + 24.0, sr.center().y), Align2::LEFT_CENTER, k.label(), Tokens::semibold(11.5), hue);
            }
            self.reg(&format!("zorg.kind.{}", k.id()), sr, k.label());
            if resp.hovered() {
                if !on {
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

    fn enhance_button(&mut self, r: Rect) {
        let pal = *self.pal;
        let p = self.ui.painter().clone();
        match self.busy.enhance {
            Some(job) => {
                let resp = self.ui.interact(r, egui::Id::unique("zorg-enhance-stop"), Sense::click());
                kit::a11y(&resp, egui::Role::Button, true, "Stop enhancing");
                kit::gradient_rect(&p, r, CHIP_H / 2.0, alpha(pal.brand, 0.22), alpha(pal.brand2, 0.22));
                kit::dots(self.ui, pos2(r.min.x + 18.0, r.center().y), pal.text);
                p.text(pos2(r.min.x + 34.0, r.center().y), Align2::LEFT_CENTER, "Writing…", Tokens::semibold(11.0), pal.text);
                icons::paint(&p, Rect::from_center_size(pos2(r.max.x - 12.0, r.center().y), vec2(9.0, 9.0)), Icon::Close, pal.dim);
                self.reg("zorg.enhance.cancel", r, "Stop enhancing");
                if resp.clicked() {
                    self.actions.push(Action::CancelJob(job));
                }
            }
            None => {
                let ok = !self.d.prompt.trim().is_empty();
                let resp = self.ui.interact(r, egui::Id::unique("zorg-enhance"), if ok { Sense::click() } else { Sense::hover() });
                kit::a11y(&resp, egui::Role::Button, ok, "Enhance prompt");
                let hover = resp.hovered() && ok;
                p.rect_filled(r, CHIP_H / 2.0, if hover { alpha(pal.brand2, 0.18) } else { pal.well });
                p.rect_stroke(
                    r,
                    CHIP_H / 2.0,
                    Stroke::new(1.0, if ok { alpha(pal.brand2, if hover { 0.9 } else { 0.55 }) } else { pal.border }),
                    StrokeKind::Inside,
                );
                let fg = if ok { lerp(pal.brand2, pal.text, 0.35) } else { pal.faint };
                icons::paint(
                    &p,
                    Rect::from_center_size(pos2(r.min.x + 17.0, r.center().y), vec2(12.0, 12.0)),
                    Icon::Sparkle,
                    if ok { pal.brand2 } else { pal.faint },
                );
                p.text(pos2(r.min.x + 29.0, r.center().y), Align2::LEFT_CENTER, "Enhance", Tokens::semibold(11.5), fg);
                self.reg("zorg.enhance", r, "Enhance prompt");
                if hover {
                    resp.clone().on_hover_text("Rewrite the prompt for this model with your Zorg skills");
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
            resp.clone().on_hover_text(format!("{label} (Enter)"));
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
        let width = match m {
            Menu::Model => 340.0,
            Menu::Attach => 300.0,
            Menu::Speed => 240.0,
            _ => 170.0,
        };
        let frame = egui::Frame::new()
            .fill(lerp(pal.bg, pal.card_hover, 0.9))
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(12.0)
            .inner_margin(8.0)
            .shadow(self.ui.visuals().popup_shadow);
        let area = egui::Area::new(egui::Id::unique(("zorg-menu", format!("{m:?}"))))
            .order(egui::Order::Foreground)
            .pivot(Align2::LEFT_BOTTOM)
            .fixed_pos(pos2(anchor.min.x, anchor.min.y - 6.0))
            .constrain(true);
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
                }
            });
        });
        let rect = shown.response.rect;
        let pressed_outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p) && !anchor.contains(p)));
        if pressed_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.d.menu = None;
        }
    }

    /// Rows of options with a check on the chosen one; the clicked option.
    fn choice_list(&mut self, id: &str, opts: &[String], current: &str, aspect: bool) -> Option<String> {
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
            self.reg(&format!("{id}.{o}"), r, o);
            if resp.clicked() {
                pick = Some(o.clone());
            }
        }
        if pick.is_some() {
            self.d.menu = None;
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
        let mut pick = None;
        egui::ScrollArea::vertical().id_salt("zorg-model-menu").max_height(330.0).show(self.ui, |ui| {
            for (n, m) in models.iter().enumerate() {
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
        egui::ScrollArea::vertical().id_salt("zorg-voice-menu").max_height(300.0).show(self.ui, |ui| {
            let mut cx = cx_with!(self, ui);
            if let Some(v) = cx.choice_list("zorg.voice", &voices, &cur, false) {
                cx.d.voice = v;
            }
        });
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
