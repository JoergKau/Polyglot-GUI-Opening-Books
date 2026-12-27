// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Visual language: palette, typography, fonts and reusable frames.
//!
//! The application uses a single dark palette with a warm gold accent. The
//! constants below are the only colours the rest of the UI should reference;
//! changing a token here updates every screen consistently.
//!
//! `apply` also installs three embedded fonts:
//!
//! * `icons` — monochrome interface glyphs,
//! * `chess` — the knight used by the brand mark,
//! * `pieces` — the Unicode chess symbols used on the explorer board.
//!
//! To add a new reusable surface, prefer a small frame helper in this module
//! over repeating colours and margins in a screen.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals};

/// Window and content background.
pub const BG: Color32 = Color32::from_rgb(11, 13, 18);
/// Navigation rail and activity panel background.
pub const SIDEBAR: Color32 = Color32::from_rgb(15, 18, 25);
/// Floating surfaces such as windows and popups.
pub const PANEL: Color32 = Color32::from_rgb(18, 21, 29);
/// Default card surface.
pub const CARD: Color32 = Color32::from_rgb(22, 26, 35);
/// Card surface while hovered or selected.
pub const CARD_HOVER: Color32 = Color32::from_rgb(28, 33, 44);
/// Text-entry and file-field surface.
pub const INPUT: Color32 = Color32::from_rgb(14, 17, 23);
/// Standard border.
pub const BORDER: Color32 = Color32::from_rgb(38, 44, 58);
/// Low-contrast divider border.
pub const BORDER_SOFT: Color32 = Color32::from_rgb(30, 35, 46);
/// Primary text.
pub const TEXT: Color32 = Color32::from_rgb(232, 235, 242);
/// Secondary text.
pub const MUTED: Color32 = Color32::from_rgb(139, 148, 166);
/// Tertiary text and decorative labels.
pub const FAINT: Color32 = Color32::from_rgb(96, 104, 122);
/// Warm gold accent.
pub const ACCENT: Color32 = Color32::from_rgb(232, 184, 92);
/// Accent while hovered.
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(242, 198, 112);
/// Accent while pressed.
pub const ACCENT_DARK: Color32 = Color32::from_rgb(196, 149, 61);
/// Accent wash for icon tiles and selected surfaces.
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(58, 47, 25);
/// Positive/success state.
pub const SUCCESS: Color32 = Color32::from_rgb(94, 203, 145);
/// Warning state.
pub const WARN: Color32 = Color32::from_rgb(232, 172, 86);
/// Error/destructive state.
pub const DANGER: Color32 = Color32::from_rgb(235, 111, 111);

/// Registers the embedded icon fonts and installs the application style.
///
/// * `icons` contains the monochrome interface glyphs.
/// * `chess` contains the chess-piece glyphs used by the brand mark.
/// * `pieces` contains the symbols U+2654 to U+265F, so that the board looks the
///   same on every system.
pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "icons".to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/icons.ttf"
        ))),
    );
    fonts.font_data.insert(
        "chess".to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/chess.ttf"
        ))),
    );
    fonts.font_data.insert(
        "pieces".to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/pieces.ttf"
        ))),
    );
    fonts.families.insert(
        egui::FontFamily::Name("pieces".into()),
        vec!["pieces".to_owned()],
    );
    fonts.families.insert(
        egui::FontFamily::Name("icons".into()),
        vec!["icons".to_owned()],
    );
    fonts.families.insert(
        egui::FontFamily::Name("chess".into()),
        vec!["chess".to_owned()],
    );
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::ThemePreference::Dark);
    let mut visuals = Visuals::dark();

    visuals.override_text_color = Some(TEXT);
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = INPUT;
    visuals.faint_bg_color = CARD;
    visuals.code_bg_color = INPUT;
    visuals.hyperlink_color = ACCENT;
    visuals.warn_fg_color = WARN;
    visuals.error_fg_color = DANGER;

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(232, 184, 92, 58);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);

    visuals.window_corner_radius = CornerRadius::same(16);
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.menu_corner_radius = CornerRadius::same(10);

    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.weak_bg_fill = CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SOFT);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(10);

    visuals.widgets.inactive.bg_fill = INPUT;
    visuals.widgets.inactive.weak_bg_fill = INPUT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(9);

    visuals.widgets.hovered.bg_fill = CARD_HOVER;
    visuals.widgets.hovered.weak_bg_fill = CARD_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(75, 84, 105));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(9);

    visuals.widgets.active.bg_fill = ACCENT_DARK;
    visuals.widgets.active.weak_bg_fill = ACCENT_DARK;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, BG);
    visuals.widgets.active.corner_radius = CornerRadius::same(9);

    visuals.widgets.open.bg_fill = CARD_HOVER;
    visuals.widgets.open.weak_bg_fill = CARD_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.open.corner_radius = CornerRadius::same(9);

    ctx.global_style_mut(|style| {
        style.visuals = visuals;
        style.spacing.item_spacing = egui::vec2(10.0, 10.0);
        style.spacing.button_padding = egui::vec2(14.0, 7.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.slider_width = 190.0;
        style.spacing.indent = 18.0;
        style.animation_time = 0.14;

        style.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(25.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(12.5, FontFamily::Monospace),
            ),
            (
                TextStyle::Small,
                FontId::new(11.5, FontFamily::Proportional),
            ),
        ]
        .into();
    });
}

/// Large page title style.
pub fn heading(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).size(25.0).strong().color(TEXT)
}

/// Page-description style.
pub fn subheading(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).size(13.5).color(MUTED)
}

/// Form-label style.
pub fn label(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).size(13.0).color(TEXT)
}

/// Supporting-copy style.
pub fn muted(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).size(12.0).color(MUTED)
}

/// Monospace style for paths and diagnostic text.
pub fn mono(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).monospace().size(12.5).color(TEXT)
}

/// Standard card surface used by all tool sections.
pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER_SOFT))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin::same(20))
}

/// Recessed surface for previews and raw reports.
pub fn subtle_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG)
        .stroke(Stroke::new(1.0, BORDER_SOFT))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(14))
}

pub fn accent_text(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).color(ACCENT).strong()
}

/// The font used for monochrome interface glyphs.
pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// The font used for chess-piece glyphs.
pub fn chess_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("chess".into()))
}

/// The font used for the pieces on the explorer board.
pub fn piece_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("pieces".into()))
}

/// A coloured interface glyph.
pub fn icon(glyph: &str, size: f32, color: Color32) -> egui::RichText {
    egui::RichText::new(glyph)
        .family(FontFamily::Name("icons".into()))
        .size(size)
        .color(color)
}

/// Small rounded status badge, e.g. `READY` or a command name.
pub fn tiny_badge(ui: &mut egui::Ui, text: impl Into<String>, color: Color32) {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            color.r(),
            color.g(),
            color.b(),
            28,
        ))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 75),
        ))
        .corner_radius(CornerRadius::same(99))
        .inner_margin(egui::Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.0).color(color).strong());
        });
}
