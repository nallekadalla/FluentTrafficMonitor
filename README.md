# Fluent Traffic Monitor

An ultra-lightweight Windows 11 Fluent glass system & network traffic monitor written in pure Rust using native Windows APIs (Direct2D, DirectWrite, and DWM).

## Features

- **Single Portable Executable** — ~465 KB standalone `.exe` with the C runtime statically linked (`+crt-static`). No installer, no DLLs, and no VC++ Redistributable required.
- **Fluent Glass UI** — Acrylic, Mica, or Solid backdrop modes, configurable opacity (45%–100%), System / Dark / Light themes, and 6 accent color presets.
- **Multiple Layouts** — Floating Pill Bar, Card, or Graph view with optional live sparkline.
- **Taskbar & Tray Integration** — Optional embedded taskbar widget (right tray or left edge, with optional CPU/RAM) plus system tray icon and settings window.
- **Network & System Metrics** — Live upload/download speeds (auto or per-adapter), `B/s` or `bps` units, Auto/KB/MB precision, compact labels, CPU, CPU frequency, RAM, GPU, and Disk usage.
- **Traffic History** — Daily upload/download totals persisted in `history.json`, plus configurable refresh rate (500 / 1000 / 2000 ms), always-on-top, lock position, click-through, and launch at startup.

## Download & Usage

1. Download `FluentTrafficMonitor-Portable.exe` from the [Releases](https://github.com/nallekadalla/FluentTrafficMonitor/releases) page.
2. Run it directly—no installation needed.
3. Configuration and traffic history are saved in `%APPDATA%\FluentTrafficMonitor\`:
   - `config.json`
   - `history.json`

## Build from Source

Requires Rust (MSVC toolchain) on Windows:

```powershell
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --target x86_64-pc-windows-msvc
```

The standalone executable will be generated at:

```text
target\x86_64-pc-windows-msvc\release\FluentTrafficMonitor.exe
```

## License

MIT License — see [LICENSE](LICENSE).
