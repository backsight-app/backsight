<p align="center">
  <img src="assets/brand/banner.png" alt="Backsight" width="100%">
</p>

<p align="center">
  <a href="https://github.com/backsight-app/backsight/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/backsight-app/backsight?style=flat-square&color=7C5CFF"></a>
  <a href="https://github.com/backsight-app/backsight/releases"><img alt="Downloads" src="https://img.shields.io/github/downloads/backsight-app/backsight/total?style=flat-square&color=7C5CFF"></a>
  <a href="https://github.com/backsight-app/backsight/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/backsight-app/backsight/ci.yml?branch=main&style=flat-square&color=7C5CFF"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-2E3A5C?style=flat-square"></a>
  <img alt="Platform: Windows 10 and 11" src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-22D3EE?style=flat-square">
  <img alt="Built with Rust and Tauri" src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%202-DEA584?style=flat-square">
</p>

<p align="center">
  <a href="https://github.com/backsight-app/backsight/releases/latest"><strong>Download</strong></a> ·
  <a href="docs/README.md">Documentation</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="SECURITY.md">Security</a> ·
  <a href="https://github.com/backsight-app/backsight/issues/new/choose">Report an issue</a>
</p>

Backsight is a Windows application for instant replay, screen recording, screenshots, and short-form video creation. It uses Windows Graphics Capture and GPU encoding where available, without injecting code or hooks into games.

## Features

- Instant Replay buffer and session recording with pause, split, chapters, and crash recovery.
- Monitor, game-window, and region capture; PNG, JPEG, WebP, JPEG XR, and HDR output.
- NVIDIA, AMD, and Intel hardware encoding, plus CPU encoders through FFmpeg.
- Per-game settings, global hotkeys, desktop and microphone audio, and configurable replay behavior.
- Library browsing with thumbnails, previews, filters, and problem diagnostics.
- Vertical clips and on-device captions in 9:16, 4:5, and square formats.
- Highlight and short creation from existing or recorded video.
- Optional local or online AI helpers for stronger highlight selection and titles.
- Signed, automatic updates and locally stored crash and problem reports.

## Requirements

- Windows 10 2004 or later, or Windows 11.
- WebView2; included with Windows 11 and installed by the installer when required.
- NVIDIA, AMD, or Intel hardware encoding when available. CPU encoding is also supported.
- AVX2-capable CPU for on-device captions.
- Ollama or LM Studio for a local AI helper. Online helpers require the user's own API key.

## Install

Download and run `Backsight_<version>_x64-setup.exe` from the [latest release](https://github.com/backsight-app/backsight/releases/latest). The installer is unsigned and may require SmartScreen approval. See [Installation](docs/install.md) for warnings, updates, uninstall behavior, and known limits.

## Build

See [Development](docs/DEVELOPMENT.md) for prerequisites, build commands, repository layout, conventions, and troubleshooting.

## Documentation

- [Installation](docs/install.md)
- [Shorts and highlights](docs/shorts.md)
- [Privacy](docs/privacy.md)
- [Architecture](docs/README.md)
- [Development](docs/DEVELOPMENT.md)
- [Release process](docs/releasing.md)
- [Architecture decisions](docs/adr/README.md)

## Project information

- [Contributing](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md)
- [Security policy](SECURITY.md)
- [License](LICENSE)
- [Third-party notices](THIRD-PARTY-NOTICES.txt)

## License

Backsight is licensed under [GPL-3.0-or-later](LICENSE). The bundled FFmpeg build is GPL-licensed; corresponding source is published in the [FFmpeg release](https://github.com/backsight-app/backsight/releases/tag/ffmpeg-8.1.3-slim-r1).

Backsight uses Rust, Tauri, Svelte, FFmpeg, whisper.cpp and whisper-rs, Floating UI, Inter and Sora fonts, and other open-source software. H.264, HEVC, and AAC may be patent-regulated in some jurisdictions.
