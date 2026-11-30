// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Procedural application icon shared by the window and packaging tools.
//!
//! The icon is a dark rounded tile with a warm gold border and a pawn
//! silhouette. It is rendered with 4×4 supersampling so the small window icon
//! and the large `.icns` source both have smooth edges.

/// Renders the icon as straight-alpha RGBA bytes.
///
/// `size` is the square edge length in pixels. A 1024px render is suitable for
/// generating the macOS `.icns` set; the window uses 64px.
pub fn rgba(size: u32) -> Vec<u8> {
    const SUPERSAMPLE: u32 = 4;
    let raw_size = size.saturating_mul(SUPERSAMPLE).max(1);
    let mut accum = vec![0.0f32; (size * size * 4) as usize];

    for y in 0..raw_size {
        for x in 0..raw_size {
            let px = (x as f32 + 0.5) * 64.0 / raw_size as f32;
            let py = (y as f32 + 0.5) * 64.0 / raw_size as f32;
            let [r, g, b, a] = sample_icon(px, py);
            let index = (((y / SUPERSAMPLE) * size + (x / SUPERSAMPLE)) * 4) as usize;
            accum[index] += r as f32;
            accum[index + 1] += g as f32;
            accum[index + 2] += b as f32;
            accum[index + 3] += a as f32;
        }
    }

    let sample_count = (SUPERSAMPLE * SUPERSAMPLE) as f32;
    let mut rgba = Vec::with_capacity(accum.len());
    for chunk in accum.as_chunks::<4>().0 {
        rgba.push((chunk[0] / sample_count).round() as u8);
        rgba.push((chunk[1] / sample_count).round() as u8);
        rgba.push((chunk[2] / sample_count).round() as u8);
        rgba.push((chunk[3] / sample_count).round() as u8);
    }
    rgba
}

/// Builds an egui window icon.
pub fn icon_data(size: u32) -> eframe::egui::IconData {
    eframe::egui::IconData {
        rgba: rgba(size),
        width: size,
        height: size,
    }
}

fn sample_icon(x: f32, y: f32) -> [u8; 4] {
    // A dark rounded tile with a warm gold border and a pawn silhouette.
    let outer = in_rounded_rect(x, y, 1.0, 1.0, 63.0, 63.0, 14.0);
    let inner = in_rounded_rect(x, y, 3.0, 3.0, 61.0, 61.0, 12.0);
    if !outer {
        return [18, 21, 29, 0];
    }

    let backdrop = if inner {
        let t = ((y - 3.0) / 58.0).clamp(0.0, 1.0);
        [
            (26.0 + (14.0 - 26.0) * t) as u8,
            (30.0 + (16.0 - 30.0) * t) as u8,
            (41.0 + (22.0 - 41.0) * t) as u8,
            255,
        ]
    } else {
        [232, 184, 92, 255]
    };

    let head = (x - 32.0).powi(2) + (y - 23.0).powi(2) <= 8.2f32.powi(2);
    let body = point_in_polygon(
        x,
        y,
        &[(25.0, 31.0), (39.0, 31.0), (43.0, 47.0), (21.0, 47.0)],
    );
    let base = in_rounded_rect(x, y, 18.0, 48.0, 46.0, 54.0, 2.5);
    if head || body || base {
        [232, 184, 92, 255]
    } else {
        backdrop
    }
}

fn in_rounded_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    let cx = x.clamp(x0 + radius, x1 - radius);
    let cy = y.clamp(y0 + radius, y1 - radius);
    (x - cx).powi(2) + (y - cy).powi(2) <= radius * radius
}

fn point_in_polygon(x: f32, y: f32, points: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = points.len() - 1;
    for i in 0..points.len() {
        let (xi, yi) = points[i];
        let (xj, yj) = points[j];
        if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}
