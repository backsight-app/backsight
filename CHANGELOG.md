# Changelog

Each release lists **Major** and **Minor** changes. Versions are `0.1.<build>`; the newest section is also the release's notes on the [Releases page](https://github.com/backsight-app/backsight/releases).

## 0.1.25 - 2026-12-08

### Major

- The video downloader is gone from the Learn page. YouTube's terms don't allow downloading videos with other tools, and downloads kept breaking or slowing down whenever YouTube changed. Backsight now removes the downloader's two programs (yt-dlp and Deno) from your PC by itself. Videos it already downloaded stay, with what it learned from them.
- New: put a video in your **Learning videos folder** and it shows up on the Learn page by itself within about a minute, once it has finished copying. **Open the folder** is on the Learn page.
- Your own YouTube videos: the Learn page links to **YouTube Studio**, which has a Download button for each video you uploaded, and to **Google Takeout**, which gets them all at once.

### Minor

- A link added in 0.1.24 that never finished downloading now says to get the video yourself and add its file.
- Also in this version: everything new in 0.1.24 (see its notes on the Releases page) except its downloader. 0.1.24 went only to people who get new versions early.

## 0.1.24 - 2026-12-07

### Major

- Backsight learns from your videos, on your PC only: names said in a game are spelled the way earlier videos of it were, a game's own voice lines (heard in three or more of its videos) are left out of captions and never picked as highlights, the parts of the picture a game never changes (health bars, maps) are known from the first second of its next short, and the kind of video is remembered per game. The highlights sheet says what it used, each with **This was wrong** to stop it at once. All of it is kept in one file on the PC; an AI helper gets only a short note of it.
- New **Learn** page: add video files to learn a game from (pick them or drop them on the page), your own recordings or other people's videos, and say which game each one is and whose it is. Your own videos count most. **Forget this video** removes what was learned only from it; the file stays.
- The Learn page can download a video from its link (YouTube and many other sites), up to 1080p, after one press of **Get the downloader** (yt-dlp and Deno, fetched from their own pages, checked and kept up to date by Backsight). The row shows how far it is, with **Stop** and **Try again**, and the game is guessed from the title. Downloads go to the new **Learning videos folder** (General page), next to your clips, never mixed with them. Download only videos you may download; YouTube's terms apply.
- Backsight now learns from each video on the Learn page by itself once its game is chosen: it listens to what is said (with the captions model) and keeps the names and the game's own voice lines, one video at a time, in the background, never while you record. The row shows how far it is; **Stop** keeps what was heard, **Resume** goes on from there and **Start over** forgets that video's lessons and listens again. A notification says when a video is learned.
- Each learned video on the Learn page shows **What Backsight learned** from it: the names and the game's own lines it heard, how many videos each was heard in, and **This was wrong** on each one. **Delete the video, keep what was learned** sends the video file to the Recycle Bin; what was learned stays.
- The Learn page also learns the style of short videos (up to 3 minutes), such as Shorts by creators you like: how soon the action starts, how often the shot changes, how fast people talk and how long they are. Once 3 short videos of a game say it, your shorts of that game open the same time before the action as theirs do (instead of always 5 seconds), and the highlights sheet says so, with **This was wrong**.
- Fixed: a video link YouTube refused now says why (for example "sign in to prove it isn't a bot") instead of "can't be downloaded right now", and Backsight updates the downloader and tries once more when that may help.
- Fixed: listening to what is said in a long video (Find highlights with the AI helper, and the Learn page) could stop part way with an error, from a fault in the speech library's stop check.

### Minor

- Safer with videos from elsewhere: the Library's pictures and previews, a video's still in the highlights sheet and joining a download are made in a separate helper, so a damaged video can no longer close Backsight (and lose your instant replay).
- An AI helper key works only at the address it was saved with, and is never sent over plain `http://` except to your own PC. If you had typed in your own address for a service, enter the key once more.
- Backsight opens only files on your PC's drives (or a network drive you connected as a letter, like Z:), never a network address typed in another way.
- The downloader's tools only update to versions that have been out for 2 days, and never to an older version.
- Downloaded videos can't get a name that hides their real file type or that Windows keeps for devices.
- **Delete the video, keep what was learned** is offered only for videos Backsight downloaded, and only deletes them from your Learning videos folder.
- Typing with AltGr (Polish, German and other keyboards) no longer sets off a Ctrl+Alt hotkey.
- A clips folder at the top of a drive (like `D:\`) shows only the clips at that level, not every folder on the drive, and very deep folders are skipped.
- An unplugged drive no longer empties the Library's memory of its clips.
- 4K recording to a slow hard drive no longer stops with "the drive couldn't keep up" during a short pause.
- A recording saved again after a crash is no longer kept twice.
- A short whose half-made file went missing is no longer made again when the short already exists.
- Lossless audio shows its real bitrate, and sliders always land on a step.
- The Learn page says when a step couldn't be kept, a game's on-screen layout is learned again after its size changes, and the knowledge bank's size limit removes old one-off facts first, never your own choices.
- Leftover temporary files from the knowledge bank and the downloader are cleaned up, also after the Learning videos folder moves.
- The privacy page and the Diagnostics page now say exactly what logs, problem reports, the knowledge bank and uninstalling keep.

## 0.1.22 - 2026-11-27

### Major

- Vertical clips can be tall (9:16), 4:5 or square: pick the shape on the Instant Replay page.
- New Shorts page and Find highlights: Backsight listens to a long video and picks its best moments (loud moments, shouting, your markers and saved clips). Start it from a video in the Library, or switch on finding after each recording. It runs quietly in the background and works without AI.
- Make shorts: tick the highlights you like, set their title, start and end, pick the shape and press **Make shorts**. Each one is cut from the video, cropped to a phone shape at full 1080 width and saved as an MP4 that YouTube Shorts, Instagram Reels and TikTok take. In the Library, **Make a short** does the same for any video, shorts get a **Short** badge and **Copy title**, and the work runs quietly while you are not recording. With captions on, shorts get their words in the picture and never start or end in the middle of a sentence; highlights start and end at a quiet moment.
- Shorts follow the action: the picture glides to where things happen instead of always showing the middle (switch on the Shorts page). Mark your webcam once per game in the sheet, and tall shorts show it whole on top with the game below.
- **What kind of video?** in the highlights sheet, remembered per game: first-person shooter, third-person or action, strategy or MOBA, sports or racing, talking or podcast, IRL or vlog, or other. Shooters keep the crosshair in view; for action, strategy and sports games the parts of the picture that never change (health bars, maps, buttons) are left out when following the action; talking and IRL videos follow faces, found by Windows' own face detector, and follow the action when no face is in view. The AI helper is told the kind, and never to pick a moment for a game's announcer or character voice lines.
- Optional AI helper for highlights (Shorts page, off by default): connect Ollama or LM Studio on your PC, or an online service with your own key (OpenAI, Anthropic, Google Gemini, OpenRouter, Groq, Mistral, DeepSeek). It reads only the words said, never your video, and suggests better picks with titles and descriptions to paste. An online service is asked only when you press **Ask**, after seeing how many words it gets; keys stay in Windows Credential Manager and are removed when Backsight is uninstalled.
- AI helper is easy to set up for every service: one status line says where it stands (not installed, not running, needs a key, no model yet, ready, or exactly what went wrong), with one button for the next step: **Start** a helper on your PC, **Download** a model with a progress bar, **Get a key**. A helper started later is noticed without a restart. Wrong key, no credit, too many questions and a service having trouble each get their own message. The screen before connecting is three short lines.
- Find highlights shows each step with a live line: listening ("12:30 of 33:50, about 8 min left"), loading the AI model, the AI writing its answer word by word, saving the picks. Time left comes from speeds measured on your PC. A step that gets nowhere for a minute says why; after three minutes the AI is asked once more, then Backsight keeps its own picks with a note, so it never waits forever. Closing the window leaves a small chip on the Library and Home that shows how far it is and opens it again.
- AI helper on your PC: each model in the list says whether it fits your graphics card, about how long a 10-minute video takes (measured on your PC once used, else an estimate), whether its picks are quicker and simpler or slower and smarter, its download size and the memory it uses. **Best available** picks the smartest model that fits and leaves a tenth of the graphics card free for your game, preferring models Backsight knows answer well (it used to pick by name, so a small or coding model could win). **Test** measures the model's real speed on your PC. When a model doesn't fit, a button switches on Ollama's memory-saving settings after explaining what they change; **Undo** removes them.
- A livelier window: status dots that pulse while working, counters that glide, progress bars, a tick when settings save, pages that ease in, a recording pulse in the side menu, key caps that light up on the Hotkeys page, and a small celebration for your first clip and first short. All of it stops when Windows is set to reduce animations.

### Minor

- New **Title on screen** switch (highlights sheet and Shorts page, off by default): shows a short's title large at the top for its first 3 seconds.
- **Caption style** for shorts (Shorts page, with a moving preview of each): Bold, the big TikTok look with the word being said in yellow (new default), Word box, Subtitle bar or Classic.
- Shorts captions no longer skip sentences: speech that got no words is listened to a second time.
- Shorts still waiting when you quit are made the next time Backsight starts, and the highlights sheet keeps your titles, edges and ticks after a restart.
- Shorts keep sound and picture in step, also when made from MPEG-TS or FLV files, and Backsight checks there is room on the drive before making one.
- A recording split into parts is searched for highlights as one video, and clips saved during it count as highlights in the part that holds them.
- Recordings still waiting to be searched when you quit are searched the next time Backsight starts.
- Vertical clips and a newly saved clip's captions go first: finding highlights waits for them between its steps.
- Find highlights also picks lively talk (laughs, fast back-and-forth) in videos that are mostly talking, like podcasts, without AI.
- A long short gets a slightly lower bitrate so it stays under 300 MB, Instagram's limit.
- When the graphics card can't make a short and your processor makes it instead, the sheet says so.
- A short made from a clip that already has captions uses them, with your edits, instead of listening again.
- A loud moment's short opens a few seconds before the action instead of 20 seconds early, so its title comes from the action too.
- Shorts show their captions a few words at a time, timed word by word, so the words on screen are the ones being said; words said just outside the short no longer show.
- Following the action in edited videos: the picture jumps with each new shot instead of sliding after it, keeps still in quick shots, and only moves when the action stays somewhere else for a second.
- The highlights sheet: titles come from the first words said (with captions downloaded), else the game's name; **Play** plays just the picked part inside the sheet (or shows five pictures when the window can't play the file); a **Captions** switch, also on the Shorts page. In the Library, a short made from an AI helper's pick has **Copy title and description**. The Shorts page says game music can get a short claimed.
- New **Spoken language** setting (Audio page, with captions): pick the language you speak instead of letting Backsight guess, which can go wrong on short or noisy clips. Captions, shorts, titles from the first words and finding highlights all use it.
- Two optional bigger caption downloads on the Audio page: **Better captions** (190 MB) gets many more words and names right everywhere, about three times slower; **Best captions for shorts** (574 MB) is a little better again but slow, so it captions only shorts.
- The captions download works behind a proxy set in Windows.
- Captions in Arabic and Hebrew read right to left in vertical clips and shorts, Thai letters and emoji are never split across lines, and clips still waiting for captions when Backsight was closed get them at the next start.
- Captions no longer start with a stray full stop.
- Small local AI models that answer with just the moment (a few seconds) now get a whole short around it, starting on a sentence, instead of the answer counting as one that didn't make sense.
- Pressing **Start** for Ollama shows "Starting…" while it gets ready (about 20 seconds) instead of a problem.
- The AI helper's status check no longer fills the log with a line every few seconds.
- The AI consent screen links each service's own data terms.
- With the AI helper, a pick starts on its hook, the sentence that would make someone stop scrolling, when that sentence is said inside the pick.
- With the AI helper, a long video keeps the picks of the parts that worked when one part fails, with a note saying so.
- The AI helper reads long videos in 20-minute parts that overlap (by a minute, or by the short's length when that is longer), so a moment at the edge of a part isn't cut in two.
- An AI helper that can't be reached is noticed at once, before Backsight spends minutes reading what was said.
- One settings view per page: the Simple/Advanced switch is gone. Extra encoder options sit under **More options** on the Video page.
- Backsight keeps its last five logs (was one), plus one log per highlights search.
- Find highlights listens several times faster: it reads a whole video with the standard captions model (shorts keep the better ones), and a search you start yourself uses more of the processor.
- After an Ollama model answers, Backsight says when only part of it fit on the graphics card and a smaller model would be faster.
- Shorts' captions keep every word: "I got you" no longer loses "you", and numbers and words like "don't" said slowly stay whole. In all captions, words in braces survive and a line with an arrow (-->) in it is no longer lost.
- Converting to MP4 no longer makes a "(2)" copy of a clip that was already converted, and a half-made vertical clip is cleaned up only when it is really Backsight's.
- A library folder at the top of a drive (like `D:\`) no longer gives the window access to the whole drive.
- Highlights found in recordings on a drive that isn't plugged in are kept.
- When Windows refuses **Start with Windows**, a notification says so and only that switch goes back.
- **Maximum bitrate** shows next to its VBR choice instead of inside More options.
- Quitting while a clip's captions are being made no longer leaves the captions helper running for a few minutes, which could also make an update fail.

## 0.1.21 - 2026-11-20

### Major

- Setup tests how fast your PC records and picks lighter video settings if it can't keep up.
- When clips stutter, Backsight lightens a video setting by itself right after your next clip or recording, and tests again after a graphics driver update.

### Minor

- Home keeps a note of any setting Backsight changed by itself until you dismiss it.
- A recording started on a full drive no longer leaves an empty unfinished file behind.
- Safer housekeeping: "Start with Windows" says when Windows refuses it, and a conversion to MP4 cut off at shutdown no longer makes a second copy.

## 0.1.20 - 2026-11-20

### Major

- After a crash, Backsight offers a ready-made bug report you can choose to send.

### Minor

- Every control works with the keyboard, and screen readers explain each setting and announce saves.
- Faint text and the main buttons are easier to read.
- The side menu warns when the clips drive has less than 5 GB free.
- Updated components, including the window framework (Tauri 2.12.7).

## 0.1.19 - 2026-11-20

### Major

- Optional early updates: General -> Updates -> Get new versions early.

### Minor

- New versions reach everyone about two days after release, once early testers have tried them.

## 0.1.18 - 2026-11-20

### Major

- The window no longer freezes for a few seconds when Backsight starts recording a new game's sound.
- Backsight can no longer hang while closing or changing its hotkeys.

### Minor

- A hotkey listener being replaced ignores keys, so an old binding never fires after you change it.

## 0.1.17 - 2026-11-20

### Major

- Damaged or unusual video files (no picture or sound, broken time stamps) are refused plainly instead of crashing Backsight or using gigabytes of memory for thumbnails, previews, captions and repairs.
- Fixed a rare memory-safety problem in game-only audio when Windows was slow to start it.
- Fixed a rare problem when screen or game-window capture stopped while a picture was arriving.

### Minor

- Freeze reports read the stuck part of Backsight correctly.
- The Windows Ease of Access box is no longer treated as a game.
- A deep check (fuzzing, mutation testing, a 3-hour run) added about 400 tests; memory and graphics memory stay steady over long sessions.

## 0.1.16 - 2026-11-19

### Major

- A recording left running while the PC sleeps no longer shows one frozen picture for the whole sleep: the gap is cut out like a pause.
- Automatic updates never stop a recording that started while the update was downloading.
- A finished clip is kept if its final rename fails, instead of being deleted.
- "Give Backsight other keys" checks the new keys first, keeps a key's old binding if another program holds the new one, and shows "Done" with the new keys.

### Minor

- Captions: no error pop-up when quitting mid-job or when sound and microphone are both off; long clips get more time; messages name the final vertical clip.
- A pop-up or recording dot whose page keeps crashing is no longer rebuilt forever.
- Hotkeys still work after their key was let go in an administrator window.
- Less background work while another program is in front of the game; less graphics memory held after switching game windows.
- Library skips Windows system folders when the clips folder is a drive root.
- Release pipeline hardened: actions pinned to exact versions, only the newest main is released, FFmpeg checked on every release.

## 0.1.14 - 2026-11-19

### Major

- No app changes.

### Minor

- README banner: current tagline and default clip key (Alt+C).
- Shorter release page header.

## 0.1.13 - 2026-11-19

### Major

- No app changes: repository and documentation release.

### Minor

- README rewritten: features, requirements, hotkeys, build steps, documentation index and credits.
- Release notes now list Major and Minor changes; the changelog uses the same layout.
- Documentation index and install guide condensed.

## 0.1.12 - 2026-11-19

### Major

- Hotkey clash detection: finds about 50 overlay, chat, recording and screenshot apps (NVIDIA app, AMD Software, Discord, Steam, OBS, ShareX, Xbox Game Bar, PowerToys and more), reads their saved keys where possible, and detects keys another program holds. Home and Setup offer **Give Backsight other keys**; the Hotkeys page lists every app's keys. Read only ([ADR 0017](docs/adr/0017-other-apps-hotkeys-read-only.md)).

### Minor

- Fallback keys: Alt+X, Ctrl+Alt+X, Alt+N, Alt+Shift+N (Alt+V is NVIDIA's chat push-to-talk).

## 0.1.11 - 2026-11-19

### Major

- Intel Quick Sync zero-copy encoding (H.264, HEVC): 60 FPS on Iris Xe.
- Quiet updates: no installer window; the first start of a new version opens the window.

### Minor

- Library: thumbnails for HDR (JPEG XR) screenshots; **Remove damaged originals** for files kept after crash recovery.
- Captions prompt includes "Backsight" and the game name for correct spelling.
- Fixed: blank thumbnails on new clips; Home's Screenshot tile capturing Backsight itself; "Use a lighter setting" sizing the wrong monitor; Windows shell panels (ShellHost) detected as a game; Open folder errors not logged.

## 0.1.8 - 2026-11-18

### Major

- Burned-in captions on vertical clips.
- Replay survives a move to another monitor; the kept footage is saved as an extra clip.

### Minor

- Notice for exclusive full screen in game-window mode.
- HDR window capture falls back to SDR after three failures; monitor-change restarts are capped.
- Fixed: browsers taking over game-window capture; resized still windows; full-drive MP4 conversion message; vertical-clip job recovery and duplicates; caption rendering edges.
- Problem reports and crash text point to GitHub issues.

## 0.1.7 - 2026-11-18

### Major

- Redesign: new Home (game, replay timeline, Record and Screenshot tiles, recent captures), dark theme, bundled Inter and Sora fonts.
- Automatic updates: checked at start, hourly and when the window opens; installed automatically when idle ([ADR 0014](docs/adr/0014-updates-from-github-releases.md)).

### Minor

- Installer offers to close a running Backsight.
- Side menu shows new Library items and free space on the clips drive.

## 0.1.4 to 0.1.6 - 2026-11-18

### Major

- Vertical clips (9:16) for Shorts, TikTok and Reels ([ADR 0015](docs/adr/0015-vertical-clips.md)).
- On-device captions with whisper.cpp, `.srt` per clip, opt-in 61 MB model ([ADR 0016](docs/adr/0016-on-device-captions.md)).
- New default hotkeys: Alt+C clip, Alt+R record, Alt+S screenshot (full table in the README).

### Minor

- **No key** option for every action.
- NVIDIA overlay clash notice with **Give Backsight other keys**.

## 0.1.3 - 2026-11-18

First public release. Covers all development up to this point; hotkeys named in older notes predate 0.1.6.

### Major

- Instant Replay: RAM ring buffer, keyframe-aligned trimming, clip saved without re-encoding in about 0.25 s.
- Recording: start, stop, pause, split every N minutes, markers as chapters, optional MKV-to-MP4 remux.
- Screenshots: screen, active window and region; PNG, JPEG, WebP; copied to the clipboard.
- Capture: Windows.Graphics.Capture, no injection or hooks; zero-copy GPU conversion to NVENC, AMF or Quick Sync. Monitor or game-window capture.
- HDR: 10-bit HEVC video (NVIDIA) and JPEG XR screenshots.
- Audio: desktop or game-only sound, microphone with mute and push-to-talk, separate tracks, device changes followed live.
- Crash recovery for interrupted recordings.
- Library: thumbnails, hover previews, tabs and filters.
- Installer (NSIS, per user, no admin) with a slim FFmpeg 8.1 build.

### Minor

- First-run setup tests the encoders and recommends a setting.
- Encoder catalog: NVENC, AMF, Quick Sync (H.264, HEVC, AV1), x264, x265, SVT-AV1, AOM; AAC, Opus, FLAC, ALAC, PCM; 8 containers.
- Clips named after the game, optional per-game folders.
- Own pop-ups, sounds and recording dot that show over games and during Do Not Disturb.
- Overload warning with **Use a lighter setting**.
- Diagnostics page with live engine counters; local crash and problem reports, never sent.
- Start with Windows (tray only); Simple and Advanced settings; Reset to defaults per page.
- Light defaults: 1080p60, NVENC preset P1, no B-frames, still-screen frame-rate reduction.
- Measured cost: about 3-5% FPS with Instant Replay on (Tomb Raider 2013); automated performance check in CI.
