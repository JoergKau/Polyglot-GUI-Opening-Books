# Changelog

## Unreleased

Linux and Windows desktop support.

- `scripts/package-linux.sh` builds a relocatable `tar.gz`, a Debian package
  and SHA-256 checksums, with a desktop entry and themed application icon.
- `scripts/package-windows.ps1` builds a portable Windows zip with the
  executable, icon, documentation and SHA-256 checksum. The release build uses
  the static MSVC runtime and the GUI subsystem, so it runs without a console
  window or a separate Visual C++ Redistributable installation.
- The release workflow now builds and publishes Linux x86_64 and Windows
  x86_64 archives next to the universal macOS app, and CI checks macOS, Linux
  and Windows.
- macOS release archives are named `Polyglot-Studio-<version>-macos.zip` /
  `.dmg` and emit a matching local `.sha256` checksum.
- The Linux window uses the `polyglot-studio` app id so Wayland and X11 group
  it with its launcher and icon.
- "Show in Explorer" now passes the Windows `explorer /select,<path>` switch
  correctly.
- Documented Linux build dependencies and the Vulkan/OpenGL and
  `xdg-desktop-portal` runtime requirements, plus the Windows DX12/Vulkan
  requirements.

## 0.1.1 — 2026-11-30

First packaged macOS release.

- Universal Apple Silicon + Intel `.app`, zip and DMG.
- macOS packaging script and GitHub Actions release workflow.
- README screenshot and Book recipe parameter documentation.
- Duplicate-game detection plus native PGN filters, cleaning and validation
  (first included in the 0.1.0 source release).

## 0.1.0 — 2026-11-30

Initial source release.

- Four GUI utilities: make-book, merge-book, dump-book and info-book.
- Native Rust Polyglot book engine with byte-level compatibility tests.
- Background jobs with progress, cancellation and an activity log.
- Drag-and-drop and native file dialogs.
- Native PGN validation, tag/length/rating/result/year/player filters.
- Clean PGN export with annotation removal, seven-tag roster mode and FEN/SetUp
  retention.
- Exact duplicate-game removal (same starting position and move sequence).
- Dump preview with probabilities, transpositions and cycle markers.
- Info view with line coverage, isolated positions, exact pass and raw report.
- Dark gold-accent theme with embedded Lichess chess/icon fonts.
- AGPL-3.0-or-later licensing, credits and third-party license texts.
