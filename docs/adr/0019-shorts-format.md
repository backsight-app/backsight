# 0019. Shorts: one phone format every site takes

- **Status:** Accepted
- **Date:** 2026-11-20

## Context

[ADR 0018](0018-find-highlights.md) finds the good moments of a long video. The next step is making a short from one: a part of any video, in a shape a phone fills, ready to upload to YouTube Shorts, Instagram Reels or TikTok. People should not have to know what a codec is, and the file must not be refused on upload.

Constraints: the source is never changed or moved (hard rule 6). Recording and the replay buffer must never be disturbed, and a crash on a strange file must not end them. Nothing is injected or hooked (hard rule 1). The slim FFmpeg has no tone-map filter and no libx264 tuning beyond what `content/` lists, so what a short needs comes from `content/encoders.json` (hard rule 5).

## Decision

**One format.** Every short is:

- an MP4 with its index at the front (`+faststart`) and no edit list (`use_editlist=0`), not the crash-safe fragmented MP4: the short is written to `<name>.part` and renamed when complete, which is already safe;
- H.264, 8-bit, 4:2:0, closed GOP with a keyframe every 2 seconds, tagged BT.709;
- AAC-LC, 48 kHz, stereo, with a 10 ms fade in and out so the cut does not click. Only the first audio track is used (the mixed one; sites play only that), and 5.1 sound is mixed down to stereo;
- at most 60 fps. A faster source puts its frames in 60 fps slots and keeps the first of two in a slot; a slower one keeps its own rate;
- 1080 pixels wide: 1080×1920 (9:16), 1080×1350 (4:5) or 1080×1080 (1:1). The picture is the centre crop of the source in that shape, enlarged when the crop is smaller.

**Why enlarged.** A 1080p recording cropped to 9:16 is only 608 pixels wide. Phone sites favour 1080 wide (secondhand: the sites' own pages say little), and a small upload risks plainer processing. [ADR 0015](0015-vertical-clips.md) keeps its "never enlarge" rule for vertical clips, which are for sharing from the PC and are not sized for a site. A short exists only to be uploaded.

**A fixed encode profile, not the user's rate settings.** `shortProfile` in `content/encoders.json` sets variable bitrate at about 12 Mbps with a 25 Mbps ceiling, a keyframe every 2 seconds, a closed GOP and one encoder thread. Someone who records at 50 Mbps would otherwise make shorts the sites refuse (Instagram's limit is said to be about 25 Mbps), and three minutes at 12 Mbps stays under about 300 MB. That limit is the profile's `maxMegabytes` (300, Instagram's): a short longer than about two and a half minutes gets its average and its ceiling lowered to what keeps it under the limit with a sixth to spare, and the ceiling with the profile's 25 Mbit buffer bounds the file's size whatever the picture. The encoder is the H.264 one of the user's family (NVENC, Quick Sync or AMF; x264 for anything else, such as an AV1 or HEVC choice, and when the family has none). If a hardware encoder fails for any reason, the short is tried once more with x264, and the short says so in plain words (the make process prints a `NOTE` line; the Library's short item carries it as `note`).

**HDR.** A PQ (HDR10) source is tone-mapped to SDR by lookup tables: PQ to linear light per channel (1024 steps), a BT.2020 to BT.709 conversion with a soft roll-off of the brightest colours per pixel, then back to sRGB-coded values (4096 steps). Colour conversion goes through 16-bit RGB.

**A separate process.** A short is made by `backsight.exe --make-short <json>`, started below normal priority with no window and in background mode. The request travels as one JSON argument; progress and the answer come back on standard output (`PROGRESS <0-100>`, then `MADE <path>` or `FAILED <message>`). A crash in a strange file cannot end the replay buffer, Cancel is a kill, and the child ends with Backsight even if Backsight crashes.

**Taking turns.** One heavy video job at a time: a short waits while a highlights search runs, and a search waits while a short is being made. A short also waits while a recording runs and while the overload watch says the PC is falling behind. If a recording starts or the PC falls behind during a short, the short is stopped and put back first in the queue.

**Files.** The output is `<title> (short).mp4`, written next to the source when the source is inside the clips folder, else in `<clips folder>\Shorts\`. An outside folder may be read-only and is not in the Library. A name already taken gets ` (2)`. A short is known by that name ending (also with ` (2)`), which is how the Library shows its **Short** badge: a square short cannot be told from a square recording by its shape.

**Safe names.** The title is untrusted text (the user's now, a helper's later). It loses `\ / : * ? " < > |`, control characters, emoji, zero-width and direction marks and private-use characters; spaces are collapsed and dots and spaces trimmed at the ends; a reserved Windows name (`CON`, `NUL`, `COM1`…) gets " short" added; nothing left becomes "Short". The whole path stays under 240 characters (as Windows counts them) with room for ` (99)`.

**Refusals.** Before any work, Backsight refuses in plain words what the slim FFmpeg cannot read or crop: sound in MP3 ("This file's sound is MP3, which Backsight can't read yet."), AC-3 or E-AC-3, or any other sound format it has no decoder for; a video stored turned with a rotation flag ("This video is stored turned, which Backsight can't crop yet."); a file it cannot open. A short is between 1 second and 3 minutes.

**Captions and edges.** With captions on (the Audio page's setting), the making process turns only the short's part of the sound, and 3 seconds either side, into words (the microphone's own track when the file has one, else the mix). An edge that cuts a sentence moves to that sentence's start or end when it is at most 3 seconds away, taking the whole sentence in first and never past 3 minutes, and leaving one out only while the short stays at least 1 second and half its picked length; then the captions are burned in as vertical clips' are. Without captions (switched off, not downloaded, an older CPU) the highlight finder has already moved each edge to the quietest point within 2 seconds. Captions that fail never stop the short: it is made without them.

**Sound and picture in step.** Without an edit list every track starts at 0, so the picture shows the encoder's reorder delay (its B-frames) late and the sound plays the AAC encoder's priming first. The sound waits out the difference, read off the first video packet's `pts - dts` (AMF and Quick Sync don't report their delay up front), and the picture counts from the first frame in the part, so the two stay within a frame. A test checks it on MP4 and MPEG-TS sources, and a hardware test on each H.264 hardware encoder. MPEG-TS and FLV have no keyframe index, so a seek in them goes back 10 seconds (the longest keyframe gap Backsight records) and none at all near the file's start.

**Free space.** Before each short Backsight checks that the clips drive has room for the largest file it could be (the 25 Mbps cap, plus 50 MB), and says plainly when it doesn't.

**After a restart or a crash.** Shorts not made yet are written down in `%APPDATA%\Backsight\shorts-jobs.json` (through the same flushed temp-file-then-rename record as vertical clips' jobs), with each one's `.part` once its process names it. At the next start every half-written `.part` is deleted, shorts of videos that are gone are dropped, and the rest wait their turn again. One whose process was running when Backsight ended without quitting (a power cut, End task) is made again: each short runs in a process of its own, so a crash in the file ends only that process, and that short fails. One that was running at two such ends in a row is given up on, in case it is what takes the PC down (a graphics driver crash): it shows as failed with "Backsight closed twice while making this short, so it stopped trying. Try again." Quitting, Cancel and a recording starting stop a job on purpose, so it is made again. The sheet's edits (titles, edges, which highlights are ticked, the shape) are saved beside the video's highlights in `%APPDATA%\Backsight\highlights\` (Make a short's sheet apart), written in the background a moment after the last edit and at quit, and tidied away once neither the video nor its MKV or MP4 copy is left.

**Known shortcuts.**

- Any failure of a hardware encoder is retried with x264, also a read error that would fail again.
- Most failures inside the making process show one general message ("Backsight couldn't make the short. Try again, or try another part of the video.") and put the detail in the log.

## Alternatives considered

| Option | Why not |
| --- | --- |
| Keep the source's size (ADR 0015's rule) | A 9:16 crop of 1080p is 608 wide, which phone sites process more plainly or ask to be larger |
| Use the user's own rate settings | A high-quality setting breaks upload limits, and an AV1 or HEVC choice is not taken everywhere |
| Crash-safe fragmented MP4 | `.part` plus rename is already safe, and the fragmented form is for files still being written |
| Make the short in a thread of the main process | A crash in a strange file would end the replay buffer, and background mode would not cover FFmpeg's own threads |
| Copy the streams without re-encoding | A crop and a new size need new pictures, and the cut would land only on keyframes |
| Tone-map with an FFmpeg filter | The slim FFmpeg has none |

## Consequences

Every short is the same safe file whatever the source was, so uploads work the same on every site and the file is small enough for them. Enlarging adds nothing to the picture's detail, and a short from a low-resolution source looks soft. Making a short costs a full re-encode and so takes a fraction of the short's length on a PC with a hardware encoder and longer on x264. Shorts wait while a game is recorded, so nothing slows the game down. The shortcuts above are listed so they can be found later.
