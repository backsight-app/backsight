# 0020. An optional AI helper for highlights: text only, the user's own service

- **Status:** Accepted
- **Date:** 2026-11-21

## Context

[ADR 0018](0018-find-highlights.md) finds highlights from sound and markers, on the PC, with no AI. That misses quiet moments where something good is said, and its titles are only the first words or "<Game> highlight 1". A language model reading what was said can find those moments and write a title and a description to paste. Many people already pay for an AI service, or run one on their own PC.

Constraints: highlights must keep working without AI, and nothing may be sent or paid for behind the user's back. Video and sound never leave the PC. No new server of Backsight's own, no bundled model (gigabytes, and it would fight the game for the graphics card). Keys are secrets. Hard rule 5: the list of services and what each does with the words lives in `content/`.

## Decision

**Off by default; text only.** The Shorts page's **AI helper** setting (`shorts.ai_provider`, `"off"`) picks a service from `content/ai-providers.json`. Before one is connected, a consent screen says what is sent, where, that online services may charge, and the service's own data terms (its `data` note). What goes is only: all the words said in the video with their times (from the captions models, read on the PC), the game's name, the marker times, Backsight's own picks with their reasons, and what is wanted. Never video, sound, file paths or the Windows user name (tested). For a recording made with separate audio tracks only the microphone's words go, because the mix can carry friends' voices from voice chat. **See what's sent** shows the exact request for an example.

**Three kinds of connection,** each from the service's own docs, in the new crate `backsight-ai` (the only network code of the feature; blocking `reqwest` with rustls and the Windows proxy, as the captions download):

- **OpenAI-style** `/chat/completions` (OpenAI, Gemini through Google's compatible address, OpenRouter, Groq, Mistral, DeepSeek, LM Studio), with a strict JSON schema or plain JSON mode as the providers file says. Never `temperature` (reasoning models refuse it) and no token limit (`max_tokens` is refused by o-series models).
- **Ollama's own** `/api/chat`, the only one that lets Backsight set how much text the model reads (`options.num_ctx`; Ollama's default depends on the graphics card and is often 4,096 tokens), with the schema as `format` and `think: false`.
- **The Messages API** `/messages` with `max_tokens` (required), the schema in `output_config.format` and no `temperature`; the `anthropic-version` header comes from the providers file.

**When it is asked.** In the highlights search process (ADR 0018), after Backsight's own picks. A helper on this PC or the home network is asked at once. An online one is never asked by the search alone: the search reads the words, the sheet shows "OpenAI gets about 6,000 words said in this video", and only **Ask** sends them. Finding highlights by itself after a recording never reads the words for an online helper, and never asks one.

**What comes back is only data.** `<think>` text is removed; the JSON is checked strictly (times inside the video, 5 s to 3 min, a pick of just the moment (1 s to the shortest short) widened to the asked length from the nearest sentence that keeps it inside, score 0-100, titles cleaned of control characters, hashtags and markdown, overlaps removed); a nonsense or cut-off answer is asked once more; each pick also carries a `hook`, the one sentence said inside it that would make someone stop scrolling, and when its words are found in what was said inside the pick (case and punctuation aside, at least 3 words) the pick starts at the start of that sentence: only forward, never leaving the pick shorter than the shortest short (`limits.shortLength`), and a missing or odd `hook` is ignored; at most 1 MB is read (8 MB for a model list). "Too many requests" waits as told, once. Timeouts: 2 minutes online, 30 minutes on this PC (**Test**: 30 s online, 3 minutes on this PC, where a model loads on its first question). Whatever fails, the sheet shows Backsight's own picks with a plain note.

**The words of the whole video, not just around Backsight's own picks.** Only that lets the helper find the quiet moments the sound check misses, which is most of what it adds. The sheet shows how many words that is before anything goes online.

**Long videos in pieces.** The words are read once in 5-minute steps and kept beside the highlights results; the question is asked in pieces starting every 20 minutes, each with only its own words, markers and picks. Each piece reads on a minute (or a short's length, when longer) into the next, so a moment at a boundary is whole in one of them; the same moment picked from two pieces is one pick. When a piece fails, the picks of the pieces that worked are kept with a note; a failure every piece would share (key, network, limit, time) stops the asking. The words in an overlap are sent twice, and the size shown before asking counts them so.

**The key** is kept in Windows Credential Manager as a generic credential with `CRED_PERSIST_LOCAL_MACHINE` (on this PC only, not roaming), one per service, never in `settings.toml` and never logged (logs hold the service, model, sizes, status and time). `http://` is allowed only for this PC and home-network addresses, anything else must be `https://`, and an address may not hold a key, `?` or `#`. **Forget key** removes it; a real uninstall runs `backsight.exe --forget-keys` (an update installs over the old copy without running the uninstaller, so keys stay; the hook also skips an uninstaller started with `/UPDATE`).

**Model names go stale,** so the list comes from the service (`/models`, Ollama's `/api/tags`); `content/` only ranks preferred ones and lists words that mark a model that can't chat (embeddings, speech, pictures, safety checks), which are left out. A saved model that is gone is reported with the ones there; a 404 on the model list itself means the address isn't this kind of service.

**One status line, checked by itself** (added 2026-11-23). The section shows where the service stands with a coloured dot: Not installed, Not running, Starting, Needs a key, Checking, Ready, No model yet, Downloading (with progress) or Problem, each with what to do. The status is the model list: Ready when it answers with a model that can chat. A helper on this PC is checked every few seconds while the section is on screen, so one started later turns Ready without a restart; an online one is checked when chosen and right after a key is saved. Errors are told apart from the status and the body's error code ([platform notes](../reference/platform-notes.md), AI helper): the program on this PC isn't running, the online service can't be reached, the key is refused, no credit or billing, too many questions (waited for once; a used-up quota isn't), the service is having trouble, the model is gone, no model yet, the address isn't this service, or the service's own words for anything else (cut to 200 characters, never the key). An error sent with "200 OK" is an error, not a broken answer to ask again.

**Starting and downloading, never installing.** For a helper on this PC, `content/ai-providers.json` lists the files that show it is installed (the app itself, or LM Studio's headless `llmster`; never `lms.exe`, which an uninstall leaves behind) and how it starts (`ollama app.exe`; LM Studio's `lms server start`, else the app). Installed but stopped shows **Start**, which runs it without a console window; not installed shows a link to its download page. Backsight never runs another company's installer, for any service. With no model yet it offers **Download** of a suggested one (`download` in the providers file, with its size), through the helper's own download (Ollama's `/api/pull`, LM Studio's `/api/v1/models/download`), so the model comes from their servers; **Stop** ends Ollama's (it resumes later) and stops following LM Studio's, which documents no cancel.

## Consequences

- Without a helper nothing changes. With one, the user's own service decides cost and data use; Backsight shows its terms and the size of what is sent before anything goes online.
- Reading the words needs the captions models and an AVX2 CPU (ADR 0016); without them the sheet says so and keeps Backsight's own picks.
- Reading the words of hours of video takes long on a weak CPU; it runs at low priority and pauses like every search. The words are kept, so asking again is quick.
- Each service's request format can change. The providers file holds what changes often (addresses, versions, preferred models); the rest is in three small files with fake-server tests per kind (good, broken JSON, thinking text, wrong key, too many requests, slow, huge).
- Service terms change. The `data` notes were taken from each service's terms in November 2026 and need checking now and then.

## Alternatives considered

| Option | Why not |
| --- | --- |
| A bundled model | Gigabytes, and it would fight the game for the graphics card |
| Sending video or sound to a multimodal model | Far more data, far more cost, and the user's sound would leave the PC |
| One OpenAI-compatible connection for every service | Ollama's compatible address can't set `num_ctx`, and the Messages API's compatible one is described as not production-ready by its docs |
| Asking online services automatically after each recording | Would send words and spend money without the user deciding each time |
| The key in `settings.toml` | Settings files are shared in problem reports and backups; Credential Manager protects it with the user's Windows sign-in |
