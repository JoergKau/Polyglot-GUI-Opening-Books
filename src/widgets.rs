// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Reusable controls shared by the four screens.
//!
//! The widgets here intentionally own no application state. They take plain
//! values and paths, return a `bool` when something changed, and paint with the
//! tokens from [`crate::theme`]. This keeps screens declarative and makes new
//! controls easy to test visually in isolation.
//!
//! The most important control is [`file_field`]: it provides drag-and-drop,
//! browse/save dialogs, a clear button and keyboard-friendly hit areas. Reuse it
//! for every path input so behaviour stays consistent.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Vec2,
};

use crate::theme;

/// File categories with their dialog filters, hints and icon glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Pgn,
    Book,
    Text,
}

impl FileKind {
    pub fn filter_name(self) -> &'static str {
        match self {
            FileKind::Pgn => "PGN games",
            FileKind::Book => "Polyglot books",
            FileKind::Text => "Text files",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            FileKind::Pgn => "pgn",
            FileKind::Book => "bin",
            FileKind::Text => "txt",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            FileKind::Pgn => "Drop a PGN file here, or click to browse",
            FileKind::Book => "Drop a Polyglot .bin book here, or click to browse",
            FileKind::Text => "Choose an output text file",
        }
    }

    /// A glyph from the embedded icon font.
    pub fn icon_glyph(self) -> &'static str {
        match self {
            FileKind::Pgn => "\u{e01d}",  // list
            FileKind::Book => "\u{e03b}", // book
            FileKind::Text => "\u{e056}", // download
        }
    }
}

/// Whether the browse action opens an existing file or chooses a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldMode {
    Open,
    Save,
}

fn draw_file_icon(painter: &egui::Painter, center: Pos2, kind: FileKind) {
    painter.text(
        center,
        Align2::CENTER_CENTER,
        kind.icon_glyph(),
        theme::icon_font(21.0),
        theme::ACCENT,
    );
}

fn choose_file(kind: FileKind, mode: FieldMode, current: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().add_filter(kind.filter_name(), &[kind.extension()]);
    if let Some(path) = current {
        if let Some(parent) = path.parent() {
            if parent.is_dir() {
                dialog = dialog.set_directory(parent);
            }
        }
        if let Some(name) = path.file_name() {
            dialog = dialog.set_file_name(name.to_string_lossy());
        }
    }
    match mode {
        FieldMode::Open => dialog.pick_file(),
        FieldMode::Save => dialog.save_file(),
    }
}

/// A roomy file field that supports browsing, drag-and-drop and clearing.
///
/// `pending_drop` is shared between all fields on the active screen. A field
/// consumes the dropped path only when the pointer is inside its rectangle;
/// the screen's fallback then routes an unmatched drop to its primary input.
///
/// Returns `true` when the path changed during this frame.
pub fn file_field(
    ui: &mut egui::Ui,
    label: &str,
    path: &mut String,
    kind: FileKind,
    mode: FieldMode,
    pending_drop: &mut Option<PathBuf>,
) -> bool {
    let mut changed = false;
    if !label.is_empty() {
        ui.label(theme::muted(label));
    }

    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 52.0), Sense::click());
    let drop_hovered = pending_drop.is_some() && ui.rect_contains_pointer(rect);

    if drop_hovered {
        if let Some(dropped) = pending_drop.take() {
            *path = dropped.display().to_string();
            changed = true;
        }
    }

    let fill = if drop_hovered {
        theme::ACCENT_SOFT
    } else if response.hovered() {
        theme::CARD_HOVER
    } else {
        theme::INPUT
    };
    let border = if drop_hovered {
        theme::ACCENT
    } else if response.hovered() {
        Color32::from_rgb(68, 77, 97)
    } else {
        theme::BORDER
    };

    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(11),
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    draw_file_icon(
        painter,
        Pos2::new(rect.left() + 24.0, rect.center().y),
        kind,
    );

    let text_left = rect.left() + 48.0;
    let text_right = (rect.right() - 100.0).max(text_left + 20.0);
    let text_painter = painter.with_clip_rect(Rect::from_min_max(
        Pos2::new(text_left, rect.top()),
        Pos2::new(text_right, rect.bottom()),
    ));
    let has_path = !path.trim().is_empty();
    if has_path {
        let path_ref = Path::new(path);
        let name = path_ref
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        let parent = path_ref
            .parent()
            .map(|parent| parent.display().to_string())
            .unwrap_or_default();
        text_painter.text(
            Pos2::new(text_left, rect.center().y - 9.0),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(13.0),
            theme::TEXT,
        );
        if !parent.is_empty() {
            text_painter.text(
                Pos2::new(text_left, rect.center().y + 9.0),
                Align2::LEFT_CENTER,
                compact_path(&parent),
                FontId::proportional(11.0),
                theme::MUTED,
            );
        }
    } else {
        let hint = if mode == FieldMode::Save {
            match kind {
                FileKind::Pgn => "Choose an output PGN path",
                FileKind::Book => "Choose an output .bin book path",
                FileKind::Text => "Choose an output .txt path",
            }
        } else {
            kind.hint()
        };
        text_painter.text(
            Pos2::new(text_left, rect.center().y),
            Align2::LEFT_CENTER,
            hint,
            FontId::proportional(12.5),
            theme::MUTED,
        );
    }

    let clear_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 76.0, rect.center().y),
        Vec2::new(20.0, 20.0),
    );
    if has_path {
        let clear_hovered = ui.rect_contains_pointer(clear_rect);
        painter.text(
            clear_rect.center(),
            Align2::CENTER_CENTER,
            "×",
            FontId::proportional(15.0),
            if clear_hovered {
                theme::DANGER
            } else {
                theme::FAINT
            },
        );
    }

    painter.text(
        Pos2::new(rect.right() - 24.0, rect.center().y),
        Align2::RIGHT_CENTER,
        if mode == FieldMode::Open {
            "Browse"
        } else {
            "Save as"
        },
        FontId::proportional(11.5),
        theme::ACCENT,
    );

    if response.clicked() {
        if has_path && ui.rect_contains_pointer(clear_rect) {
            path.clear();
            changed = true;
        } else if let Some(selected) = choose_file(
            kind,
            mode,
            if has_path {
                Some(Path::new(path))
            } else {
                None
            },
        ) {
            *path = selected.display().to_string();
            changed = true;
        }
    }

    changed
}

fn compact_path(path: &str) -> String {
    const MAX: usize = 64;
    if path.chars().count() <= MAX {
        return path.to_owned();
    }
    let suffix: String = path
        .chars()
        .rev()
        .take(MAX - 3)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("…{suffix}")
}

/// Compact heading block used at the top of a card.
pub fn section_heading(ui: &mut egui::Ui, title: &str, subtitle: Option<&str>) {
    ui.label(RichText::new(title).size(15.0).strong().color(theme::TEXT));
    if let Some(subtitle) = subtitle {
        ui.label(theme::muted(subtitle));
    }
}

/// Full-width card container with consistent padding and surface colour.
pub fn card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    theme::card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        add_contents(ui);
    });
}

/// Accent-filled call-to-action button spanning the available width.
pub fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let width = ui.available_width();
    if enabled {
        ui.scope(|ui| {
            let widgets = &mut ui.style_mut().visuals.widgets;
            for visual in [
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
            ] {
                visual.bg_stroke = Stroke::NONE;
                visual.fg_stroke = Stroke::new(1.0, theme::BG);
            }
            widgets.inactive.bg_fill = theme::ACCENT;
            widgets.inactive.weak_bg_fill = theme::ACCENT;
            widgets.hovered.bg_fill = theme::ACCENT_HOVER;
            widgets.hovered.weak_bg_fill = theme::ACCENT_HOVER;
            widgets.active.bg_fill = theme::ACCENT_DARK;
            widgets.active.weak_bg_fill = theme::ACCENT_DARK;
            ui.add(
                egui::Button::new(RichText::new(text).size(14.0).strong())
                    .min_size(Vec2::new(width, 42.0))
                    .corner_radius(10),
            )
        })
        .inner
    } else {
        // A disabled action should still read as the next step, without
        // pretending to be clickable.
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 42.0), Sense::hover());
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(10),
            theme::INPUT,
            Stroke::new(1.0, theme::BORDER_SOFT),
            StrokeKind::Inside,
        );
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(14.0),
            theme::FAINT,
        );
        response
    }
}

/// Neutral secondary action button.
pub fn secondary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let width = ui.available_width();
    ui.add_sized(
        Vec2::new(width, 40.0),
        egui::Button::new(RichText::new(text).size(13.0).color(theme::TEXT))
            .fill(theme::CARD)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .corner_radius(9),
    )
}

/// Destructive/cancel button with a red-tinted surface.
pub fn danger_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(13.0).color(theme::DANGER).strong())
            .fill(Color32::from_rgba_unmultiplied(235, 111, 111, 18))
            .stroke(Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(235, 111, 111, 80),
            ))
            .corner_radius(8),
    )
}

/// Horizontal segmented control. Returns `true` when the selection changed.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    selected: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        for (value, label) in options {
            let is_selected = *selected == *value;
            let text = RichText::new(*label)
                .size(12.0)
                .strong()
                .color(if is_selected { theme::BG } else { theme::MUTED });
            let button = egui::Button::new(text)
                .fill(if is_selected {
                    theme::ACCENT
                } else {
                    theme::INPUT
                })
                .stroke(Stroke::new(
                    1.0,
                    if is_selected {
                        theme::ACCENT
                    } else {
                        theme::BORDER
                    },
                ))
                .corner_radius(8);
            if ui.add(button).clicked() {
                *selected = *value;
                changed = true;
            }
        }
    });
    changed
}

/// Tinted information note with a status dot.
pub fn note(ui: &mut egui::Ui, text: impl Into<String>, color: Color32) {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            color.r(),
            color.g(),
            color.b(),
            16,
        ))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 52),
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(13, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.5, color);
                ui.label(
                    RichText::new(text.into())
                        .size(12.0)
                        .color(color.gamma_multiply(1.4)),
                );
            });
        });
}

/// Compact metric tile used in result summaries.
pub fn stat_card(ui: &mut egui::Ui, value: &str, label: &str, color: Color32, width: f32) {
    egui::Frame::new()
        .fill(theme::BG)
        .stroke(Stroke::new(1.0, theme::BORDER_SOFT))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(width - 28.0);
            ui.label(RichText::new(value).size(22.0).strong().color(color));
            ui.label(RichText::new(label).size(11.0).color(theme::MUTED));
        });
}

/// Right-aligned label/value row for detail lists.
pub fn key_value(ui: &mut egui::Ui, label: &str, value: impl Into<String>) {
    let value = value.into();
    ui.horizontal(|ui| {
        let (label_rect, _) = ui.allocate_exact_size(Vec2::new(170.0, 16.0), Sense::hover());
        ui.painter().text(
            label_rect.left_center(),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.0),
            theme::MUTED,
        );
        ui.add(
            egui::Label::new(RichText::new(value).size(12.0).color(theme::TEXT).strong())
                .truncate(),
        );
    });
}

/// Formats a byte count with binary units.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes, UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Formats a duration for result cards and the activity panel.
pub fn human_duration(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs_f64();
    if seconds < 1.0 {
        format!("{} ms", duration.as_millis())
    } else if seconds < 60.0 {
        format!("{seconds:.1} s")
    } else {
        let minutes = (seconds / 60.0).floor();
        let rest = seconds - minutes * 60.0;
        format!("{minutes:.0}m {rest:.0}s")
    }
}
