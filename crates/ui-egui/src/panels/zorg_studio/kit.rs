//! Direct Studio's drawing kit: the palette (theme tokens plus Zorg's teal), gradients, buttons,
//! segmented controls, chips, fields, badges and progress. Surfaces and text come from the theme
//! tokens, so every theme applies; the brand hues are adjusted for light themes.

use egui::{Align2, Color32, CornerRadius, FontId, Mesh, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use filmcraft_zorg::MediaKind;

use crate::icons::{self, Icon};
use crate::theme::{ThemeKind, Tokens};

/// Colours of the panel for the current theme.
#[derive(Clone, Copy)]
pub struct Pal {
    pub brand: Color32,
    pub brand2: Color32,
    pub amber: Color32,
    pub success: Color32,
    pub danger: Color32,
    pub bg: Color32,
    pub card: Color32,
    pub card_hover: Color32,
    pub well: Color32,
    pub border: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub faint: Color32,
    pub on_brand: Color32,
    pub light: bool,
}

pub fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()), m(a.a(), b.a()))
}

pub fn alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (255.0 * a.clamp(0.0, 1.0)) as u8)
}

impl Pal {
    pub fn new(t: &Tokens) -> Pal {
        let light = t.kind == ThemeKind::Light;
        // Zorg teal and a violet partner; deeper on light panels for contrast
        let (brand, brand2, amber) = if light {
            (Color32::from_rgb(0x0D, 0x94, 0x88), Color32::from_rgb(0x6D, 0x28, 0xD9), Color32::from_rgb(0xB4, 0x53, 0x09))
        } else {
            (Color32::from_rgb(0x2D, 0xD4, 0xBF), Color32::from_rgb(0x8B, 0x5C, 0xF6), Color32::from_rgb(0xFB, 0xBF, 0x24))
        };
        Pal {
            brand,
            brand2,
            amber,
            success: if light { Color32::from_rgb(0x15, 0x80, 0x3D) } else { Color32::from_rgb(0x4A, 0xDE, 0x80) },
            danger: t.danger,
            bg: t.panel_bg,
            card: lerp(t.panel_bg, t.text, if light { 0.03 } else { 0.045 }),
            card_hover: lerp(t.panel_bg, t.text, if light { 0.06 } else { 0.08 }),
            well: lerp(t.panel_bg, Color32::BLACK, if light { 0.05 } else { 0.25 }),
            border: lerp(t.panel_bg, t.text, if light { 0.14 } else { 0.12 }),
            text: t.text,
            dim: t.text_dim,
            faint: t.text_faint,
            on_brand: if light { Color32::WHITE } else { Color32::from_rgb(0x0B, 0x12, 0x14) },
            light,
        }
    }

    /// The hue of a media kind (tiles, stripes, icons).
    pub fn kind(&self, k: MediaKind) -> Color32 {
        match (k, self.light) {
            (MediaKind::Image, false) => Color32::from_rgb(0x38, 0xBD, 0xF8),
            (MediaKind::Image, true) => Color32::from_rgb(0x02, 0x84, 0xC7),
            (MediaKind::Video, false) => Color32::from_rgb(0xA7, 0x8B, 0xFA),
            (MediaKind::Video, true) => Color32::from_rgb(0x6D, 0x28, 0xD9),
            (MediaKind::Audio, false) => self.amber,
            (MediaKind::Audio, true) => self.amber,
        }
    }
}

pub fn kind_icon(k: MediaKind) -> Icon {
    match k {
        MediaKind::Image => Icon::Image,
        MediaKind::Video => Icon::Film,
        MediaKind::Audio => Icon::Audio,
    }
}

/// The outline of a rounded rectangle, clockwise from the top-left corner's start.
fn rounded_points(r: Rect, radius: f32) -> Vec<Pos2> {
    let rad = radius.min(r.width() / 2.0).min(r.height() / 2.0).max(0.0);
    let mut pts = Vec::with_capacity(32);
    let corners = [
        (pos2(r.min.x + rad, r.min.y + rad), std::f32::consts::PI),
        (pos2(r.max.x - rad, r.min.y + rad), 1.5 * std::f32::consts::PI),
        (pos2(r.max.x - rad, r.max.y - rad), 0.0),
        (pos2(r.min.x + rad, r.max.y - rad), 0.5 * std::f32::consts::PI),
    ];
    for (c, a0) in corners {
        for i in 0..=6 {
            let a = a0 + (i as f32 / 6.0) * std::f32::consts::FRAC_PI_2;
            pts.push(pos2(c.x + rad * a.cos(), c.y + rad * a.sin()));
        }
    }
    pts
}

/// A rounded rectangle filled with a left-to-right gradient.
pub fn gradient_rect(p: &egui::Painter, r: Rect, radius: f32, left: Color32, right: Color32) {
    let pts = rounded_points(r, radius);
    let mut mesh = Mesh::default();
    let color_at = |x: f32| lerp(left, right, (x - r.min.x) / r.width().max(1.0));
    mesh.colored_vertex(r.center(), color_at(r.center().x));
    for q in &pts {
        mesh.colored_vertex(*q, color_at(q.x));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(mesh));
    // a hairline of the same colours softens the mesh's unantialiased edge
    p.rect_stroke(r, radius, Stroke::new(1.0, alpha(lerp(left, right, 0.5), 0.6)), StrokeKind::Inside);
}

/// A filled circle with a diagonal gradient.
pub fn gradient_circle(p: &egui::Painter, c: Pos2, radius: f32, a: Color32, b: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(c, lerp(a, b, 0.5));
    let n = 40u32;
    for i in 0..n {
        let ang = i as f32 / n as f32 * std::f32::consts::TAU;
        let q = pos2(c.x + radius * ang.cos(), c.y + radius * ang.sin());
        let t = ((q.x - c.x) + (q.y - c.y)) / (4.0 * radius) + 0.5;
        mesh.colored_vertex(q, lerp(a, b, t));
    }
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(mesh));
    p.circle_stroke(c, radius - 0.5, Stroke::new(1.0, alpha(lerp(a, b, 0.5), 0.5)));
}

/// The Zorg mark: a gradient disc (`a` to `b`) with a bold white Z.
/// The app mark in small (a miniature of the app icon): a dark tile with a teal glow, the teal Z
/// wearing the mascot's navy visor with two yellow eyes, and its orange-tipped antennae when there
/// is room. `radius` is half the tile's side.
pub fn logo(p: &egui::Painter, c: Pos2, radius: f32) {
    let tile = Rect::from_center_size(c, egui::vec2(radius * 2.0, radius * 2.0));
    let corner = (radius * 0.45).round().clamp(2.0, 255.0) as u8;
    p.rect_filled(tile, CornerRadius::same(corner), Color32::from_rgb(0x13, 0x1D, 0x22));
    p.circle_filled(c, radius * 0.8, alpha(Color32::from_rgb(0x2B, 0xC4, 0xB8), 0.14));
    let teal = Color32::from_rgb(0x3A, 0xD6, 0xD2);
    let (w, h) = (radius * 0.92, radius * 0.84);
    let zc = pos2(c.x, c.y + radius * 0.07);
    let pts = [
        pos2(zc.x - w / 2.0, zc.y - h / 2.0),
        pos2(zc.x + w / 2.0, zc.y - h / 2.0),
        pos2(zc.x - w / 2.0, zc.y + h / 2.0),
        pos2(zc.x + w / 2.0, zc.y + h / 2.0),
    ];
    // antennae, when the mark is big enough to show them
    if radius >= 15.0 {
        for sgn in [-1.0f32, 1.0] {
            let base = pos2(zc.x + sgn * w * 0.22, zc.y - h / 2.0);
            let tip = pos2(base.x + sgn * radius * 0.16, base.y - radius * 0.34);
            p.line_segment([base, tip], Stroke::new(radius * 0.05, teal));
            p.circle_filled(tip, radius * 0.08, Color32::from_rgb(0xFA, 0xA8, 0x3C));
        }
    }
    let sw = (radius * 0.24).max(1.6);
    p.add(Shape::line(pts.to_vec(), Stroke::new(sw, teal)));
    for q in pts {
        p.circle_filled(q, sw / 2.0, teal);
    }
    // the visor and its eyes
    let vr = Rect::from_center_size(zc, egui::vec2(radius * 1.04, radius * 0.34));
    let vc = (radius * 0.17).round().clamp(1.0, 255.0) as u8;
    p.rect_filled(vr, CornerRadius::same(vc), Color32::from_rgb(0x22, 0x30, 0x68));
    if radius >= 9.0 {
        p.rect_stroke(vr, CornerRadius::same(vc), Stroke::new((radius * 0.035).max(0.8), Color32::from_rgb(0x5B, 0x6C, 0xB0)), StrokeKind::Inside);
    }
    for dx in [-0.2f32, 0.2] {
        p.circle_filled(pos2(zc.x + dx * radius * 1.04, zc.y), radius * 0.11, Color32::from_rgb(0xFF, 0xE8, 0x4D));
    }
}

pub fn logo_on(p: &egui::Painter, c: Pos2, radius: f32, disc: Color32, ink: Color32) {
    p.circle_filled(c, radius, disc);
    logo_z(p, c, radius, ink);
}

fn logo_z(p: &egui::Painter, c: Pos2, radius: f32, ink: Color32) {
    let w = radius * 0.9;
    let h = radius * 0.86;
    let s = Stroke::new((radius * 0.2).max(1.4), ink);
    let tl = pos2(c.x - w / 2.0, c.y - h / 2.0);
    let tr = pos2(c.x + w / 2.0, c.y - h / 2.0);
    let bl = pos2(c.x - w / 2.0, c.y + h / 2.0);
    let br = pos2(c.x + w / 2.0, c.y + h / 2.0);
    p.add(Shape::line(vec![tl, tr, bl, br], s));
}

/// One line of text cut with an ellipsis to `width`.
pub fn text_line(p: &egui::Painter, pos: Pos2, anchor: Align2, text: &str, font: FontId, color: Color32, width: f32) -> Rect {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap.max_width = width.max(8.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    let g = p.layout_job(job);
    let r = anchor.anchor_size(pos, g.size());
    let size = r.size();
    p.galley(r.min, g, color);
    Rect::from_min_size(r.min, size)
}

/// Wrapped text of at most `rows` rows; its height.
pub fn text_block(p: &egui::Painter, pos: Pos2, text: &str, font: FontId, color: Color32, width: f32, rows: usize) -> f32 {
    let mut job = egui::text::LayoutJob::simple(text.to_string(), font, color, width.max(8.0));
    job.wrap.max_rows = rows;
    job.wrap.overflow_character = Some('…');
    let g = p.layout_job(job);
    let h = g.size().y;
    p.galley(pos, g, color);
    h
}

/// A small upper-case section heading with an optional dim note on the right.
pub fn section(ui: &mut Ui, pal: &Pal, title: &str, note: Option<&str>) {
    ui.add_space(6.0);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
    let p = ui.painter();
    p.text(pos2(r.min.x, r.center().y), Align2::LEFT_CENTER, title.to_uppercase(), Tokens::semibold(10.5), pal.faint);
    if let Some(n) = note {
        text_line(p, pos2(r.max.x, r.center().y), Align2::RIGHT_CENTER, n, Tokens::ui(10.5), pal.faint, w * 0.6);
    }
    ui.add_space(4.0);
}

/// Give a drawn control its role and name for screen readers.
pub fn a11y(resp: &Response, kind: egui::Role, enabled: bool, label: &str) {
    let label = label.to_string();
    resp.widget_info(|| egui::WidgetInfo::labeled(kind, enabled, label.clone()));
}

/// The full-width call to action: a brand gradient; a moving sheen while `busy`.
pub fn primary_button(ui: &mut Ui, pal: &Pal, size: egui::Vec2, label: &str, icon: Option<Icon>, enabled: bool, busy: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(size, if enabled && !busy { Sense::click() } else { Sense::hover() });
    a11y(&resp, egui::Role::Button, enabled && !busy, label);
    let p = ui.painter();
    let radius = 8.0;
    if enabled || busy {
        let lift = if resp.hovered() && enabled && !busy { 0.12 } else { 0.0 };
        let (a, b) = (lerp(pal.brand, Color32::WHITE, lift), lerp(pal.brand2, Color32::WHITE, lift));
        gradient_rect(p, r, radius, a, b);
        if busy {
            let t = ui.input(|i| i.time) as f32;
            let x = r.min.x + ((t * 0.9).fract() * 1.6 - 0.3) * r.width();
            let band = Rect::from_min_max(pos2((x - 40.0).max(r.min.x), r.min.y), pos2((x + 40.0).min(r.max.x), r.max.y));
            if band.width() > 0.0 {
                p.rect_filled(band, radius, alpha(Color32::WHITE, 0.14));
            }
            ui.ctx().request_repaint();
        }
    } else {
        p.rect_filled(r, radius, pal.card);
        p.rect_stroke(r, radius, Stroke::new(1.0, pal.border), StrokeKind::Inside);
    }
    let fg = if enabled || busy { Color32::WHITE } else { pal.faint };
    let g = p.layout_no_wrap(label.to_string(), Tokens::semibold(13.5), fg);
    let iw = if icon.is_some() { 20.0 } else { 0.0 };
    let x0 = r.center().x - (iw + g.size().x) / 2.0;
    if let Some(i) = icon {
        icons::paint(p, Rect::from_center_size(pos2(x0 + 7.0, r.center().y), vec2(15.0, 15.0)), i, fg);
    }
    p.galley(pos2(x0 + iw, r.center().y - g.size().y / 2.0), g, fg);
    if resp.hovered() && enabled && !busy {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// A quiet outlined button; `accent` draws it in the brand colour.
pub fn ghost_button(ui: &mut Ui, pal: &Pal, size: egui::Vec2, label: &str, icon: Option<Icon>, enabled: bool, accent: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    a11y(&resp, egui::Role::Button, enabled, label);
    let p = ui.painter();
    let hover = resp.hovered() && enabled;
    let base = if accent { pal.brand } else { pal.text };
    let fg = if enabled { base } else { pal.faint };
    p.rect_filled(
        r,
        7.0,
        if hover {
            if accent { alpha(pal.brand, 0.14) } else { pal.card_hover }
        } else if accent {
            alpha(pal.brand, 0.07)
        } else {
            pal.card
        },
    );
    p.rect_stroke(r, 7.0, Stroke::new(1.0, if accent && enabled { alpha(pal.brand, if hover { 0.9 } else { 0.5 }) } else { pal.border }), StrokeKind::Inside);
    let g = p.layout_no_wrap(label.to_string(), Tokens::semibold(12.0), fg);
    let iw = if icon.is_some() { 18.0 } else { 0.0 };
    let x0 = r.center().x - (iw + g.size().x) / 2.0;
    if let Some(i) = icon {
        icons::paint(p, Rect::from_center_size(pos2(x0 + 6.0, r.center().y), vec2(13.0, 13.0)), i, fg);
    }
    p.galley(pos2(x0 + iw, r.center().y - g.size().y / 2.0), g, fg);
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// A full-width pill switch between options; the clicked index and every segment's rectangle.
pub fn segmented(ui: &mut Ui, pal: &Pal, h: f32, items: &[(&str, Option<Icon>)], selected: usize) -> (Option<usize>, Vec<Rect>) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(r, h / 2.0, pal.well);
    p.rect_stroke(r, h / 2.0, Stroke::new(1.0, pal.border), StrokeKind::Inside);
    let n = items.len().max(1) as f32;
    let seg_w = (r.width() - 6.0) / n;
    let mut clicked = None;
    let mut rects = Vec::new();
    for (i, (label, icon)) in items.iter().enumerate() {
        let sr = Rect::from_min_size(pos2(r.min.x + 3.0 + seg_w * i as f32, r.min.y + 3.0), vec2(seg_w, h - 6.0));
        let resp = ui.interact(sr, egui::Id::unique(("zorg-seg", label, i)), Sense::click());
        a11y(&resp, egui::Role::RadioButton, true, label);
        let on = i == selected;
        if on {
            p.rect_filled(sr.translate(vec2(0.0, 1.0)), (h - 6.0) / 2.0, alpha(Color32::BLACK, if pal.light { 0.06 } else { 0.25 }));
            p.rect_filled(sr, (h - 6.0) / 2.0, pal.card_hover);
            p.rect_stroke(sr, (h - 6.0) / 2.0, Stroke::new(1.0, alpha(pal.brand, 0.55)), StrokeKind::Inside);
        } else if resp.hovered() {
            p.rect_filled(sr, (h - 6.0) / 2.0, alpha(pal.text, 0.05));
        }
        let fg = if on { pal.text } else { pal.dim };
        let g = p.layout_no_wrap(label.to_string(), Tokens::semibold(12.0), fg);
        let iw = if icon.is_some() { 18.0 } else { 0.0 };
        let x0 = sr.center().x - (iw + g.size().x) / 2.0;
        if let Some(ic) = icon {
            icons::paint(&p, Rect::from_center_size(pos2(x0 + 6.0, sr.center().y), vec2(13.0, 13.0)), *ic, if on { pal.brand } else { fg });
        }
        p.galley(pos2(x0 + iw, sr.center().y - g.size().y / 2.0), g, fg);
        if resp.clicked() {
            clicked = Some(i);
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        rects.push(sr);
    }
    (clicked, rects)
}

/// What a chip draws before its label.
#[derive(Clone, Copy)]
pub enum Glyph {
    None,
    /// A tiny frame of the label's aspect ratio (`16:9`).
    Aspect,
}

/// Wrapping chips; the clicked one and every chip's rectangle and label.
pub fn chips(ui: &mut Ui, pal: &Pal, items: &[String], selected: &str, glyph: Glyph) -> (Option<String>, Vec<(Rect, String)>) {
    let mut clicked = None;
    let mut rects = Vec::new();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for it in items {
            let g = ui.painter().layout_no_wrap(it.clone(), Tokens::semibold(11.5), pal.text);
            let gw = if matches!(glyph, Glyph::Aspect) { 18.0 } else { 0.0 };
            let size = vec2(g.size().x + 22.0 + gw, 28.0);
            let (r, resp) = ui.allocate_exact_size(size, Sense::click());
            a11y(&resp, egui::Role::RadioButton, true, it);
            let on = it == selected;
            let p = ui.painter();
            let hover = resp.hovered();
            p.rect_filled(
                r,
                14.0,
                if on {
                    alpha(pal.brand, if pal.light { 0.12 } else { 0.16 })
                } else if hover {
                    pal.card_hover
                } else {
                    pal.card
                },
            );
            p.rect_stroke(r, 14.0, Stroke::new(1.0, if on { pal.brand } else { pal.border }), StrokeKind::Inside);
            let fg = if on { pal.brand } else { pal.text };
            if let Glyph::Aspect = glyph {
                let (aw, ah) = aspect_of(it);
                let s = 12.0 / aw.max(ah);
                let gr = Rect::from_center_size(pos2(r.min.x + 17.0, r.center().y), vec2((aw * s).max(4.0), (ah * s).max(4.0)));
                p.rect_stroke(gr, 2.0, Stroke::new(1.4, fg), StrokeKind::Inside);
            }
            p.text(pos2(r.min.x + 11.0 + gw, r.center().y), Align2::LEFT_CENTER, it, Tokens::semibold(11.5), fg);
            if hover {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                clicked = Some(it.clone());
            }
            rects.push((r, it.clone()));
        }
    });
    (clicked, rects)
}

fn aspect_of(s: &str) -> (f32, f32) {
    let mut it = s.split([':', 'x', '/']).map(|v| v.trim().parse::<f32>().unwrap_or(1.0));
    let a = it.next().unwrap_or(1.0);
    let b = it.next().unwrap_or(1.0);
    if a > 0.0 && b > 0.0 { (a, b) } else { (1.0, 1.0) }
}

/// What a [`field`] shows.
pub struct Field<'a> {
    pub id: &'a str,
    /// Accessible name.
    pub name: &'a str,
    pub hint: &'a str,
    pub icon: Option<Icon>,
    pub password: bool,
}

/// A text field drawn as a rounded well with an optional leading icon and a focus ring.
pub fn field(ui: &mut Ui, pal: &Pal, f: &Field, text: &mut String) -> Response {
    let Field { id, name, hint, icon, password } = *f;
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 36.0), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(r, 8.0, pal.well);
    let x = if let Some(i) = icon {
        icons::paint(&p, Rect::from_center_size(pos2(r.min.x + 16.0, r.center().y), vec2(14.0, 14.0)), i, pal.faint);
        r.min.x + 32.0
    } else {
        r.min.x + 12.0
    };
    let inner = Rect::from_min_max(pos2(x, r.min.y + 2.0), pos2(r.max.x - 10.0, r.max.y - 2.0));
    let te = egui::TextEdit::singleline(text)
        .id_salt(id)
        .frame(egui::Frame::NONE)
        .hint_text(egui::RichText::new(hint).color(pal.faint))
        .password(password)
        .align(egui::Align2::LEFT_CENTER)
        .font(Tokens::ui(13.0))
        .text_color(pal.text)
        .desired_width(inner.width());
    let resp = ui.put(inner, te);
    let resp = crate::widgets::accessible_name(resp, name);
    let focus = resp.has_focus();
    p.rect_stroke(r, 8.0, Stroke::new(if focus { 1.5 } else { 1.0 }, if focus { pal.brand } else { pal.border }), StrokeKind::Inside);
    resp
}

/// A rounded badge whose right edge or left edge sits at `pos`; its rectangle.
pub fn badge(p: &egui::Painter, pos: Pos2, anchor: Align2, text: &str, fg: Color32, bg: Color32) -> Rect {
    let g = p.layout_no_wrap(text.to_string(), Tokens::semibold(10.0), fg);
    let size = vec2(g.size().x + 14.0, 18.0);
    let r = anchor.anchor_size(pos, size);
    p.rect_filled(r, 9.0, bg);
    p.galley(pos2(r.min.x + 7.0, r.center().y - g.size().y / 2.0), g, fg);
    r
}

/// An indeterminate progress bar: a soft band sliding along a track.
pub fn shimmer_bar(ui: &Ui, r: Rect, pal: &Pal, color: Color32) {
    let p = ui.painter();
    p.rect_filled(r, r.height() / 2.0, pal.well);
    let t = ui.input(|i| i.time) as f32;
    let w = r.width() * 0.35;
    let x = r.min.x - w + (t * 0.55).fract() * (r.width() + w);
    let band = Rect::from_min_max(pos2(x.max(r.min.x), r.min.y), pos2((x + w).min(r.max.x), r.max.y));
    if band.width() > 0.5 {
        gradient_rect(p, band, r.height() / 2.0, alpha(color, 0.35), color);
    }
    ui.ctx().request_repaint();
}

/// A determinate progress bar.
pub fn progress_bar(p: &egui::Painter, r: Rect, pal: &Pal, frac: f32) {
    p.rect_filled(r, r.height() / 2.0, pal.well);
    let f = Rect::from_min_size(r.min, vec2(r.width() * frac.clamp(0.0, 1.0), r.height()));
    if f.width() > 1.0 {
        gradient_rect(p, f, r.height() / 2.0, pal.brand, pal.brand2);
    }
}

/// A round check badge (selected tiles).
pub fn check(p: &egui::Painter, c: Pos2, radius: f32, pal: &Pal) {
    p.circle_filled(c, radius, pal.brand);
    let s = radius * 0.5;
    p.add(Shape::line(vec![pos2(c.x - s, c.y), pos2(c.x - s * 0.25, c.y + s * 0.7), pos2(c.x + s, c.y - s * 0.6)], Stroke::new(1.8, pal.on_brand)));
}

/// A square tile for a kind: a soft gradient of its hue with the kind's icon.
pub fn kind_tile(p: &egui::Painter, r: Rect, radius: f32, pal: &Pal, k: MediaKind) {
    let hue = pal.kind(k);
    gradient_rect(p, r, radius, lerp(pal.card, hue, 0.22), lerp(pal.card, hue, 0.08));
    let s = (r.width().min(r.height()) * 0.32).clamp(14.0, 34.0);
    icons::paint(p, Rect::from_center_size(r.center(), vec2(s, s)), kind_icon(k), alpha(hue, 0.95));
}

/// A picture fitted (cover) into `r` with rounded corners.
pub fn image_cover(p: &egui::Painter, r: Rect, radius: f32, tex: &egui::TextureHandle) {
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
    let shape = egui::epaint::RectShape::filled(r, CornerRadius::same(radius.round() as u8), Color32::WHITE).with_texture(tex.id(), uv);
    p.add(shape);
}

/// A row of three pulsing dots (waiting).
pub fn dots(ui: &Ui, c: Pos2, color: Color32) {
    let t = ui.input(|i| i.time) as f32;
    for i in 0..3 {
        let ph = ((t * 3.0 - i as f32 * 0.6).sin() + 1.0) / 2.0;
        ui.painter().circle_filled(pos2(c.x + (i as f32 - 1.0) * 7.0, c.y), 2.0 + ph, alpha(color, 0.35 + 0.65 * ph));
    }
    ui.ctx().request_repaint();
}
