# 0022. Learn from videos into a local knowledge bank

- **Status:** Accepted (videos added on a Learn page and their game kept in the bank: [ADR 0024](0024-learn-page-and-downloader.md))
- **Date:** 2026-11-23 (accepted 2026-11-24)

## Context

Find highlights and shorts treat every video as the first one they have seen. They don't know that a game's HUD sits in the same place in every recording, that a game's characters say the same voice lines (which end up in captions and in the AI's picks), how a creator's captions look, or how fast their shorts cut. The AI helper ([ADR 0020](0020-ai-helper.md)) can't learn either: a local model's weights don't change, and an online one forgets between calls.

The idea: let people feed videos to Backsight ("Learn from this video") so it keeps what can be measured from them, and let every later pick, crop and caption use it. The model itself doesn't get smarter. Backsight's bank gets fuller, and it hands the model a short brief.

Constraints: everything stays on the PC. Never destroy user data (hard rule 6). Nothing reads a game while it runs (hard rule 1): the bank only reads files. Heavy work runs in the background process that highlights and shorts already use ([ADR 0018](0018-find-highlights.md)), at low priority, never while recording. Defaults stay light: an install that never uses the bank pays nothing for it.

## Decision

**One local database file.** The bank is `%APPDATA%\Backsight\knowledge.db`, SQLite through `rusqlite` with its `bundled` feature (SQLite is compiled in, so nothing extra to install; MIT and public domain, credited in the README). It holds three things:

- **Videos** that were learned from: name, size, modified time and a hash of the first and last MiB (so a moved file is still known), the game and creator it belongs to, and which version of each analyser read it.
- **Facts**: a subject (everything, a game, a creator or a video type), a kind (`hud-area`, `voice-line`, `phrase-fix`, `caption-style`, `pacing`, `framing`, …), a key, a value (small JSON), a count and when it was first and last seen.
- **Evidence**: which videos (and which seconds of them) support each fact. A fact seen again gains count and evidence instead of being written twice, so facts grow stronger over time. Forgetting a video removes its evidence; a fact left with none is removed.

The video itself is never copied. Per-game HUD masks are small images beside the database.

**Learning is measuring first, asking the AI last.** "Learn from this video" (a Library button; later, optionally, every short made) runs analysers in the background process, each one optional, versioned and timed in the log:

1. Words with times (the best caption model on the PC), speaking pace, pauses.
2. Cuts and shot lengths, and how fast the first seconds move (the hook).
3. Parts of the picture that never change (the HUD), per game.
4. Faces and where they sit over time (`Windows.Media.FaceAnalysis`, built into Windows).
5. Captions burned into the picture (`Windows.Media.Ocr`, built into Windows): where they sit, words per caption, case, colour, size.
6. Loudness over time, sound spikes, music.
7. Phrases heard in more than one video of the same game (likely voice lines, not the player).
8. Last, if the AI helper is set up: the model reads the measured facts plus the transcript and writes a summary, tone, tags and why it works. A vision model is a later, optional extra.

An analyser that fails or isn't available (no OCR language installed, no AI helper) is skipped and named in the result; the others still count. When an analyser gets better its version goes up, and the Library shows the videos it could read again.

**What people correct counts the most.** A caption fixed in the sheet, a pick removed or a crop moved is stored as a fact with extra weight, so the same mistake is fixed by itself next time.

**Using it.** Before highlights, a short's crop or its captions, Backsight builds a brief for that video from the facts for its game, creator, type and everything. Rules are applied in code (leave the HUD out of motion, drop known voice lines from captions and picks, follow the creator's caption style, prefer the framing mode that worked). The model gets a short text brief, at most 400 words, strongest facts first. An online helper only ever gets that brief, and its consent text says so.

**A Knowledge bank page** shows what it knows (videos learned, top facts per game with their counts), and has Forget this video, Forget everything and Export (a JSON file). It has a size limit in `content/default-settings.json` (oldest evidence goes first). Every option has a glossary entry.

**Safety for the file.** SQLite's write-ahead log keeps it whole through a crash. A file that can't be opened, or comes from a newer version, is set aside as `knowledge.db.damaged` (or left alone) and never written over. Schema changes are numbered migrations, tested on a file from each earlier version.

**Learning for free comes first.** Most facts come from work Backsight already does: the words heard while finding highlights or captioning, the shorts made, and the highlights sheet (picks ticked or unticked, edges moved, titles and captions changed). Existing sheet and word files are read once when the bank starts, and never changed. The **Learn from this video** button is for videos no short was made from.

**Whose video it is.** Facts carry a weight: a correction 5, a pick kept and made into a short 3, measured in the user's own video 1, measured in someone else's video ("inspiration": anything outside the clips folder not made by Backsight, changeable per video) 0.5. Inspiration never overrides the user's own facts of the same kind and subject. A rule needs a minimum strength (start: weight 3 from at least 2 videos); a fact's strength halves every 90 days it isn't seen again; on a conflict the stronger wins, the newer on a tie.

**Saying why.** Each short and highlights sheet lists what the bank changed, in plain words ("Health-bar map from 6 videos of this game"), each with **This was wrong**, which stores the opposite as a correction and stops that fact at once.

**Measuring that it helps.** Backsight counts how much is still fixed in each sheet (unticks, edge and crop moves, title and caption edits) from the first day, and the bank page shows the trend. An empty bank gives exactly today's output (tested).

**Quick wins in the first step.** Words the user fixes in captions, and names heard often in one game's videos, go into the caption model's starting prompt for that game (whisper reads at most 224 tokens of it). Phrases heard in three or more videos of one game are dropped from captions and never picked. The still-overlay map is kept per game and used from the first second of the next short. The video kind per game moves into the bank.

**The AI's note fits the model.** At most 400 words, and at most 5 % of a local model's text room, strongest facts first.

**Backups.** Before any migration, and once a week, the file is copied to `knowledge.db.bak` (one kept). A size cap (default 200 MB) drops the oldest evidence first.

**Order.** The HUD mask and face finder are built first for smarter framing (plan phase 1d), and the bank reuses them as analysers 3 and 4.

## Alternatives considered

| Option | Why not |
| --- | --- |
| JSON files, like `facecams.json` | Fine for one box per game, but thousands of facts with counts and links to videos would be rewritten whole on every change, and forgetting one video would mean reading all of them |
| A vector database and embeddings ("AI memory") | Needs another model to download and run; what it "knows" can't be shown or counted on a page, or corrected |
| Fine-tuning the model on the user's videos | Needs a strong graphics card and hours, works only for local models, and has to be redone for each model |
| Keeping the bank online | The videos and what they show are private; the bank never leaves the PC |
| Letting the AI read the whole video | Local models can't watch video, and an online one would see everything; measuring in code is cheaper, repeatable and testable |

## Consequences

- Highlights, captions and framing get better with each video learned, and the user can see why.
- One new dependency (`rusqlite`, about 1 to 1.5 MB, unmeasured) and one new file in app data.
- Learning a long video costs minutes in the background (mostly the caption model); it is never started by itself, and Stop works at every step.
- OCR has to be checked first in the unpackaged app (unverified, platform-notes).
- Weak facts (seen once) must not steer anything: rules need a minimum count, tuned on real videos from the Library.
- Every analyser needs a test on a real clip, and the brief a test that it stays under its limit.
