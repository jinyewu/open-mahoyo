# open-mahoyo

An open-source, pure-Rust native game engine for the Steam release of **Witch on the Holy Night** (*Mahoutsukai no Yoru* / 魔法使いの夜 / 魔法使之夜, Steam App ID `2052410`).

Built for **Apple Silicon macOS (Metal)** first, and cross-platform by design via `wgpu` (Metal / Vulkan / DX12), `winit`, and `cpal` — running directly on your legally owned `.hfa` game data with **no Wine, CrossOver, Rosetta, or `WoH.exe` emulation**.

> **Legal notice (BYOG):** This repository is a clean-room engine reimplementation and contains **no copyrighted game assets, scripts, dialogue text, audio, video, or executables**. You must supply your own legally purchased Steam 1.1 copy of *Witch on the Holy Night* (or run `--demo` with the built-in synthetic fixtures).

## Features

- **Direct read-only `.hfa` archive streaming**: Scans all 52 `.hfa` archives in place without unpacking or modifying your Steam install; streams large MP4 movies (`logo.mp4`, `opening_*.mp4`) directly from archive byte slices into `ffmpeg` pipes with zero temporary files.
- **Full Steam 1.1 `.chs` bytecode VM**: Covers all 106 opcodes across all 250 `.chs` scripts (89 implemented + 17 graceful-degrade high-level effects), verified across the entire main story through `staffroll`.
- **Live 4-language switching (`L`)**: Instant switching between Simplified Chinese (`zh-Hans`), Traditional Chinese (`zh-Hant`), Japanese (`ja`), and English (`en`), including localized speaker nameplates for 15 main characters.
- **Native GPU compositing**: 60 Hz fixed-step simulation, Retina/HiDPI 16:9 letterboxing, `uv_rect` sprite cropping, screen shake, black/white fade overlays, and premultiplied Normal / Add / Multiply / Screen blend modes.
- **3-bus audio & video**: Ogg Vorbis (`.hw`) decoding with BGM crossfade, multi-channel SE, Voice auto-ducking, and hardware-accelerated H.264/MP4 playback via local `ffmpeg`.
- **Cross-platform desktop GUI**: Launch with no arguments for a clean Launcher (Steam library auto-detection via `steamlocate`, native OS folder picker via `rfd`, Continue / New Game, 8 save slots, 13-chapter jump list, BGM/SE/Voice volume sliders, language & fullscreen settings), plus an in-game `Esc` pause & save/load overlay.
- **Quality-of-life VN UI**: Scrollable dialogue backlog (`B` / scroll up), hide-UI pure CG mode (`V` / right-click), toggleable shortcut bar (`H`), quick save/load (`F5` / `F9`), and atomic exit auto-save with `--continue`.

## Requirements

- **Rust 1.98+** (pinned in `rust-toolchain.toml`)
- **`ffmpeg`** on `PATH` (optional; required for real `logo.mp4` / `opening_*.mp4` playback, otherwise falls back to a skippable placeholder)
- A legally purchased **Steam 1.1** installation of *Witch on the Holy Night* (App ID `2052410`, Depot `2052411`)

## Quickstart

```sh
# Build release binary
cargo build --release -p open-mahoyo --locked

# Launch the cross-platform GUI (auto-detects Steam install, no flags needed)
./target/release/open-mahoyo

# Or launch directly into the game from CLI
./target/release/open-mahoyo \
  --game "/path/to/WITCH ON THE HOLY NIGHT" \
  --lang zh-Hans

# Resume directly from automatic exit save
./target/release/open-mahoyo \
  --game "/path/to/WITCH ON THE HOLY NIGHT" \
  --continue

# Inspect your game directory without opening a window
./target/release/open-mahoyo --inspect "/path/to/WITCH ON THE HOLY NIGHT"

# Try the built-in synthetic demo (no game files required)
./target/release/open-mahoyo --demo
```

## Controls

| Input | Action |
|---|---|
| `Space` / `Enter` / Left Click | Advance dialogue / confirm choice / skip movie |
| `L` | Cycle language (`zh-Hans` → `zh-Hant` → `ja` → `en`) |
| `B` / Mouse Wheel Up | Open / close dialogue backlog |
| `V` / Right Click | Hide / show UI (pure CG view) |
| `H` | Toggle top-right shortcut hint bar |
| `A` | Toggle auto-advance |
| `Ctrl` (hold) | Fast-forward / skip |
| `1`–`9` | Select choice |
| `F5` / `F9` | Quick save / quick load |
| `F` | Toggle fullscreen |
| `Esc` | Open / close in-game pause menu (Save/Load, Volume, Language, Quit) |
| `Cmd+Q` / Close Window | Quit (with atomic auto-save) |

## Workspace Architecture

- `crates/mahoyo-core`: Shared engine contract (`Engine`, `AssetSource`, `SceneSnapshot`, `MediaCommand`, 1920×1080 logical canvas).
- `crates/mahoyo-assets`: Read-only `.hfa` archive index, `open_slice` zero-copy byte ranges, LenZu/CHS/CTD/MZP/CBG/CCIT/HW decoders, and synthetic test fixtures.
- `crates/mahoyo-vm`: Pure-Rust stack-based `.chs` bytecode VM, deterministic 60 Hz staging, speaker inference, and JSON save/load.
- `crates/mahoyo-render`: `wgpu` (Metal / Vulkan / DX12) 2D layer compositor with HiDPI letterboxing and premultiplied blend pipelines.
- `crates/mahoyo-media`: `cpal` + `lewton` 3-bus Ogg Vorbis mixer and zero-disk `ffmpeg` MP4 streaming bridge.
- `crates/mahoyo-text`: Cross-platform system font stack, CJK/Latin line-breaking, dialogue box, nameplates, choices, and backlog modal.
- `crates/open-mahoyo`: Native `winit` desktop application (`--game`, `--continue`, `--inspect`, `--demo`).

## Credits & License

- Archive and format decoding builds on the MIT-licensed [`hunex-tools`](https://github.com/aaronbamblett/hunex-tools) crates.
- `open-mahoyo` is licensed under the MIT License. *Witch on the Holy Night* (*Mahoutsukai no Yoru*) is © TYPE-MOON / Aniplex. This project is an independent, unofficial fan-made engine and is not affiliated with or endorsed by TYPE-MOON, Aniplex, or HuneX.
