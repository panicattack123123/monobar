# monobar

Minimalist monochrome quick-bar for Windows 11 — clipboard history, instant calculator, scratchpad notes, timers, and built-in 1-click SHA-256 auto-updates.

[![Download](https://img.shields.io/badge/Download-Latest_.exe-FAFAFA?style=flat-square&labelColor=09090B)](https://github.com/panicattack123123/monobar/releases/latest)
[![monohub](https://img.shields.io/badge/Install_via-monohub-18181B?style=flat-square&labelColor=09090B)](https://github.com/panicattack123123/monohub/releases/latest)
[![Platform](https://img.shields.io/badge/Platform-Windows_11-18181B?style=flat-square&labelColor=09090B)](https://panicattack123123.github.io/mono/)
[![License](https://img.shields.io/badge/License-MIT-18181B?style=flat-square&labelColor=09090B)](LICENSE)

![monobar screenshot](assets/screenshot.png)

## Features

- **Clipboard History**: Automatically captures text (with smart detection for plain text, URLs/domains, HEX/RGBA colors with HSL preview, and code snippets), images (stored as PNG with hash deduplication), and copied file paths. Supports pinning, category filters (`All`, `Pinned`, `Text`, `Links`, `Images`, `Files`), instant search, optional auto-paste into the previously active window, and password-manager exclusions (`keepass.exe`, `keepassxc.exe`, `bitwarden.exe`, `1password.exe`, `lastpass.exe`).
- **Inline Calculator & Converter**: Live evaluation directly in the search bar — arithmetic expressions, percentage queries (`15% of 2400`, `2400 - 15%`), base conversions (`0xff`, `0b1010`, `255 to hex/bin/dec`), and unit conversions (length, weight, temperature, data size, time).
- **Scratchpad Notes & To-Do List**: Multi-page notes with inline page renaming alongside a built-in checklist.
- **Timers & Stopwatch**: Natural-language countdown parsing (e.g. `15m tea`, `1h30m`, `18:30 call`), chime audio notification, and a stopwatch with lap tracking.
- **Native Windows UX**: Borderless monochrome glass UI (`eframe`/`egui` + DWM styling), bilingual English/Russian UI (live switcher + tray menu), configurable global hotkey (`Alt+Space` default, plus presets for `Alt+V`, `Ctrl+Shift+V`, `Ctrl+Alt+V`, `Win+Shift+V`), opens on the cursor monitor, auto-hides on blur, single-instance guard, system tray integration, `--minimized` launch flag, and Windows autostart toggle.

## Download

Grab the portable single-file executable for Windows 10/11 from [Releases](https://github.com/panicattack123123/monobar/releases/latest).

## Build from Source

Requires Rust (`x86_64-pc-windows-gnu` recommended so `windres` embeds the Windows icon resource via `build.rs`; if `windres` is absent, the build still succeeds without the embedded `.ico`).

```powershell
cargo build --release
```

The compiled binary will be at `target/release/monobar.exe`.

## Data Storage & Privacy

100% local with zero telemetry. Clipboard history, images, notes, timers, and settings are stored under:

- `%LOCALAPPDATA%\monobar\data.json`
- `%LOCALAPPDATA%\monobar\images\`

## Notes

- Designed for Windows 10/11.
- Supports English and Russian UI (auto-detected from Windows language on first launch, with instant switching in Settings).

## mono suite

Part of a minimalist monochrome Windows utility suite:

- **[monobar](https://github.com/panicattack123123/monobar)** — Quick-bar for clipboard history, inline calculator, notes, and timers
- **[monoled](https://github.com/panicattack123123/monoled)** — Bluetooth LE LED strip controller with Ambilight & WASAPI Music Sync
- **[monomix](https://github.com/panicattack123123/monomix)** — Per-app audio mixer, `Alt+Wheel` volume control, native OSD, and voice ducking
- **[monotrack](https://github.com/panicattack123123/monotrack)** — Screen-time & activity tracker with smart media AFK bypass
- **[monovpn](https://github.com/panicattack123123/monovpn)** — Minimalist sing-box VPN client (VLESS/Reality, TUN & System Proxy)

## License

[MIT](LICENSE)

<sub>Made with love & Antigravity.</sub>
