// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Interactive book explorer: a board next to the stored moves of a position.
//!
//! [`Explorer`] owns the loaded book and the line being explored. It never
//! touches the disk: loading a book is requested through [`ExplorerAction`] and
//! done by a background job, like every other operation.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke,
    StrokeKind, Vec2,
};
use shakmaty::fen::Fen;
use shakmaty::san::SanPlus;
use shakmaty::{
    CastlingSide, Chess, Color, EnPassantMode, File, Move, Position, Rank, Role, Square,
};

use crate::book::{self, BookIndex, PositionEntries};
use crate::theme;
use crate::widgets::{self, FieldMode, FileKind};

const LIGHT_SQUARE: Color32 = Color32::from_rgb(222, 206, 176);
const DARK_SQUARE: Color32 = Color32::from_rgb(158, 124, 82);
const LAST_MOVE: Color32 = Color32::from_rgba_premultiplied(88, 96, 20, 110);
const SELECTION: Color32 = Color32::from_rgba_premultiplied(24, 88, 48, 130);

/// Work that the application has to do for the explorer.
pub(crate) enum ExplorerAction {
    /// Load the book at this path in the background.
    Load(PathBuf),
}

/// One move of the explored line.
struct Step {
    mv: Move,
    san: String,
    after: Chess,
}

/// State of the explorer screen.
pub(crate) struct Explorer {
    /// Path shown in the file field.
    pub(crate) path: String,
    /// The loaded book and the file it came from.
    book: Option<(BookIndex, PathBuf)>,
    start: Chess,
    steps: Vec<Step>,
    /// Number of `steps` that lead to the shown position.
    cursor: usize,
    flipped: bool,
    selected: Option<Square>,
    /// Move under the pointer in the move list.
    hovered: Option<Move>,
    fen: String,
    fen_error: Option<String>,
}

impl Default for Explorer {
    fn default() -> Self {
        let mut explorer = Self {
            path: String::new(),
            book: None,
            start: Chess::default(),
            steps: Vec::new(),
            cursor: 0,
            flipped: false,
            selected: None,
            hovered: None,
            fen: String::new(),
            fen_error: None,
        };
        explorer.position_changed();
        explorer
    }
}

impl Explorer {
    /// Installs a freshly loaded book. The explored line is kept, so two books
    /// can be compared at the same position.
    pub(crate) fn open(&mut self, index: BookIndex, path: PathBuf) {
        self.path = path.display().to_string();
        self.book = Some((index, path));
    }

    /// The loaded file, if any.
    pub(crate) fn loaded(&self) -> Option<&Path> {
        self.book.as_ref().map(|(_, path)| path.as_path())
    }

    /// Forgets the loaded book, for example because its file was replaced.
    pub(crate) fn close(&mut self) {
        self.book = None;
    }

    /// The position on the board.
    fn position(&self) -> &Chess {
        match self.cursor {
            0 => &self.start,
            cursor => &self.steps[cursor - 1].after,
        }
    }

    /// What the book stores for the shown position.
    fn entries(&self) -> PositionEntries {
        match &self.book {
            Some((index, _)) => index.entries_at(self.position()),
            None => PositionEntries::default(),
        }
    }

    fn position_changed(&mut self) {
        self.selected = None;
        self.hovered = None;
        self.fen_error = None;
        self.fen = Fen::from_position(self.position(), EnPassantMode::Legal).to_string();
    }

    /// Plays a legal move. Repeating the next move of the line keeps its rest.
    fn play(&mut self, mv: Move) {
        if self.steps.get(self.cursor).is_none_or(|step| step.mv != mv) {
            let mut after = self.position().clone();
            let san = SanPlus::from_move_and_play_unchecked(&mut after, mv).to_string();
            self.steps.truncate(self.cursor);
            self.steps.push(Step { mv, san, after });
        }
        self.go_to(self.cursor + 1);
    }

    fn go_to(&mut self, cursor: usize) {
        self.cursor = cursor.min(self.steps.len());
        self.position_changed();
    }

    /// Starts a new line from the position typed into the FEN field.
    fn apply_fen(&mut self) {
        match book::parse_fen(&self.fen) {
            Ok(position) => {
                self.start = position;
                self.steps.clear();
                self.go_to(0);
            }
            Err(error) => self.fen_error = Some(error.to_string()),
        }
    }

    /// Handles a click on a board square: select a piece, then its target.
    fn click(&mut self, square: Square, entries: &PositionEntries) {
        if let Some(mv) = self
            .selected
            .and_then(|from| self.move_between(from, square, entries))
        {
            self.play(mv);
            return;
        }
        let own_piece = self
            .position()
            .board()
            .color_at(square)
            .is_some_and(|color| color == self.position().turn());
        self.selected = (own_piece && self.selected != Some(square)).then_some(square);
    }

    /// Finds the legal move between two squares.
    ///
    /// A promotion uses the piece that the book prefers, or else a queen. The
    /// other choices are available from the move list if the book has them.
    fn move_between(&self, from: Square, to: Square, entries: &PositionEntries) -> Option<Move> {
        let mut moves: Vec<Move> = self
            .position()
            .legal_moves()
            .iter()
            .copied()
            .filter(|mv| mv.from() == Some(from))
            .collect();
        // In Chess960 a king step can end where castling ends; the step wins.
        moves.sort_by_key(|mv| matches!(mv, Move::Castle { .. }));
        moves.retain(|mv| destination(mv) == to || mv.to() == to);
        if moves.iter().any(|mv| mv.promotion().is_some()) {
            return entries
                .moves
                .iter()
                .map(|(mv, _)| mv)
                .find(|mv| moves.contains(mv))
                .or_else(|| moves.iter().find(|mv| mv.promotion() == Some(Role::Queen)))
                .copied();
        }
        moves.first().copied()
    }

    /// Draws the screen. `busy` disables loading while another job is running.
    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, busy: bool) -> Option<ExplorerAction> {
        self.handle_keys(ui.ctx());
        let mut action = None;
        // The board and its buttons should fit into the window without scrolling.
        let visible = ui.clip_rect().height();
        widgets::card(ui, |ui| {
            let gap = 20.0;
            let width = ui.available_width();
            let board_size = (visible - 100.0).clamp(280.0, (width * 0.58).clamp(280.0, 620.0));
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.vertical(|ui| {
                    ui.set_width(board_size);
                    self.board(ui, board_size);
                    ui.add_space(4.0);
                    self.navigation(ui);
                });
                ui.vertical(|ui| {
                    ui.set_width(width - board_size - gap);
                    action = self.book_field(ui, busy);
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .id_salt("book_moves")
                        .max_height((board_size - 150.0).max(160.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| self.move_list(ui));
                });
            });
            ui.add_space(6.0);
            self.notation(ui);
            ui.add_space(6.0);
            self.fen_field(ui);
        });
        action
    }

    fn book_field(&mut self, ui: &mut egui::Ui, busy: bool) -> Option<ExplorerAction> {
        let changed = widgets::file_field(ui, "", &mut self.path, FileKind::Book, FieldMode::Open);
        if changed {
            self.close();
        }
        if let Some((index, _)) = &self.book {
            ui.label(theme::muted(format!(
                "{} entries in {} positions · {}",
                index.entries,
                index.distinct_positions,
                widgets::human_bytes(index.file_size)
            )));
            return None;
        }
        let path = PathBuf::from(self.path.trim());
        if path.as_os_str().is_empty() {
            return None;
        }
        // A newly chosen book opens without a second click.
        let open = widgets::primary_button(ui, "Open Book", !busy).clicked();
        (open || (changed && !busy)).then_some(ExplorerAction::Load(path))
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pressed = |key| ctx.input(|input| input.modifiers.is_none() && input.key_pressed(key));
        if pressed(egui::Key::ArrowLeft) {
            self.go_to(self.cursor.saturating_sub(1));
        }
        if pressed(egui::Key::ArrowRight) {
            self.go_to(self.cursor + 1);
        }
        if pressed(egui::Key::Home) {
            self.go_to(0);
        }
        if pressed(egui::Key::End) {
            self.go_to(self.steps.len());
        }
        if pressed(egui::Key::F) {
            self.flipped = !self.flipped;
        }
    }

    fn board(&mut self, ui: &mut egui::Ui, size: f32) {
        let entries = self.entries();
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
        let view = BoardView {
            rect,
            flipped: self.flipped,
        };
        let painter = ui.painter_at(rect);
        let position = self.position().clone();

        for square in Square::ALL {
            let cell = view.cell(square);
            let light = square.is_light();
            painter.rect_filled(cell, 0.0, if light { LIGHT_SQUARE } else { DARK_SQUARE });
            let coordinate = if light { DARK_SQUARE } else { LIGHT_SQUARE };
            let font = FontId::proportional(cell.width() * 0.2);
            if square.rank()
                == if self.flipped {
                    Rank::Eighth
                } else {
                    Rank::First
                }
            {
                painter.text(
                    cell.right_bottom() - Vec2::new(3.0, 1.0),
                    Align2::RIGHT_BOTTOM,
                    square.file().char(),
                    font.clone(),
                    coordinate,
                );
            }
            if square.file() == if self.flipped { File::H } else { File::A } {
                painter.text(
                    cell.left_top() + Vec2::new(3.0, 1.0),
                    Align2::LEFT_TOP,
                    square.rank().char(),
                    font,
                    coordinate,
                );
            }
        }

        if let Some(step) = self.cursor.checked_sub(1).map(|last| &self.steps[last]) {
            for square in [step.mv.from(), Some(destination(&step.mv))]
                .into_iter()
                .flatten()
            {
                painter.rect_filled(view.cell(square), 0.0, LAST_MOVE);
            }
        }
        if let Some(from) = self.selected {
            painter.rect_filled(view.cell(from), 0.0, SELECTION);
        }

        for (square, piece) in position.board().clone() {
            draw_piece(&painter, view.cell(square), piece.role, piece.color);
        }

        // The strongest book moves, or only the one under the pointer.
        let total: f32 = entries.moves.iter().map(|&(_, w)| f32::from(w)).sum();
        for (mv, weight) in entries.moves.iter().take(4).rev() {
            if self.hovered.is_none() && self.selected.is_none() && total > 0.0 {
                let share = f32::from(*weight) / total;
                draw_arrow(&painter, &view, mv, 0.25 + 0.55 * share);
            }
        }
        if let Some(mv) = &self.hovered {
            draw_arrow(&painter, &view, mv, 0.9);
        }

        if let Some(from) = self.selected {
            for mv in position.legal_moves().iter() {
                if mv.from() == Some(from) {
                    let cell = view.cell(destination(mv));
                    painter.circle_filled(cell.center(), cell.width() * 0.14, SELECTION);
                }
            }
        }

        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Chess board"));
        if response.clicked() {
            if let Some(square) = response
                .interact_pointer_pos()
                .and_then(|pointer| view.square_at(pointer))
            {
                self.click(square, &entries);
            }
        }
    }

    fn navigation(&mut self, ui: &mut egui::Ui) {
        let at_start = self.cursor == 0;
        let at_end = self.cursor == self.steps.len();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if icon_button(ui, "\u{e035}", "Start of line (Home)", !at_start) {
                self.go_to(0);
            }
            if icon_button(ui, "\u{e027}", "Previous move (Left arrow)", !at_start) {
                self.go_to(self.cursor - 1);
            }
            if icon_button(ui, "\u{e026}", "Next move (Right arrow)", !at_end) {
                self.go_to(self.cursor + 1);
            }
            if icon_button(ui, "\u{e034}", "End of line (End)", !at_end) {
                self.go_to(self.steps.len());
            }
            if icon_button(ui, "\u{e020}", "Flip board (F)", true) {
                self.flipped = !self.flipped;
            }
            if icon_button(ui, "\u{e02a}", "Back to the starting position", true) {
                self.fen.clear();
                self.apply_fen();
            }
        });
    }

    fn move_list(&mut self, ui: &mut egui::Ui) {
        // Read again: the board or a button may just have changed the position.
        let entries = self.entries();
        let white = self.position().turn().is_white();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
            ui.painter().circle(
                dot.center(),
                5.0,
                if white {
                    Color32::WHITE
                } else {
                    Color32::BLACK
                },
                Stroke::new(1.0, theme::MUTED),
            );
            ui.label(theme::label(if white {
                "White to move"
            } else {
                "Black to move"
            }));
        });

        self.hovered = None;
        let Some((index, _)) = &self.book else {
            ui.label(theme::muted(
                "Open a book to see its moves. The board already works without one.",
            ));
            return;
        };
        if entries.moves.is_empty() {
            ui.label(theme::muted(if self.position().legal_moves().is_empty() {
                "The game is over in this position."
            } else {
                "This position is not in the book."
            }));
        }
        let total: u32 = entries.moves.iter().map(|&(_, w)| u32::from(w)).sum();
        let mut chosen = None;
        for (mv, weight) in &entries.moves {
            let mut child = self.position().clone();
            let san = SanPlus::from_move_and_play_unchecked(&mut child, *mv).to_string();
            let row = MoveRow {
                san,
                share: if total == 0 {
                    0.0
                } else {
                    f32::from(*weight) / total as f32
                },
                weight: *weight,
                continues: index.has_book_moves(&child),
            };
            let response = row.ui(ui);
            if response.hovered() {
                self.hovered = Some(*mv);
            }
            if response.clicked() {
                chosen = Some(*mv);
            }
        }
        if !entries.moves.is_empty() {
            ui.label(theme::muted(format!(
                "{} move{} · total weight {total}",
                entries.moves.len(),
                if entries.moves.len() == 1 { "" } else { "s" },
            )));
        }
        if entries.illegal > 0 {
            ui.label(
                RichText::new(format!(
                    "{} stored record(s) are not legal in this position.",
                    entries.illegal
                ))
                .size(11.5)
                .color(theme::WARN),
            );
        }
        if let Some(mv) = chosen {
            self.play(mv);
        }
    }

    /// The explored line; every move can be clicked.
    fn notation(&mut self, ui: &mut egui::Ui) {
        if self.steps.is_empty() {
            ui.label(theme::muted(
                "Click a move in the list, or move a piece on the board.",
            ));
            return;
        }
        let mut target = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
            let mut before = &self.start;
            for (index, step) in self.steps.iter().enumerate() {
                if before.turn().is_white() {
                    ui.label(theme::muted(format!("{}.", before.fullmoves())));
                } else if index == 0 {
                    ui.label(theme::muted(format!("{}...", before.fullmoves())));
                }
                let current = index + 1 == self.cursor;
                let text = RichText::new(&step.san).size(12.5).color(if current {
                    theme::BG
                } else if index < self.cursor {
                    theme::TEXT
                } else {
                    theme::FAINT
                });
                let button = egui::Button::new(text)
                    .fill(if current {
                        theme::ACCENT
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(Stroke::NONE)
                    .corner_radius(5);
                ui.scope(|ui| {
                    ui.spacing_mut().button_padding = Vec2::new(5.0, 2.0);
                    if ui.add(button).clicked() {
                        target = Some(index + 1);
                    }
                });
                before = &step.after;
            }
        });
        if let Some(cursor) = target {
            self.go_to(cursor);
        }
    }

    fn fen_field(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::muted("FEN"));
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 150.0).max(120.0);
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.fen)
                    .desired_width(width)
                    .font(FontId::monospace(11.5))
                    .hint_text("Paste a position and press Enter"),
            );
            let entered =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if ui.button("Set").clicked() || entered {
                self.apply_fen();
            }
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(self.fen.clone());
            }
        });
        if let Some(error) = &self.fen_error {
            ui.label(RichText::new(error).size(11.5).color(theme::DANGER));
        }
    }
}

/// Where the moving piece ends up. For castling this is the king's square, not
/// the rook's square that the book format stores.
fn destination(mv: &Move) -> Square {
    match *mv {
        Move::Castle { king, rook } => {
            let side = if rook > king {
                CastlingSide::KingSide
            } else {
                CastlingSide::QueenSide
            };
            Square::from_coords(side.king_to_file(), king.rank())
        }
        _ => mv.to(),
    }
}

/// Maps squares to screen rectangles and back.
struct BoardView {
    rect: Rect,
    flipped: bool,
}

impl BoardView {
    fn cell(&self, square: Square) -> Rect {
        let size = self.rect.width() / 8.0;
        let (file, rank) = (square.file().to_u32(), square.rank().to_u32());
        let (column, row) = if self.flipped {
            (7 - file, rank)
        } else {
            (file, 7 - rank)
        };
        Rect::from_min_size(
            self.rect.min + Vec2::new(column as f32, row as f32) * size,
            Vec2::splat(size),
        )
    }

    fn square_at(&self, point: Pos2) -> Option<Square> {
        Square::ALL
            .into_iter()
            .find(|square| self.cell(*square).contains(point))
    }
}

/// Draws a piece from two glyphs of the bundled symbol font: the solid shape
/// and, on top of it, the outline.
fn draw_piece(painter: &egui::Painter, cell: Rect, role: Role, color: Color) {
    let (solid, outline) = match role {
        Role::King => ("♚", "♔"),
        Role::Queen => ("♛", "♕"),
        Role::Rook => ("♜", "♖"),
        Role::Bishop => ("♝", "♗"),
        Role::Knight => ("♞", "♘"),
        Role::Pawn => ("♟", "♙"),
    };
    let font = theme::piece_font(cell.width() * 0.82);
    let draw = |glyph, tint| {
        painter.text(
            cell.center(),
            Align2::CENTER_CENTER,
            glyph,
            font.clone(),
            tint,
        );
    };
    if color.is_white() {
        draw(solid, Color32::WHITE);
        draw(outline, Color32::BLACK);
    } else {
        draw(solid, Color32::from_rgb(24, 22, 20));
    }
}

fn draw_arrow(painter: &egui::Painter, view: &BoardView, mv: &Move, opacity: f32) {
    let Some(from) = mv.from() else {
        return;
    };
    let cell = view.rect.width() / 8.0;
    let color = Color32::from_rgb(38, 120, 88).gamma_multiply(opacity);
    let start = view.cell(from).center();
    let tip = view.cell(destination(mv)).center();
    let direction = (tip - start).normalized();
    let side = Vec2::new(-direction.y, direction.x);
    let neck = tip - direction * cell * 0.36;
    painter.line_segment(
        [start + direction * cell * 0.2, neck],
        Stroke::new(cell * 0.13, color),
    );
    painter.add(Shape::convex_polygon(
        vec![tip, neck + side * cell * 0.2, neck - side * cell * 0.2],
        color,
        Stroke::NONE,
    ));
}

fn icon_button(ui: &mut egui::Ui, glyph: &str, tooltip: &str, enabled: bool) -> bool {
    let color = if enabled { theme::TEXT } else { theme::FAINT };
    let response = ui.add_enabled(
        enabled,
        egui::Button::new(theme::icon(glyph, 15.0, color))
            .min_size(Vec2::new(38.0, 30.0))
            .fill(theme::INPUT)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .corner_radius(8),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tooltip));
    response.on_hover_text(tooltip).clicked()
}

/// One line of the move list: move, probability bar and raw weight.
struct MoveRow {
    san: String,
    share: f32,
    weight: u16,
    /// Whether the book also knows the position after this move.
    continues: bool,
}

impl MoveRow {
    fn ui(&self, ui: &mut egui::Ui) -> egui::Response {
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter_at(rect);
        let radius = CornerRadius::same(7);
        painter.rect(
            rect,
            radius,
            if response.hovered() {
                theme::CARD_HOVER
            } else {
                theme::INPUT
            },
            Stroke::new(1.0, theme::BORDER),
            StrokeKind::Inside,
        );
        let mut bar = rect.shrink(1.0);
        bar.set_width(bar.width() * self.share);
        painter.rect_filled(bar, radius, theme::ACCENT_SOFT);

        let left = rect.left_center() + Vec2::new(12.0, 0.0);
        let text = painter.text(
            left,
            Align2::LEFT_CENTER,
            &self.san,
            FontId::proportional(14.0),
            theme::TEXT,
        );
        if !self.continues {
            painter.text(
                Pos2::new(text.right() + 8.0, left.y),
                Align2::LEFT_CENTER,
                "end",
                FontId::proportional(10.5),
                theme::FAINT,
            );
        }
        painter.text(
            rect.right_center() - Vec2::new(66.0, 0.0),
            Align2::RIGHT_CENTER,
            format!("{:.1} %", self.share * 100.0),
            FontId::proportional(13.0),
            theme::ACCENT,
        );
        painter.text(
            rect.right_center() - Vec2::new(12.0, 0.0),
            Align2::RIGHT_CENTER,
            self.weight,
            FontId::proportional(11.5),
            theme::MUTED,
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &self.san));
        response.on_hover_text(if self.continues {
            "Probability and stored weight. Click to play the move."
        } else {
            "The book has no reply to this move."
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn squares(text: &str) -> (Square, Square) {
        (text[..2].parse().unwrap(), text[2..].parse().unwrap())
    }

    fn at(fen: &str) -> Explorer {
        let mut explorer = Explorer {
            fen: fen.to_owned(),
            ..Explorer::default()
        };
        explorer.apply_fen();
        explorer
    }

    /// Plays a move by clicking two squares.
    fn drag(explorer: &mut Explorer, text: &str) {
        let (from, to) = squares(text);
        let none = PositionEntries::default();
        explorer.click(from, &none);
        explorer.click(to, &none);
    }

    fn line(explorer: &Explorer) -> Vec<&str> {
        explorer
            .steps
            .iter()
            .map(|step| step.san.as_str())
            .collect()
    }

    #[test]
    fn navigation_keeps_the_line_until_it_is_changed() {
        let mut explorer = Explorer::default();
        for text in ["e2e4", "e7e5", "g1f3"] {
            drag(&mut explorer, text);
        }
        assert_eq!(line(&explorer), ["e4", "e5", "Nf3"]);
        explorer.go_to(1);
        assert!(explorer.fen.starts_with("rnbqkbnr/pppppppp/8/8/4P3"));
        // The same move again only steps forward.
        drag(&mut explorer, "e7e5");
        assert_eq!((explorer.cursor, explorer.steps.len()), (2, 3));
        explorer.go_to(1);
        drag(&mut explorer, "c7c5");
        assert_eq!(line(&explorer), ["e4", "c5"]);
        explorer.go_to(99);
        assert_eq!(explorer.cursor, 2);
    }

    #[test]
    fn clicks_select_only_own_pieces_and_ignore_illegal_targets() {
        let mut explorer = Explorer::default();
        let none = PositionEntries::default();
        explorer.click(Square::E7, &none);
        assert_eq!(explorer.selected, None);
        explorer.click(Square::E2, &none);
        assert_eq!(explorer.selected, Some(Square::E2));
        explorer.click(Square::E2, &none);
        assert_eq!(explorer.selected, None);
        drag(&mut explorer, "e2e5");
        assert!(explorer.steps.is_empty() && explorer.selected.is_none());
        explorer.click(Square::E2, &none);
        explorer.click(Square::D2, &none);
        assert_eq!(explorer.selected, Some(Square::D2));
    }

    #[test]
    fn castling_works_by_king_target_and_by_rook() {
        for (target, san) in [("e1g1", "O-O"), ("e1h1", "O-O"), ("e1c1", "O-O-O")] {
            let mut explorer = at("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
            assert_eq!(explorer.fen_error, None);
            drag(&mut explorer, target);
            assert_eq!(line(&explorer), [san]);
        }
    }

    #[test]
    fn promotion_prefers_the_book_and_defaults_to_a_queen() {
        let explorer = at("8/P6k/8/8/8/8/8/K7 w - - 0 1");
        let (from, to) = squares("a7a8");
        let none = PositionEntries::default();
        let queen = explorer.move_between(from, to, &none).unwrap();
        assert_eq!(queen.promotion(), Some(Role::Queen));
        let knight = explorer
            .position()
            .legal_moves()
            .iter()
            .copied()
            .find(|mv| mv.promotion() == Some(Role::Knight))
            .unwrap();
        let entries = PositionEntries {
            moves: vec![(knight, 5), (queen, 1)],
            illegal: 0,
        };
        assert_eq!(explorer.move_between(from, to, &entries), Some(knight));
    }

    #[test]
    fn a_bad_fen_keeps_the_position() {
        let mut explorer = Explorer::default();
        drag(&mut explorer, "e2e4");
        for bad in ["nonsense", "8/8/8/8/8/8/8/8 w - - 0 1"] {
            explorer.fen = bad.to_owned();
            explorer.apply_fen();
            assert!(explorer.fen_error.is_some());
            assert_eq!(line(&explorer), ["e4"]);
        }
        explorer.fen = " startpos ".to_owned();
        explorer.apply_fen();
        assert!(explorer.fen_error.is_none() && explorer.steps.is_empty());
        assert_eq!(*explorer.position(), Chess::default());
    }

    #[test]
    fn board_coordinates_survive_a_round_trip() {
        for flipped in [false, true] {
            let view = BoardView {
                rect: Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::splat(400.0)),
                flipped,
            };
            for square in Square::ALL {
                assert_eq!(view.square_at(view.cell(square).center()), Some(square));
            }
            let corner = view.cell(Square::A1).min;
            let expected = if flipped {
                (360.0, 20.0)
            } else {
                (10.0, 370.0)
            };
            assert_eq!((corner.x, corner.y), expected);
        }
    }
}
