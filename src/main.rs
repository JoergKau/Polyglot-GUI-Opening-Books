// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Polyglot Studio — a visual workshop for Polyglot opening books.
//!
//! This binary is deliberately small: the window is created here, and the
//! application logic lives in the `polyglot_studio` library so the book engine
//! can be tested without a graphics context.

use eframe::egui;
use polyglot_studio::{app, icon};

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Polyglot Studio — Opening Book Workshop")
            .with_inner_size([1280.0, 960.0])
            .with_min_inner_size([1000.0, 700.0])
            .with_icon(icon::icon_data(64)),
        renderer: eframe::Renderer::Wgpu,
        // Always use the intended default size; scroll positions and panel
        // sizes should reset when the application is launched again.
        persist_window: false,
        ..Default::default()
    };

    eframe::run_native(
        "Polyglot Studio",
        options,
        Box::new(|cc| Ok(Box::new(app::PolyglotApp::new(cc)))),
    )
}
