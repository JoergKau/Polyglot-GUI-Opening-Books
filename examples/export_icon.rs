// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Exports the procedural application icon as a PNG for packaging.
//!
//! Usage:
//! `cargo run --release --example export_icon -- path/to/icon.png [size]`

use std::env;
use std::fs::File;
use std::io::BufWriter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args.next().unwrap_or_else(|| "icon.png".to_owned());
    let size = args
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1024)
        .clamp(16, 4096);

    let rgba = polyglot_studio::icon::rgba(size);
    let file = File::create(&path)?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&rgba)?;
    println!("wrote {path} ({size}×{size})");
    Ok(())
}
