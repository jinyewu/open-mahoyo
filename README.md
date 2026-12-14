# orrery

Native Rust macOS (Apple Silicon / Metal) engine for the Steam release of *Witch on the Holy Night* (`WITCH ON THE HOLY NIGHT`, App ID `2052410`).

> An *orrery* is a mechanical model that replays the motion of the stars.

This repository contains **no copyrighted game assets, scripts, or executables**. You must supply your own legally purchased Steam 1.1 copy of the game (or run `--demo` with built-in synthetic fixtures).

## Workspace layout

- `orrery-core`: Frozen shared contract (`Engine`, `AssetSource`, `SceneSnapshot`, `MediaCommand`, 1920x1080 logical canvas).
- `orrery-assets`: Steam 1.1 read-only HFA TOC scanner, LenZu/CHS/CTD/MZP/CBG/CCIT/HW decoders (powered by MIT `hunex-tools`), and synthetic fixtures.
- `orrery-vm`: Pure Rust HuneX CHS bytecode VM, runtime state machine, `VPLY`→`MSAD` staging, and versioned saves.
- `orrery-render`: `wgpu` Metal-only 2D layer compositor with Retina HiDPI & 16:9 letterbox.
- `orrery-media`: `cpal` + `lewton` Ogg Vorbis audio mixer and video playback bridge.
- `orrery-text`: `.ccit` bitmap atlas & CJK/JP/EN text layout renderer.
- `orrery-app`: Native macOS `winit` application (`--demo`, `--inspect`, `--game`).

## Quickstart

```sh
cargo run -p orrery-app -- --demo
cargo run -p orrery-app -- --inspect "/path/to/WITCH ON THE HOLY NIGHT"
cargo run -p orrery-app -- --game "/path/to/WITCH ON THE HOLY NIGHT"
```
