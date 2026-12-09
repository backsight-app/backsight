# Architecture decision records

Each ADR records one decision: the context, what we chose, what we gave up. New ADRs copy [template.md](template.md) and take the next number. Superseded ADRs stay, marked as superseded.

| # | Decision | Status |
| --- | --- | --- |
| [0001](0001-no-shadowplay-integration.md) | Build our own capture stack instead of integrating ShadowPlay | Accepted |
| [0002](0002-rust-engine-tauri-ui.md) | Rust engine with a Tauri 2 + Svelte settings window | Accepted |
| [0003](0003-ffmpeg-for-encoding.md) | FFmpeg (libav*) for encoding and muxing | Accepted |
| [0004](0004-wgc-capture-no-injection.md) | Windows.Graphics.Capture, no game injection | Accepted |
| [0005](0005-license-gpl.md) | License under GPL-3.0-or-later | Accepted |
| [0006](0006-data-driven-settings.md) | One data file drives options, UI and explanations | Accepted |
| [0007](0007-raw-input-hotkeys.md) | Raw Input for global hotkeys | Accepted |
| [0008](0008-interrupted-recording-files.md) | Mark unfinished recordings by name and recover them by copy | Accepted |
| [0009](0009-local-test-build-updates.md) | Local test builds update from a folder, not the internet | Accepted (public releases: ADR 0014) |
| [0010](0010-own-pop-ups-and-sounds.md) | Backsight's own pop-ups, recording dot and sounds | Accepted |
| [0011](0011-nsis-installer.md) | Ship a per-user NSIS installer | Accepted |
| [0012](0012-window-and-monitor-capture.md) | Capture a chosen monitor or the game's window, at a fixed output size | Accepted |
| [0013](0013-rename-to-backsight.md) | Rename the app from Clipwise to Backsight | Accepted |
| [0014](0014-updates-from-github-releases.md) | Installed copies update from GitHub Releases | Accepted (amended 2026-11-18: automatic checks; 2026-11-20: early channel) |
| [0015](0015-vertical-clips.md) | Make vertical clips from the saved clip, in the background | Accepted (amended 2026-11-21: shapes) |
| [0016](0016-on-device-captions.md) | Caption the microphone on the PC with whisper.cpp, after the save | Accepted |
| [0017](0017-other-apps-hotkeys-read-only.md) | Find other apps' hotkeys by reading, never by hooking | Accepted |
| [0018](0018-find-highlights.md) | Find highlights from sound and markers, in a separate low-priority process | Accepted |
| [0019](0019-shorts-format.md) | Shorts: one phone format every site takes | Accepted |
| [0020](0020-ai-helper.md) | An optional AI helper for highlights: text only, the user's own service | Accepted |
| [0021](0021-shorts-framing.md) | Shorts follow the action, and a webcam box stacks the tall short | Accepted |
| [0022](0022-knowledge-bank.md) | Learn from videos into a local knowledge bank | Accepted, not built yet |
| [0023](0023-local-model-fit.md) | Pick the local AI model by how it fits the graphics card | Accepted |
| [0024](0024-learn-page-and-downloader.md) | Learn from added videos, with a built-in downloader that fetches yt-dlp on first use | Partly superseded (downloader removed in 0.1.25) |
