# rune-hud — JARVIS NEURAL HUD (native Rust/Rune)

Pure-Rust replacement for the Electron HUD (`ui/hud/`). GPU-rendered
(always-on-top, click-through, per-pixel transparent) overlay built on
[anomalyco/rune](https://github.com/anomalyco/rune), driven by the same
WebSocket protocol `ui/overlay.py` serves on `127.0.0.1:9223`.

## What it draws

- Rotating dashed ring (spin `Live<f32>` at ~60 fps) + glass orb with a
  soft accent core
- Accent color, title and subtitle all live-update from HUD state messages
  (`{"type":"state","state","message","fullscreen"}`)
- `fullscreen=false` shrinks the HUD to mini mode via a smoothed scale `Live`
- `--parent-pid=<pid>` exits when the JARVIS process dies (same contract as
  the Electron HUD)

## Build (Windows)

Requires the Rust 1.99.1 toolchain (pinned by `rust-toolchain.toml`) and the
MSVC C++ build tools + Windows SDK. From a **Visual Studio developer prompt**
(or after `vcvars64.bat`):

```bat
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
cd rune-hud
cargo build --release
```

Output: `target/release/rune-hud.exe` (~32 MB, self-contained).

Notes:

- Rune is pre-release and git-only; `Cargo.toml` pins `rev` and repeats
  Rune's `[patch.crates-io]` entries — bump them together (see
  `crates/rune/README.md` "Depending on Rune" upstream).
- Headless checks need a debug build (`--snap`, `--tree` are compiled out
  of release unless the `tooling` feature is enabled):
  `cargo build` then `target\debug\rune-hud.exe --snap hud.png --window hud-0`
- `overlay.py` picks this binary automatically (`RUNE_HUD_BIN` to override,
  `RUNE_HUD=0` to disable); falls back to Electron then Tk.
