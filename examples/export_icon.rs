// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Exports the procedural application icon as a PNG or ICO file for packaging.
//!
//! Usage:
//! `cargo run --release --example export_icon -- path/to/icon.png [size]`
//! `cargo run --release --example export_icon -- path/to/icon.ico [size]`
//!
//! ICO files use a single PNG-compressed image, which Windows Vista and later
//! support. The maximum ICO size is therefore 256×256 pixels.

use std::env;
use std::fs;
use std::io;
use std::path::Path;

fn encode_png(rgba: &[u8], size: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(rgba)?;
    }
    Ok(bytes)
}

fn write_ico(path: &Path, size: u32, png: &[u8]) -> io::Result<()> {
    if size > 256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ICO images cannot exceed 256×256 pixels",
        ));
    }

    // A 256-pixel dimension is encoded as zero in the ICO directory.
    let dimension = if size == 256 { 0 } else { size as u8 };
    let mut icon = Vec::with_capacity(22 + png.len());
    icon.extend_from_slice(&[0, 0, 1, 0, 1, 0]); // reserved, type=icon, count=1
    icon.extend_from_slice(&[dimension, dimension, 0, 0]); // size, colors, reserved
    icon.extend_from_slice(&1u16.to_le_bytes()); // color planes
    icon.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    icon.extend_from_slice(&(png.len() as u32).to_le_bytes());
    icon.extend_from_slice(&22u32.to_le_bytes()); // image data offset
    icon.extend_from_slice(png);
    fs::write(path, icon)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args.next().unwrap_or_else(|| "icon.png".to_owned());
    let size = args
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1024)
        .clamp(16, 4096);

    let rgba = polyglot_studio::icon::rgba(size);
    let png = encode_png(&rgba, size)?;

    if path.to_ascii_lowercase().ends_with(".ico") {
        write_ico(Path::new(&path), size, &png)?;
        println!("wrote {path} ({size}×{size} ICO)");
    } else {
        fs::write(&path, png)?;
        println!("wrote {path} ({size}×{size})");
    }
    Ok(())
}
