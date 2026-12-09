# 0024. Learn from added videos, with a built-in downloader that fetches yt-dlp on first use

- **Status:** Partly superseded 2026-12-08: the downloader was removed in 0.1.25 (YouTube's terms, and downloads kept breaking or slowing down). Videos now come in by file or through the Learning videos folder, which Backsight watches; the rest stands.
- **Date:** 2026-11-27

## Context

The knowledge bank ([ADR 0022](0022-knowledge-bank.md)) learns from work Backsight already does, so it only knows games the user has made shorts or searched highlights of. Learning from other creators' videos needs a way to bring those videos in, and Backsight couldn't tell which game a downloaded file shows: `game_of` reads it from the start of a Backsight recording's name (`<game> <date> <time>`), so every downloaded file became its own "game" and nothing learned from one applied to the next. Learning a long video also takes many minutes and must survive a stop, a crash or a restart without starting over.

Downloading from YouTube needs yt-dlp, the maintained successor of youtube-dl. YouTube's terms of service forbid downloading without YouTube's own download button, and in 2020 youtube-dl's repository was taken down on a copyright claim before GitHub restored it. YouTube changes often to break downloaders, so yt-dlp ships new versions every few weeks, and since late 2025 it needs a JavaScript runtime (Deno 2.3 or later) to download from YouTube. YouTube serves better than 360p only as separate picture and sound streams, which yt-dlp joins with a separate `ffmpeg.exe`; Backsight ships FFmpeg's libraries, not its programs.

## Decision

A **Learn** page lists the videos Backsight learns from. A video is added by pasting a link, dropping a file or picking one; each one is asked **Which game is this?** (guessed from the title, tags and games already in the bank) and **Whose video?** (the user's own or someone else's, which weighs less as in ADR 0022). The bank's schema 2 keeps, per video, its game, whose it is, title, source link and learning state, and `game_of` asks the bank before the file name.

Learning ("digesting") runs as a background process in stages (words, names and the game's voice lines, kind of video, overlay map, faces, later the analysers of ADR 0022 step 2). Each finished stage is recorded, so **Resume** continues at the next one after a stop, crash or restart and **Start over** clears that video's evidence first. The row shows Waiting, Downloading, Learning, Learned, Stopped part way or Failed, and a notification says when a video is learned or stopped.

The downloader is built in but not bundled. **Get the downloader** fetches `yt-dlp.exe` and Deno from their own GitHub releases over HTTPS into `%APPDATA%\Backsight\tools`, each checked against its release's SHA-256 list, the same way the captions models are fetched. Backsight keeps them current itself: when the downloader is used and the last check is over a day old, or a download fails in a way an old yt-dlp causes, it fetches the latest release, checks it and swaps it in only once the new copy runs. yt-dlp is started hidden and below normal priority, never while recording, with machine-readable progress; it downloads the picture (up to 1080p, H.264 first, then VP9 or AV1) and the sound (AAC first, then Opus) as two files, and Backsight joins them into one MP4 with its own FFmpeg libraries through a `.part` file. Downloads go to the **Learning videos folder** (`Videos\Backsight\Learn` by default), which the Library leaves out. Errors such as a private, members-only or age-restricted video, a live stream, or YouTube asking to sign in are each shown in plain words; the link box says once that only videos the user may download should be downloaded and that YouTube's terms apply.

The maintainer accepted the legal risk of offering this in a public repository.

## Alternatives considered

| Option | Why not |
| --- | --- |
| No downloader: add files only | Safest, but the user then needs another tool and a second step for every video; kept as one of the three ways in |
| Use a yt-dlp the user installed themselves | Safer for the repository, but most users have none, and an old one fails on YouTube; still possible later as a setting |
| Bundle yt-dlp and Deno in the installer | Adds tens of megabytes for a feature most never use, and the bundled copy goes stale between Backsight releases while YouTube keeps changing |
| Let yt-dlp update itself (`-U`) | Works for its exe, but Backsight couldn't check the new copy before using it or keep the old one if it fails |
| Download a slim `ffmpeg.exe` too, for yt-dlp to merge | Another program to fetch, check and update, when Backsight's own libraries already join the two streams |
| Read the browser's cookies when YouTube asks to sign in | Would read the user's browser sign-ins; Backsight explains the error instead |

## Consequences

Learning from other creators' videos becomes one paste. The bank finally knows each video's game, so the "each download is its own game" problem is gone for files added any way. Backsight now talks to GitHub for the tools and to the video's site when a link is pasted (in [privacy.md](../privacy.md)); without a pasted link nothing changes. The downloader breaks whenever YouTube changes faster than yt-dlp; the daily update check and the update-on-failure retry keep that short, and the error says so plainly. The repository may receive a takedown notice; the feature is self-contained (the Learn page's link box, `tools.rs`, the download job) so it can be removed without touching the rest of the bank. Third-party notices list yt-dlp (Unlicense; its exe bundles GPLv3+ parts) and Deno (MIT) under what is downloaded on first use.

## Notes from building it (2026-11-28)

- The **Learning videos folder** defaults to `Videos\Backsight Learning`, beside the clips folder rather than inside it, so the Library, the highlights search and "whose video is this" never take downloads for the user's own clips. A video in that folder counts as someone else's wherever the user moves the folder.
- yt-dlp already runs as its own hidden, below-normal-priority process, so Backsight doesn't wrap it in a second helper process: a background thread in the app starts it, reads its progress and joins the two streams (a stream copy, no decoding) with `remux::join`. Downloads wait while recording, and one running stops when a recording starts and goes on afterwards from its work folder, as **Try again** does.
- Deno's zip is unpacked with Windows' own `tar.exe` instead of adding a deflate decoder.
