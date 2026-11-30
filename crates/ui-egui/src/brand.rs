//! ZorgDramaStudio's name, its credit to FilmCraft, and its wordmark: the Zorg mark and the name,
//! drawn in code (no image assets).
//!
//! ZorgDramaStudio is ZorgSocial's open-source video editor, a fork of FilmCraft by the ArtCraft
//! team. The ArtCraft name and logos are the ArtCraft team's trademarks and are not used here
//! (`NOTICE`); the credit below says, in plain text, what this work is based on.

use egui::{Align2, Color32, Rect, pos2};

/// The product name shown in titles, menus and dialogs.
pub const APP_NAME: &str = "ZorgDramaStudio";

/// The plain-text credit to the project this editor is based on.
pub const CREDIT: &str = "Based on FilmCraft by the ArtCraft team and the FilmCraft contributors.";

/// Zorg teal and its violet partner (the mark's gradient).
pub const TEAL: Color32 = Color32::from_rgb(0x2D, 0xD4, 0xBF);
pub const VIOLET: Color32 = Color32::from_rgb(0x8B, 0x5C, 0xF6);

/// Draw the wordmark `height` points tall with its left edge at `left_center` (vertically
/// centred): the Zorg mark, then "Zorg" in teal and "DramaStudio" in the text colour. Returns the
/// drawn rect.
pub fn paint_wordmark(ui: &egui::Ui, left_center: egui::Pos2, height: f32, dark: bool) -> Option<Rect> {
    let p = ui.painter();
    let radius = height / 2.0;
    let c = pos2(left_center.x + radius, left_center.y);
    crate::panels::zorg_studio::kit::logo(p, c, radius, TEAL, VIOLET);
    let font = crate::theme::Tokens::semibold(height * 0.78);
    let ink = if dark { Color32::from_rgb(0xF4, 0xF6, 0xF8) } else { Color32::from_rgb(0x14, 0x18, 0x1C) };
    let zorg = p.layout_no_wrap("Zorg".into(), font.clone(), if dark { TEAL } else { Color32::from_rgb(0x0D, 0x94, 0x88) });
    let rest = p.layout_no_wrap("DramaStudio".into(), font, ink);
    let x = c.x + radius + height * 0.35;
    let zr = Align2::LEFT_CENTER.anchor_size(pos2(x, left_center.y), zorg.size());
    let rr = Align2::LEFT_CENTER.anchor_size(pos2(zr.max.x, left_center.y), rest.size());
    let end = rr.max.x;
    p.galley(zr.min, zorg, ink);
    p.galley(rr.min, rest, ink);
    Some(Rect::from_min_max(pos2(left_center.x, left_center.y - height / 2.0), pos2(end, left_center.y + height / 2.0)))
}
