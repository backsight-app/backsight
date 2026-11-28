# 0018. Find highlights from sound and markers, in a separate low-priority process

- **Status:** Accepted
- **Date:** 2026-11-20

## Context

Long recordings hide a few good moments. People want Backsight to point at them so they can cut a short without scrubbing through hours. The first step is only finding the moments; making the short comes later.

Constraints: nothing leaves the PC. No hooks or injection and no reading of the game (hard rule 1). No picture analysis: hours of video cost far more to read than their sound. Recording and the replay buffer must never be disturbed, and a crash while searching must not end them. Saved recordings are never rewritten (hard rule 6). No AI service is needed for a useful first version.

## Decision

**Signals.** A highlight comes from three kinds of evidence, each with a score:

- a marker the player set during the recording (100),
- a clip saved while the recording ran (90),
- sound (up to 80): how many dB the game sound sits above its own rolling level (the median of the surrounding 60 seconds either side), and it must stay loud for at least 2 seconds, so a single bang is smoothed away. When the recording has separate audio tracks, the voice track counts with weight 1.5, so shouting stands out even in a loud game.
- lively talk (below 30, the weakest sound moment's score, so it never pushes a fight out), for videos that are mostly talking, like podcasts, which never get loud enough to count as sound: in 10-second stretches of the voice track (else the mix) that are mostly sound with short pauses, how much louder the talk is plus how much more it goes up and down between half seconds, each the stretch's median, against the median of the stretches a minute either side. A lasting change (a lobby, then a match; the volume turned up) becomes the new usual. A moment from it is centred on its liveliest point.

The pure scoring lives in `backsight-highlights` with unit tests. The levels come from `audio_levels` in `backsight-encode`. The default length of a highlight is a setting (15 to 180 seconds, 30 by default).

**A separate process.** A search runs as `backsight.exe --find-highlights <seconds> <no|words|any> <part>...`, started below normal priority with no window, and puts itself in background mode. A crash in it cannot end the replay buffer, and cancelling is killing it. Its answer is one line on standard output, `FOUND <json>` (one result per part) or `FAILED <message>`, after `PROGRESS <0-100>` lines for the Library. Between two heavy steps (each 5 minutes of words read for the AI helper, and before asking it) it prints `NEXT?` and waits for a line on its standard input: Backsight answers once no vertical clip runs and no saved clip waits for its captions, so those go first (one vertical clip at a time, on the waiting search's turn), and that waiting doesn't count toward the search's time limit. One search runs at a time. A queue waits while a recording is running, and while the overload watch says the PC is falling behind (the search is killed and retried later).

**Results kept in files.** `%APPDATA%\Backsight\highlights\<key>.json`, where the key comes from the recording's path without its extension, so a recording's MKV and its MP4 copy share one result. A result is dropped when the file's size or modified time changes, when another highlight length is asked for, or when the format version is older. Writes are atomic (temporary file, then rename). At start Backsight drops results whose file is gone and keeps at most 200.

**Split recordings are searched as one.** At stop, Backsight notes which files a recording split into (`<key>.parts.json` beside each part). The search reads every part's sound one after another as one video, finds the moments over all of it, and puts each moment back in the part that holds most of it (moved inside that part when it crosses a split). Each part gets its own result.

**The after-recording to-do list** is `%APPDATA%\Backsight\highlights-todo.json` (written atomically; a damaged one is set aside as `.damaged`, never overwritten). A recording goes on it when it stops, also when quitting, and comes off once searched or cancelled, so the next start picks up what quitting cut off.

**Saved clips are kept beside the results**, as `<key>.saves.json` (in each part's own time for a split recording), not as chapters in the recording. Chapters would force a full copy of a crash-safe MP4 when recording stops, which for a long recording costs gigabytes and time.

**Settings.** A new `shorts` section with no settings version bump: older builds ignore the section and keep working.

**Known shortcuts.**

- A moment crossing a split is moved inside one part, not joined across the two files.
- A vertical clip waits for a short being made, and for a search's sound reading or its AI question, which aren't interrupted.
- No caption-based edges yet: highlights start and end by sound only (planned for the next phase).
- Lively talk is judged from loudness alone, so busy game sound in a mixed track can read as talk; voice activity or the words would tell them apart.

## Alternatives considered

| Option | Why not |
| --- | --- |
| Analyse the picture | Hours of video cost far more than their sound, and game footage is not reliably readable |
| Read the game (memory, overlays, hooks) | Breaks hard rule 1 and risks anti-cheat |
| Search in a thread of the main process | A native crash would end the replay buffer, and background mode would not cover it cleanly |
| Save clip times as chapters | Forces a full copy of a crash-safe MP4 at stop |
| One result per file, MKV and MP4 separate | The same recording would be searched twice |
| Online AI to pick moments | Not needed for a useful first version, and it would send what is said away. May come later as an optional helper, text only |

## Consequences

Finding highlights works offline and costs nothing while you play, since it waits for recording and for a busy PC. Results survive restarts, but a moved or renamed file is searched again. Quiet but good moments (a joke, a story) are missed until captions-based finding arrives. A new `shorts` settings section is ignored by older builds, so going back a version loses those choices but nothing else.
