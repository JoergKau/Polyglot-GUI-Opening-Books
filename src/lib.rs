// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Polyglot Studio library.
//!
//! The binary is intentionally thin: it creates the window and hands control
//! to [`app::PolyglotApp`]. Keeping the engine and UI in a library makes the
//! book operations testable without opening a window.
//!
//! # Adding a new tool
//!
//! 1. Add an options/report pair in [`book`] and a public entry point.
//! 2. Add a form struct and a `start_*` function in [`app`].
//! 3. Add a sidebar `Tab` variant, a panel method and an icon glyph.
//! 4. Reuse [`widgets`] for file inputs, cards, buttons and progress banners.
//!
//! The engine has no UI dependencies, so new book operations can be tested
//! from integration tests in `tests/`.

pub mod app;
pub mod book;
mod explorer;
pub mod icon;
mod output;
pub mod pgn;
pub mod theme;
pub mod widgets;
