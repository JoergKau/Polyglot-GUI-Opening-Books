# Contributing

Thanks for considering a contribution to Polyglot Studio.

## Build and check

```sh
cargo run --release
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo doc --no-deps
```

The GUI requires a working Metal, Vulkan, DX12 or OpenGL backend. The first
release build compiles the `wgpu` stack and takes a few minutes.

On Linux, install the winit build dependencies first (Debian/Ubuntu):

```sh
sudo apt-get install libxkbcommon-dev libwayland-dev libx11-dev libxi-dev \
  libxcursor-dev libxrandr-dev libxinerama-dev libfontconfig1-dev \
  libgl1-mesa-dev libvulkan-dev
```

On Windows, use the stable MSVC toolchain (`rustup default stable-msvc`) from
PowerShell; no additional system packages are required. The release binary is
a GUI-subsystem executable, so debug builds keep a console for diagnostics.

## Packaging

- `scripts/package-macos.sh` builds the universal `.app`, zip and DMG.
- `scripts/package-linux.sh` builds the Linux tar.gz and `.deb` (plus a
  SHA-256 checksum file). It skips the `.deb` when `dpkg-deb` is unavailable.
- `scripts/package-windows.ps1` builds the Windows portable zip and SHA-256
  checksum. `scripts/package-windows.cmd` is a double-click wrapper. The release
  build links the static MSVC runtime by default.

All scripts embed the application assets, so the produced archives are
self-contained. Keep their `INSTALL.txt` texts and release-workflow artifact
lists in sync when adding files to a package.

## Project layout

```
src/
  main.rs      Window creation, wgpu renderer, procedural app icon.
  lib.rs       Library entry point and contributor overview.
  app.rs       Tabs, forms, background jobs and the tool screens.
  explorer.rs  Board, move list and navigation of the explorer screen.
  book.rs      Book engine and native PGN validation/filter/dedup pipeline.
  output.rs    Atomic output files and file-identity checks.
  pgn.rs       Streaming PGN tokenizer and game reader.
  theme.rs     Palette, typography, embedded fonts and card frames.
  widgets.rs   File fields, buttons, cards, badges and metric tiles.
tests/
  book_fidelity.rs   Format and PGN-preparation tests.
  robustness.rs      Damaged input and safety of existing files.
  data/              Small PGN fixtures and Polyglot reference outputs.
```

## Adding a screen or operation

1. Add options/report types and a public entry point in `src/book.rs`.
2. Add a form struct, result field and `start_*` function in `src/app.rs`.
3. Add a `Tab` variant, title/subtitle/icon and sidebar entry.
4. Add the screen method and route it from `PolyglotApp::central`.
5. Add tests and fixtures under `tests/`.
6. Update `README.md` and, if new assets or dependencies are introduced,
   `CREDITS.md` and `licenses/`.

Follow the existing worker pattern for long operations: validate on the UI
thread, spawn a worker with cloned paths/options, send `JobEvent` messages
through a channel, and drain them in `PolyglotApp::poll_job`. Never call `egui`
from a worker thread.

Write results through `OutputFile` in `src/output.rs`, compare paths with
`same_file`, and call `needs_overwrite_consent` before starting a job that writes
a file.

## PGN preparation rules

- Comments, NAGs and variations are intentionally dropped by the PGN reader.
- A cleaned PGN is always fully validated, even when the book depth is smaller.
- Duplicate detection uses the starting position plus the complete move
  sequence. The first occurrence is kept.
- The engine is native Rust. Do not paste or vendor code from
  `pgn-extract`, Polyglot or other external utilities.
- Favicon/logo/asset changes require a corresponding credit and license entry.

## Testing expectations

At minimum, run `cargo test`. New engine behavior should have a fixture-based
test. If you change the book format or filtering semantics, add or update a
regression test under `tests/book_fidelity.rs` and keep the existing byte-level
make-book tests passing.

## Licensing

By submitting a contribution you agree that it is licensed under
**AGPL-3.0-or-later**, the license of this project. Do not add third-party
assets or source code unless their license is compatible and the attribution is
added to `CREDITS.md` and `licenses/`.
