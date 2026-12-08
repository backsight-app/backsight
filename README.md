<p align="center">
  <img src="assets/brand/banner.png" alt="Backsight" width="100%">
</p>

<p align="center">
  <a href="https://github.com/backsight-app/backsight/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/backsight-app/backsight?style=flat-square&color=7C5CFF"></a>
  <a href="https://github.com/backsight-app/backsight/releases"><img alt="Downloads" src="https://img.shields.io/github/downloads/backsight-app/backsight/total?style=flat-square&color=7C5CFF"></a>
  <a href="https://github.com/backsight-app/backsight/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/backsight-app/backsight/ci.yml?branch=main&style=flat-square&label=CI"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-2E3A5C?style=flat-square"></a>
  <img alt="Platform: Windows 10 and 11" src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-22D3EE?style=flat-square">
  <img alt="Built with Rust and Tauri" src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%202-DEA584?style=flat-square">
</p>

<p align="center">
  <a href="https://github.com/backsight-app/backsight/releases/latest"><strong>Download</strong></a> ·
  <a href="docs/README.md">Documentation</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="docs/ROADMAP.md">Roadmap</a> ·
  <a href="https://github.com/backsight-app/backsight/issues/new/choose">Report an issue</a> ·
  <a href="SECURITY.md">Security</a>
</p>

Backsight is a Windows application for instant replay, screen recording, and screenshots. It captures with Windows Graphics Capture and uses GPU encoding where available, without injecting into games.

## Features

- Save recent gameplay from a configurable replay buffer or record sessions with pause, split, and chapter markers.
- Capture a monitor, game window, or screen region; save screenshots in PNG, JPEG, WebP, or JPEG XR formats.
- Use supported NVIDIA, AMD, or Intel hardware encoders, or software encoders through FFmpeg.
- Capture HDR video, and save vertical clips (9:16, 4:5 or square) with optional on-device captions in the language you speak.
- Configure global hotkeys, audio tracks, microphone controls, and per-game capture settings. Backsight finds about 50 other overlay, chat and recording apps, tells you when one uses the same keys, and offers free ones.
- Browse recordings in the built-in library, with thumbnails, previews, and filters.
- Stays smooth by itself: setup tests how fast your PC records, and when clips stutter Backsight picks a lighter setting at a safe moment and tells you on Home.
- Find highlights in long videos from their sound and markers, and make shorts for YouTube Shorts, Instagram Reels and TikTok, with word-by-word caption styles, a title on screen, and framing that follows the action, keeps a shooter's crosshair in view, leaves the game's HUD out or follows faces in talking and IRL videos.
- Learns from your own videos as you use highlights and shorts, in one private file on your PC: names said in a game are spelled right in captions, the game's own voice lines stay out of captions and picks, and the HUD map of a game is known from the first second of its next short. The highlights sheet says what it used, with **This was wrong** on each line. On the **Learn** page you add more videos to learn a game from, yours or other people's, by file or by pasting a link (downloaded with yt-dlp, fetched on first use), and say which game each one is; Backsight then listens to each one in the background (Resume where it stopped, or Start over), shows what it learned from each, and can delete a learned video while keeping what it learned. From short videos it also learns style, and your shorts then open on the action as those do.
- Optionally connect an AI helper (a model on your PC through Ollama or LM Studio, or an online service with your own key) for better picks, titles and descriptions. It gets only the words said. For a model on your PC, Backsight says how well each one fits your graphics card and picks the best one that does; **Test** measures it on your PC. Finding highlights shows each step live, with the time left, and never waits forever.
- Updates install themselves, signed and checked; **Get new versions early** gets them about two days sooner. After a crash, Home offers a ready-made bug report that you choose whether to post.

## Screenshots

| Home | Library |
| --- | --- |
| ![Backsight home screen](docs/assets/screenshots/home.png) | ![Backsight library](docs/assets/screenshots/library.png) |

| Video settings | Hotkeys |
| --- | --- |
| ![Video settings](docs/assets/screenshots/encoder-picker.png) | ![Hotkey settings](docs/assets/screenshots/hotkeys.png) |

## Requirements

- Windows 10 version 2004 (build 19041) or later, or Windows 11.
- WebView2. Windows 11 includes it; the installer installs it if needed.
- A compatible GPU for hardware encoding. CPU encoding is also available. AMD support is available but has not yet been verified.
- AVX2-capable CPU for on-device captions.
- Optional AI helper: a model on your PC needs Ollama or LM Studio (installed by you) and works best with a graphics card with plenty of memory; an online service needs your own key.

## Install

Download and run `Backsight_<version>_x64-setup.exe` from the [latest release](https://github.com/backsight-app/backsight/releases/latest). The installer is not Authenticode-signed; Windows SmartScreen may require selecting **More info** and **Run anyway**. See the [installation guide](docs/install.md) for details.

## Build from source

See [development setup](docs/DEVELOPMENT.md) for prerequisites and build instructions. The build script checks the toolchain, downloads the pinned FFmpeg build, and creates the installer.

## Documentation and project information

The [documentation index](docs/README.md) links to user guides, privacy information, architecture and platform references, development instructions, and project records.

- [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [Roadmap](docs/ROADMAP.md)
- [Security policy](SECURITY.md) · [Privacy statement](docs/privacy.md)
- [License](LICENSE) · [Third-party notices](THIRD-PARTY-NOTICES.txt)

## License and acknowledgments

Backsight is licensed under [GPL-3.0-or-later](LICENSE). The bundled FFmpeg build is GPL-licensed; its corresponding source is published in the [FFmpeg release](https://github.com/backsight-app/backsight/releases/tag/ffmpeg-8.1.3-slim-r1). See [ADR 0005](docs/adr/0005-license-gpl.md) for the licensing decision.

Backsight uses Rust, Tauri, Svelte, FFmpeg (with x264, x265, SVT-AV1 and other libraries), whisper.cpp and whisper-rs, yt-dlp and Deno (downloaded only when you press Get the downloader), SQLite (public domain, through rusqlite, MIT), Floating UI, the Inter and Sora fonts (SIL Open Font License), and other open-source components. Their licenses and required notices are listed in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt), also available in the app. Captions use OpenAI's Whisper models (base, small and large-v3-turbo, in whisper.cpp's format) and Silero VAD (both MIT), downloaded only when you ask for captions. Faces in shorts are found by the face detector built into Windows. The optional AI helper talks to programs and services you choose (Ollama, LM Studio or an online service); none of them is bundled. The shorts idea was inspired by [AI YouTube Shorts Generator](https://github.com/SamurAIGPT/AI-Youtube-Shorts-Generator) (MIT, no code shared).

All product, service, company and game names (among them NVIDIA, AMD, Intel, Microsoft, Windows, Discord, Steam, OBS, Xbox, YouTube, TikTok, Instagram, OpenAI, Anthropic, Google, Ollama, LM Studio, OpenRouter, Groq, Mistral and DeepSeek) are trademarks of their respective owners. Backsight is not affiliated with or endorsed by any of them or any game publisher.

Some formats Backsight can write (H.264, HEVC, AAC) may be covered by patents in some countries. Backsight is free software and grants no patent license; check local law before commercial use.

## Privacy

Backsight has no account, analytics, or telemetry. Network access is used for update checks, the optional captions-model downloads, the optional video downloader on the Learn page, and the optional AI helper for highlights (off by default; it sends only the words said, never video or sound, to the service you pick). Highlights, shorts and face finding run on your PC, and what Backsight learns from your videos stays in one file there. Problem and crash reports are stored locally and are shared only if you post them yourself. Read the [privacy statement](docs/privacy.md).
