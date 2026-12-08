<script lang="ts">
  // The sheet for one video: finding highlights (with Cancel), then the moments to keep, each with a
  // title and edges, made into shorts in one go. "Make a short" opens it with one row and no search.
  import { onMount, tick } from "svelte";
  import Select from "./Select.svelte";
  import Toggle from "./Toggle.svelte";
  import ProgressBar from "./ProgressBar.svelte";
  import StatusDot from "./StatusDot.svelte";
  import Tick from "./Tick.svelte";
  import CountUp from "./CountUp.svelte";
  import FacecamMark from "./FacecamMark.svelte";
  import { facecamFor, setVideoKind, videoStill } from "../facecam";
  import { catalog, glossary } from "../content";
  import { formatClock } from "../library";
  import { app } from "../settings.svelte";
  import {
    cancelHighlights, cancelShorts, captionsReady, fileTitle, findHighlights, firstWords, highlightsFor, knowledgeWrong, makeShorts,
    onHighlightsChanged, onShortsChanged, openShort, reasonText, saveSheet, sheetFor, shortsStatus, stageText, stopFirstWords,
    type Found, type Request, type Row, type Sheet, type ShortItem, type Status, type Used,
  } from "../highlights.svelte";
  import Term from "./Term.svelte";
  import { providerById } from "../ai";

  let {
    path,
    play,
    source,
    close,
    manual,
  }: {
    path: string;
    /** Opens the whole video at `startMs` (the Library's viewer or the default player), closing the sheet. */
    play: (startMs: number) => void;
    /** An address the window can play the video from; `null` (or an error) when it can't. */
    source: () => Promise<string | null>;
    close: () => void;
    manual?: { duration_ms: number };
  } = $props();

  // A short is at most 3 minutes (`short::LONGEST_MS`, which the shell checks) and at least 1 second.
  const LONGEST = 180_000;
  const SHORTEST = 1_000;
  // Without a choice yet, the best three are kept.
  const KEEP_FIRST = 3;

  let dialog = $state<HTMLDialogElement>();
  let status = $state.raw<Status | null>(null);
  let error = $state("");
  let sheet = $state<Sheet | null>(null);
  let items = $state.raw<ShortItem[]>([]);
  let duration = $state(0);

  // What a sheet was made from: a saved sheet of other moments (or of the other mode) isn't reused.
  const signature = (moments: { start_ms: number; end_ms: number }[]) =>
    manual ? "manual" : moments.map((m) => `${m.start_ms}-${m.end_ms}`).join(",");
  // Make a short and Find highlights keep their own sheet for the same video.
  const key = $derived(manual ? `${path}|manual` : path);
  async function savedSheet(from: string) {
    const s = await sheetFor(key);
    return s?.from === from ? s : null;
  }

  type Source = { start_ms: number; end_ms: number; reasons?: string[]; title?: string; why?: string; description?: string };
  async function sheetFrom(moments: Source[]): Promise<Sheet> {
    // The game as the framing code names it (the clips folder's game folder, or the name before the time stamp).
    const name = await facecamFor(path).then((f) => f.game || fileTitle(path), () => fileTitle(path));
    return {
      from: signature(moments),
      shape: app.settings.replay.tall_shape,
      rows: moments.map((m, i) => ({
        start_ms: m.start_ms,
        end_ms: m.end_ms,
        reasons: m.reasons ?? [],
        why: m.why,
        description: m.description,
        // The helper's title, else this stand-in until the first words said are read.
        title: m.title || (moments.length === 1 ? name : `${name} highlight ${i + 1}`),
        auto: !m.title,
        stand_in: !m.title,
        keep: i < KEEP_FIRST,
      })),
    };
  }

  // Titles from the first words said: read once per sheet, for the rows still on their stand-in.
  let readingTitles = $state(false);
  async function fillTitles() {
    const asked: [number, number][] = sheet?.rows.filter((r) => r.auto).map((r) => [r.start_ms, r.end_ms]) ?? [];
    if (!asked.length || readingTitles) return;
    readingTitles = true;
    // Stopped (a recording, the sheet closing) or not possible: the stand-ins stay, tried again next time.
    const titles = await firstWords(path, asked).catch(() => null);
    readingTitles = false;
    if (!titles || destroyed) return;
    // Into the sheet shown now (a refresh may have put a new copy of it up meanwhile), by where each pick is.
    for (const r of sheet?.rows ?? []) {
      const i = asked.findIndex(([s, e]) => s === r.start_ms && e === r.end_ms);
      if (i < 0 || !r.auto) continue; // a title typed meanwhile wins
      if (titles[i]) [r.title, r.stand_in] = [titles[i]!, false];
      r.auto = false;
    }
  }
  // The AI helper's picks when it gave some, else Backsight's own (ADR 0020).
  const picksOf = (f: Found): Source[] => (f.helper?.picks.length ? f.helper.picks : f.moments);

  async function refresh() {
    try {
      if (manual) return;
      status = await highlightsFor(path);
      if (status?.state === "found" && (!sheet || sheet.from !== signature(picksOf(status.found)))) {
        duration = status.found.duration_ms;
        const picks = picksOf(status.found);
        sheet = (await savedSheet(signature(picks))) ?? (await sheetFrom(picks));
        void fillTitles();
      }
    } catch (e) {
      error = String(e);
    }
  }

  // The optional AI helper (ADR 0020): nothing goes online before the user saw how much is sent.
  const helperId = $derived(app.settings.shorts.ai_provider);
  const helperName = $derived(providerById(helperId)?.name ?? "");
  const helped = $derived(status?.state === "found" && status.found.helper?.provider === helperId ? status.found.helper : null);
  const helperPicks = $derived(!!helped?.asked && helped.picks.length > 0);
  async function find(ask?: "words" | "any") {
    error = "";
    try {
      await findHighlights(path, ask);
    } catch (e) {
      error = String(e);
    }
    await refresh();
  }

  const refreshShorts = () => shortsStatus().then((s) => {
    items = s.filter((i) => i.request.source === path);
    items.forEach(watchZero);
  }, () => {});

  // A short with captions reads the words before its first percent: say so once 0 % lasts.
  const reqKey = (r: Request) => `${r.start_ms}-${r.end_ms}-${r.shape}-${r.title}`;
  let reading = $state.raw(new Set<string>());
  const zeroTimers = new Map<string, ReturnType<typeof setTimeout>>();
  function watchZero(i: ShortItem) {
    const k = reqKey(i.request);
    if (i.state !== "making" || i.percent !== 0 || !i.request.captions || zeroTimers.has(k)) return;
    zeroTimers.set(k, setTimeout(() => {
      const now = items.find((x) => reqKey(x.request) === k);
      if (now?.state === "making" && now.percent === 0) reading = new Set([...reading, k]);
    }, 1500));
  }

  // Captions in shorts: the Shorts page's switch, following Audio's Captions until it is set.
  let canCaption = $state(false);
  const captionsOn = $derived(app.settings.shorts.captions ?? app.settings.audio.captions);
  // What kind of video this is: the game's last choice, else the first kind ("other", framed as before).
  let kind = $state<string>(catalog.videoKinds[0].value);
  // Picked in this sheet: the game's saved choice, read a moment later, no longer replaces it.
  let kindPicked = false;
  function pickKind(k: string) {
    kind = k;
    kindPicked = true;
    run(setVideoKind(path, k));
  }

  onMount(() => {
    dialog?.showModal();
    void facecamFor(path).then((f) => {
      if (!kindPicked && f.kind) kind = f.kind;
    }, () => {});
    const stops = [onHighlightsChanged(refresh), onShortsChanged(refreshShorts)];
    void refreshShorts();
    void captionsReady().then((r) => (canCaption = r), () => {});
    if (manual) {
      duration = manual.duration_ms;
      void savedSheet("manual").then(async (s) => {
        const length = Math.min(app.settings.shorts.length_s * 1000, manual.duration_ms, LONGEST);
        sheet = s ?? (await sheetFrom([{ start_ms: 0, end_ms: length, reasons: [] }]));
        void fillTitles();
      });
    } else {
      // A file never searched starts at once: that's what the button promised.
      void refresh().then(() => {
        if (status === null && !error) void find();
      });
    }
    return () => {
      destroyed = true;
      if (readingTitles) void stopFirstWords(path);
      stops.forEach((s) => s());
      zeroTimers.forEach(clearTimeout);
      stills.forEach((u) => u && URL.revokeObjectURL(u));
    };
  });

  // Every edit is kept at once, so closing the window loses nothing.
  $effect(() => {
    if (sheet) void saveSheet(key, $state.snapshot(sheet));
  });

  /** Moves one edge of `row` by `ms`, keeping the short inside the video and 1 s to 3 min long. */
  function nudge(row: Row, edge: "start_ms" | "end_ms", ms: number) {
    if (edge === "start_ms") row.start_ms = Math.max(0, Math.min(row.start_ms + ms, row.end_ms - SHORTEST));
    else row.end_ms = Math.min(duration || Infinity, Math.max(row.end_ms + ms, row.start_ms + SHORTEST));
    if (row.end_ms - row.start_ms > LONGEST) {
      if (edge === "start_ms") row.end_ms = row.start_ms + LONGEST;
      else row.start_ms = row.end_ms - LONGEST;
    }
  }
  function edgeKeys(e: KeyboardEvent, row: Row, edge: "start_ms" | "end_ms") {
    const step = e.shiftKey ? 5000 : 1000;
    const by = { ArrowLeft: -step, ArrowDown: -step, ArrowRight: step, ArrowUp: step }[e.key];
    if (by) {
      e.preventDefault();
      nudge(row, edge, by);
    }
  }

  // A short of this row: the same part, shape and title (the fields the sheet sends; Backsight adds the
  // framing and captions), so another shape or title can be made too.
  const titleOf = (r: Row) => r.title.trim() || fileTitle(path);
  const itemOf = (row: Row) =>
    [...items].reverse().find((i) => i.request.start_ms === row.start_ms && i.request.end_ms === row.end_ms
      && i.request.shape === sheet?.shape && i.request.title === titleOf(row));
  // Kept and not made, waiting or being made already (a failed one can be tried again).
  const kept = $derived(sheet?.rows.filter((r) => r.keep && (itemOf(r)?.state ?? "failed") === "failed") ?? []);
  const busyMaking = $derived(items.some((i) => i.state === "waiting" || i.state === "making"));
  const allMade = $derived(!!sheet?.rows.some((r) => r.keep) && !!sheet?.rows.filter((r) => r.keep).every((r) => itemOf(r)?.state === "made"));

  async function make() {
    if (!sheet) return;
    error = "";
    try {
      const shape = sheet.shape;
      await makeShorts(kept.map((r) => ({
        source: path, start_ms: r.start_ms, end_ms: r.end_ms, shape, title: titleOf(r), description: r.description ?? null, captions: captionsOn, kind,
        title_on_screen: app.settings.shorts.title_on_screen && !!r.title.trim() && !r.stand_in,
      })));
    } catch (e) {
      error = String(e);
    }
  }
  const run = (task: Promise<unknown>) => task.catch((e) => (error = String(e)));
  // "This was wrong" said on these lines (by their facts) while the sheet is open.
  let wrongSaid = $state.raw(new Set<string>());
  const usedKey = (u: Used) => u.facts.join(",");
  function sayWrong(u: Used) {
    void run(knowledgeWrong(u.facts).then(() => (wrongSaid = new Set([...wrongSaid, usedKey(u)]))));
  }
  const secs = (r: Row) => Math.round((r.end_ms - r.start_ms) / 1000);

  // Playing one pick inside the sheet, stopping at its end; 5 stills when the window can't play the video.
  const STILLS = 5;
  let playing = $state<{ row: Row; i: number } | null>(null);
  let src = $state<string | null | undefined>(undefined);
  let stills = $state.raw<(string | null)[]>([]);
  let stillsOf = "";
  let destroyed = false;
  let playerEl = $state<HTMLElement>();
  async function playRow(row: Row, i: number) {
    if (playing?.row === row) return stopPlaying(); // pressed again: stop
    playing = { row, i };
    void tick().then(() => playerEl?.scrollIntoView({ block: "nearest" }));
    if (src === undefined) src = await source().catch(() => null);
    if (src === null) void loadStills(row);
  }
  /** Closes the player, focus back on its row's Play button. */
  function stopPlaying() {
    const i = playing?.i;
    playing = null;
    if (i !== undefined) void tick().then(() => dialog?.querySelector<HTMLButtonElement>(`[data-play="${i}"]`)?.focus());
  }
  const stillTimes = (r: Row) => Array.from({ length: STILLS }, (_, k) => r.start_ms + ((r.end_ms - r.start_ms) * (2 * k + 1)) / (2 * STILLS));
  async function loadStills(row: Row) {
    const key = `${row.start_ms}-${row.end_ms}`;
    if (stillsOf === key) return;
    stillsOf = key;
    stills.forEach((u) => u && URL.revokeObjectURL(u));
    stills = [];
    const got = await Promise.all(stillTimes(row).map((t) => videoStill(path, t).catch(() => null)));
    if (stillsOf === key && !destroyed) stills = got;
    else got.forEach((u) => u && URL.revokeObjectURL(u));
  }
  function cantPlay() {
    src = null;
    if (playing) void loadStills(playing.row);
  }
  // From the pick's start; paused at its end, and from its start again when played after that.
  function toStart(v: HTMLVideoElement) {
    const at = v.currentTime * 1000;
    if (!playing || (at >= playing.row.start_ms - 500 && at < playing.row.end_ms)) return;
    const target = playing.row.start_ms / 1000;
    v.currentTime = target;
    // A file that plays but can't seek (no index) stays at its start: show the stills instead.
    v.addEventListener("seeked", () => {
      if (!v.seekable.length || Math.abs(v.currentTime - target) > 2) cantPlay();
    }, { once: true });
    if (!v.seekable.length) cantPlay();
  }
  // Checked every frame while playing (timeupdate comes only about 4 times a second).
  function followEnd(v: HTMLVideoElement) {
    const check = () => {
      if (!playing || v.paused || !v.isConnected) return;
      if (v.currentTime * 1000 >= playing.row.end_ms) return v.pause();
      if ("requestVideoFrameCallback" in v) v.requestVideoFrameCallback(check);
      else requestAnimationFrame(check);
    };
    check();
  }
</script>

{#snippet usedLines(list: Used[])}
  <!-- What Backsight learned from earlier videos changed here (ADR 0022). -->
  <ul class="used">
    {#each list as u (u.text)}
      <li>
        <span class="faint">{u.text}</span>
        {#if wrongSaid.has(usedKey(u))}<span class="faint">· Noted. Backsight won't use it again.</span>
        {:else}<button type="button" class="link" onclick={() => sayWrong(u)}>This was wrong</button>{/if}
      </li>
    {/each}
  </ul>
{/snippet}

{#snippet edge(row: Row, which: "start_ms" | "end_ms", label: string, i: number)}
  <span class="edge">
    <button type="button" class="nudge" aria-label={`${label} of highlight ${i + 1} 1 second earlier`} title="Shift-click: 5 seconds"
      onclick={(e) => nudge(row, which, e.shiftKey ? -5000 : -1000)}>‹</button>
    <span role="spinbutton" tabindex="0" aria-label={`${label} of highlight ${i + 1}`} aria-valuenow={Math.round(row[which] / 1000)}
      aria-valuetext={formatClock(row[which])} onkeydown={(e) => edgeKeys(e, row, which)}>{formatClock(row[which])}</span>
    <button type="button" class="nudge" aria-label={`${label} of highlight ${i + 1} 1 second later`} title="Shift-click: 5 seconds"
      onclick={(e) => nudge(row, which, e.shiftKey ? 5000 : 1000)}>›</button>
  </span>
{/snippet}

<dialog bind:this={dialog} class="highlights" aria-label={manual ? `Make a short from ${fileTitle(path)}` : `Highlights in ${fileTitle(path)}`} onclose={close}>
  <header>
    <strong title={fileTitle(path)}>{manual ? "Make a short from" : "Highlights in"} {fileTitle(path)}</strong>
    <button type="button" class="btn" onclick={() => dialog?.close()}>Close</button>
  </header>

  {#if error}<p role="alert">{error}</p>{/if}
  {#if !manual && (!status || status.state === "waiting" || status.state === "finding")}
    {@const progress = status?.state === "finding" ? status.progress : null}
    {@const live = status?.state === "finding" ? status.live : null}
    {@const at = live ? live.stages.indexOf(live.stage) : -1}
    <div class="busy">
      {#if status?.state === "waiting"}
        <p role="status">Waiting its turn. Backsight waits while you record or while your PC is busy.</p>
      {:else}
        <!-- Only the stage is announced: the line changes every second. -->
        <p class="sr-only" role="status">{live ? stageText[live.stage] : "Finding highlights"}</p>
        {#if live}
          <ol class="stages">
            {#each live.stages as stage, i (stage)}
              <li class:now={i === at} class:done={i < at}>
                {#if i < at}<Tick />{:else}<StatusDot state={i === at ? (live.slow ? "warn" : "working") : "idle"} />{/if}
                <span>{stageText[stage]}</span>
              </li>
            {/each}
          </ol>
          <p class="live" class:slow={live.slow} aria-hidden="true">{live.line}</p>
        {/if}
        <div class="meter">
          <ProgressBar value={progress ?? null} label="Finding highlights" width="240px" />
          {#if progress != null}<span class="faint pct"><CountUp value={progress} format={(n) => `${Math.round(n)} %`} /></span>{/if}
        </div>
        <p class="faint">You can close this; Backsight keeps going and tells you when they're ready.</p>
      {/if}
      {#if status}<button type="button" class="btn" onclick={() => cancelHighlights(path).then(() => dialog?.close())}>Cancel</button>{/if}
    </div>
  {:else if status?.state === "failed"}
    <p role="alert">{status.message}</p>
    <button type="button" class="btn" onclick={() => find()}>Try again</button>
  {:else if !manual && status?.state === "found" && status.found.moments.length === 0 && !helperName}
    <p role="status">No big moments found. Press your marker key at great moments next time, and Backsight puts them first.</p>
  {:else if sheet}
    <div class="bar">
      <div class="shape"><Select name="short-shape" label="Shape" value={sheet.shape} choices={catalog.tallShapes} onchange={(x) => sheet && (sheet.shape = x)} /></div>
      <div class="shape kind">
        <span class="kind-label"><Term id="video-kind" /></span>
        <Select name="video-kind" label={glossary["video-kind"].term} value={kind} choices={catalog.videoKinds} onchange={pickKind} />
      </div>
      {#if canCaption}
        <span class="captions" title={glossary["shorts-captions"].short}>
          <Toggle label="Captions" checked={captionsOn} onchange={(v) => (app.settings.shorts.captions = v)} />
          <span aria-hidden="true">Captions</span>
        </span>
      {/if}
      <span class="captions" title={glossary["shorts-title-on-screen"].short}>
        <Toggle label="Title on screen" checked={app.settings.shorts.title_on_screen} onchange={(v) => (app.settings.shorts.title_on_screen = v)} />
        <span aria-hidden="true">Title on screen</span>
      </span>
      {#if busyMaking}<button type="button" class="btn" onclick={() => run(cancelShorts(path))}>Stop making</button>{/if}
      <button type="button" class="btn primary" disabled={!kept.length} onclick={make}>
        {allMade ? "All made" : kept.length === 1 ? "Make 1 short" : `Make ${kept.length} shorts`}
      </button>
    </div>
    {#if !manual && helperName}
      <div class="helper" role="status">
        {#if helped?.note}<p>{helped.note}</p>{/if}
        {#if helped?.used?.length}{@render usedLines(helped.used)}{/if}
        {#if helperPicks}
          <p class="faint">Picks, titles and descriptions by {helperName}. Check them before you post.</p>
        {:else if helped && !helped.asked && helped.words > 0}
          <p>{helperName} gets about {helped.words.toLocaleString()} words said in this video, never the video itself.</p>
          <button type="button" class="btn" onclick={() => find("any")}>Ask {helperName}</button>
        {:else if helped && !helped.asked && !helped.note}
          <p class="faint">Nothing is said in this video, so the AI helper has nothing to read.</p>
        {:else}
          <button type="button" class="btn" onclick={() => find("words")}>{helped?.asked ? `Ask ${helperName} again` : `Get picks from ${helperName}`}</button>
        {/if}
      </div>
    {/if}
    {#if !manual && status?.state === "found" && status.found.used?.length}{@render usedLines(status.found.used)}{/if}
    <!-- Phase 4: the webcam box for this video's game (ADR 0021). -->
    <FacecamMark {path} shape={sheet.shape} />
    <p class="faint">{manual ? "Set where it starts and ends." : "Best first. Tick the ones to keep."} Arrow keys move an edge by 1 second, Shift+arrow by 5.{canCaption && captionsOn ? " With captions on, shorts get them in the picture, and an edge that cuts a sentence moves to its start or end." : ""}{readingTitles ? " Reading the first words said for the titles…" : ""}</p>
    {#if playing}
      {@const p = playing}
      <section class="player" bind:this={playerEl} aria-label={`Playing highlight ${p.i + 1}, ${formatClock(p.row.start_ms)} to ${formatClock(p.row.end_ms)}`}>
        {#if src}
          {#key p.row}
            <!-- svelte-ignore a11y_media_has_caption -->
            <video {src} controls autoplay playsinline onerror={cantPlay}
              onloadedmetadata={(e) => (e.currentTarget.videoWidth ? toStart(e.currentTarget) : cantPlay())}
              onplay={(e) => { toStart(e.currentTarget); followEnd(e.currentTarget); }}></video>
          {/key}
        {:else if src === null}
          <p class="faint">This video can't play here. Pictures from the part:</p>
          <ol class="strip">
            {#each stillTimes(p.row) as t, k (k)}
              <li>
                {#if stills[k]}<img src={stills[k]} alt={`Picture at ${formatClock(t)}`} />{:else}<span class="blank" role="img" aria-label={`Picture at ${formatClock(t)}`}></span>{/if}
                <span class="faint" aria-hidden="true">{formatClock(t)}</span>
              </li>
            {/each}
          </ol>
        {/if}
        <div class="player-bar">
          <button type="button" class="btn" onclick={() => { play(p.row.start_ms); dialog?.close(); }}>Open the whole video</button>
          <button type="button" class="btn" onclick={stopPlaying}>Close player</button>
        </div>
      </section>
    {/if}
    <ol>
      {#each sheet.rows as row, i (i)}
        {@const item = itemOf(row)}
        <li>
          <input type="checkbox" bind:checked={row.keep} aria-label={`Keep highlight ${i + 1}`} />
          <div class="main">
            <input class="title" type="text" bind:value={row.title} maxlength="100" aria-label={`Title of highlight ${i + 1}`}
              oninput={() => ([row.auto, row.stand_in, row.edited] = [false, false, true])} />
            <div class="line">
              {@render edge(row, "start_ms", "Start", i)}
              <span class="faint">to</span>
              {@render edge(row, "end_ms", "End", i)}
              <span class="faint">{secs(row)} s</span>
              {#if row.why}<span class="why">{row.why}</span>
              {:else if row.reasons.length}<span class="why">{row.reasons.map(reasonText).join(" · ")}</span>{/if}
            </div>
            {#if row.description}
              <p class="description">{row.description}
                <button type="button" class="link" aria-label={`Copy title and description of highlight ${i + 1}`}
                  onclick={() => run(navigator.clipboard.writeText(`${titleOf(row)}\n\n${row.description}`))}>Copy</button></p>
            {/if}
            {#if item}
              <div class="state" role="status">
                {#if item.state === "waiting"}<span class="line"><StatusDot state="idle" />Waiting its turn</span>
                {:else if item.state === "making"}
                  <span class="line"><StatusDot state="working" />{item.percent === 0 && reading.has(reqKey(item.request)) ? "Reading the words…" : `Making… ${item.percent} %`}</span>
                  <ProgressBar value={item.percent === 0 ? null : item.percent} label={`Making short ${i + 1}`} width="min(260px, 100%)" />
                {:else if item.state === "made"}<span class="line made"><Tick />Made · <button type="button" class="link" onclick={() => run(openShort(item.path))}>Open</button></span>
                  {#if item.note}<span class="note">{item.note}</span>{/if}
                  {#if item.used?.length}{@render usedLines(item.used)}{/if}
                {:else}<span class="bad">{item.message}</span>{/if}
              </div>
            {/if}
          </div>
          <button type="button" class="btn" aria-label={`${playing?.row === row ? "Stop" : "Play"} highlight ${i + 1}, ${formatClock(row.start_ms)} to ${formatClock(row.end_ms)}`}
            data-play={i} onclick={() => playRow(row, i)}>{playing?.row === row ? "Stop" : "Play"}</button>
        </li>
      {/each}
    </ol>
  {/if}
</dialog>

<style>
  .highlights {
    width: min(680px, calc(100vw - 32px));
    max-height: calc(100vh - 40px);
    padding: 14px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius);
    background: var(--bg-elev);
    color: var(--text);
  }
  .highlights::backdrop {
    background: rgb(0 0 0 / 0.68);
  }
  header,
  .bar {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: 12px;
  }
  header strong {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .bar {
    flex-wrap: wrap;
  }
  .shape {
    flex: 1;
    max-width: 220px;
  }
  .bar .primary {
    margin-left: auto;
  }
  .busy {
    display: grid;
    gap: 12px;
    justify-items: start;
  }
  .stages {
    gap: 4px;
  }
  .stages li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0;
    border: 0;
    font-size: 13px;
    color: var(--text-faint);
  }
  .stages li.done {
    color: var(--text-dim);
  }
  .stages li.now {
    color: var(--text);
    font-weight: 600;
  }
  /* The dot and the tick share one width, so the words line up. */
  .stages li > :global(:first-child) {
    margin-inline: 3px;
  }
  .live {
    min-height: 1.4em;
    font-variant-numeric: tabular-nums;
  }
  .live.slow {
    color: var(--warn);
  }
  .meter {
    display: flex;
    align-items: center;
    gap: 10px;
    max-width: 100%;
  }
  .pct {
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
  .faint {
    color: var(--text-faint);
    font-size: 13px;
  }
  p.faint {
    margin-bottom: 8px;
  }
  ol {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 6px;
  }
  li {
    display: grid;
    grid-template-columns: auto 1fr auto;
    align-items: start;
    gap: 12px;
    padding: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
  }
  li > input {
    margin-top: 8px;
  }
  .main {
    display: grid;
    gap: 6px;
    min-width: 0;
  }
  .title {
    width: 100%;
    padding: 5px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--bg);
    color: var(--text);
    font-weight: 600;
  }
  .line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .edge {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-variant-numeric: tabular-nums;
  }
  .edge [role="spinbutton"] {
    padding: 1px 4px;
    border-radius: 4px;
  }
  .edge [role="spinbutton"]:focus-visible {
    outline: 2px solid var(--accent);
  }
  .nudge {
    width: 22px;
    height: 22px;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
  }
  .nudge:hover {
    background: var(--bg-hover);
  }
  .why {
    color: var(--text-dim);
    font-size: 13px;
  }
  .helper {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 12px;
    margin-bottom: 10px;
    font-size: 13px;
  }
  .description {
    font-size: 13px;
    color: var(--text-dim);
  }
  .state {
    display: grid;
    gap: 6px;
    font-size: 13px;
    color: var(--text-dim);
  }
  .state .line {
    display: inline-flex;
    align-items: center;
    gap: 7px;
  }
  /* A finished short pops in. */
  .state .made {
    color: var(--text);
    animation: pop-in var(--dur-slow) var(--ease-spring) backwards;
    transform-origin: left center;
  }
  .kind {
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 340px;
  }
  .kind-label {
    font-size: 13px;
    white-space: nowrap;
  }
  .used {
    list-style: none;
    margin: 4px 0 0;
    padding: 0;
    display: grid;
    gap: 2px;
    font-size: 13px;
  }
  .used li {
    display: block;
    padding: 0;
    border: none;
  }
  .used .link {
    margin-left: 6px;
  }
  .captions {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 13px;
  }
  .player {
    display: grid;
    gap: 8px;
    margin-bottom: 10px;
  }
  .player video {
    width: 100%;
    max-height: 40vh;
    border-radius: var(--radius-sm);
    background: #000;
  }
  .player-bar {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .strip {
    grid-template-columns: repeat(5, 1fr);
  }
  .strip li {
    display: grid;
    grid-template-columns: 1fr;
    justify-items: center;
    gap: 2px;
    padding: 0;
    border: 0;
  }
  .strip img,
  .strip .blank {
    width: 100%;
    aspect-ratio: 16 / 9;
    object-fit: cover;
    border-radius: 4px;
    background: var(--bg);
  }
  .note {
    display: block;
    color: var(--text-faint);
  }
  .bad {
    color: var(--danger, #ff6b6b);
  }
  .link {
    border: 0;
    padding: 0;
    background: none;
    color: var(--accent-2);
    cursor: pointer;
  }
</style>
