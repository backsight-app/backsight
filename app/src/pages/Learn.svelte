<script lang="ts">
  // The videos Backsight learns from (ADR 0024): added here, each with its game and whose it is.
  import { isTauri } from "@tauri-apps/api/core";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { ask, open } from "@tauri-apps/plugin-dialog";
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";
  import Icon from "../lib/components/Icon.svelte";
  import Select from "../lib/components/Select.svelte";
  import Term from "../lib/components/Term.svelte";
  import { glossary } from "../lib/content";
  import {
    downloaderGet,
    downloaderRemove,
    downloaderStatus,
    learnAddFiles,
    learnAddLink,
    learnChoose,
    learnDeleteVideo,
    learnForget,
    learnLearned,
    learnList,
    learnRetry,
    learnStartOver,
    learnStop,
    type Downloader,
    type Learn,
    type Learned,
    type Listed,
  } from "../lib/learn";
  import { knowledgeWrong } from "../lib/highlights.svelte";
  import { formatBytes } from "../lib/library";

  const VIDEO = ["mp4", "mkv", "mov", "webm", "ts", "flv", "m4v", "avi"];
  const intro = glossary["learn-page"];
  const states: Record<string, string> = {
    ready: "Waiting to learn",
    waiting: "Waiting to download",
    downloading: "Downloading",
    learning: "Learning",
    learned: "Learned",
    stopped: "Stopped part way",
    kept: "Learned, video deleted",
  };
  // What each kind of thing learned is called; kinds not here aren't shown yet.
  const kinds: [string, string][] = [
    ["caption-word", "Names heard"],
    ["voice-line", "The game's own lines"],
    ["video-kind", "Kind of video"],
    ["hud-area", "Where the game's health bars are"],
    ["style", "Style"],
  ];
  // A style measure in plain words (`learn::style` in the bank).
  function styleText(f: Learned): string {
    let v = 0;
    try {
      v = Number(JSON.parse(f.value).v) || 0;
    } catch {
      return f.key;
    }
    const s = (ms: number) => `${(ms / 1000).toFixed(1)} s`;
    switch (f.key.split(":")[0]) {
      case "lead": return `The action starts after ${s(v)}`;
      case "shot": return `A new shot every ${s(v)}`;
      case "wpm": return `About ${Math.round(v)} words a minute`;
      case "length": return `${Math.round(v / 1000)} s long`;
      default: return f.key;
    }
  }
  const whose = [
    { value: true, label: "Mine", glossary: "learn-whose-mine" },
    { value: false, label: "Someone else's", glossary: "learn-whose-other" },
  ];

  let learn = $state<Learn>({ videos: [], games: [], live: null, line: "", can_listen: true });
  let tools = $state<Downloader>({ installed: false, yt_dlp: "", deno: "", bytes: 0, getting: null });
  let link = $state("");
  let problem = $state("");
  let dragging = $state(false);
  let busy = $state(false);
  // What Backsight learned from each opened video, loaded when it is opened.
  let learned = $state<Record<number, Learned[]>>({});

  async function showLearned(id: number, open: boolean) {
    if (!open) return;
    try {
      learned[id] = await learnLearned(id);
    } catch (e) {
      problem = String(e);
    }
  }

  const wrong = (f: Learned) =>
    void act(async () => {
      await knowledgeWrong([f.id]);
      f.wrong = true;
    });

  async function deleteVideo(v: Listed) {
    const yes = isTauri()
      ? await ask(`Delete ${v.title || v.name}? ${glossary["learn-delete-keep"].eli5}`, {
          title: "Delete the video", kind: "warning", okLabel: "Delete", cancelLabel: "Keep",
        })
      : true;
    if (yes) void act(() => learnDeleteVideo(v.id));
  }

  async function refresh() {
    try {
      [learn, tools] = await Promise.all([learnList(), downloaderStatus()]);
    } catch (e) {
      problem = String(e);
    }
  }

  function addLink() {
    const url = link.trim();
    if (!url) return;
    void act(async () => {
      await learnAddLink(url);
      link = "";
    });
  }

  async function removeTools() {
    const yes = isTauri()
      ? await ask("Remove the downloader? Videos already downloaded stay. You can get it again any time.", {
          title: "Remove the downloader", kind: "warning", okLabel: "Remove", cancelLabel: "Keep",
        })
      : true;
    if (yes) void act(downloaderRemove);
  }

  // The row's state, and the running download's or learning's progress, as one line.
  function progress(v: Listed): string {
    const live = learn.live && learn.live[0] === v.id ? learn.live[1] : null;
    if (v.state === "failed") return v.path ? "Didn't learn" : "Didn't download";
    if (v.state === "ready" && !v.game) return "Pick the game";
    if (v.state === "ready" && !learn.can_listen) return "Needs captions";
    if (v.state === "learning") return live?.percent != null ? `Learning ${live.percent} %` : "Learning";
    if (v.state !== "downloading") return states[v.state] ?? v.state;
    if (!live || live.phase !== "Downloading") return live?.phase === "Joining" ? "Putting the picture and sound together" : "Getting ready";
    const parts = [live.percent === null ? "Downloading" : `Downloading ${live.percent} %`];
    if (live.bytes_per_s) parts.push(`${formatBytes(live.bytes_per_s)}/s`);
    if (live.seconds_left !== null) parts.push(live.seconds_left < 60 ? "under a minute left" : `about ${Math.round(live.seconds_left / 60)} min left`);
    return parts.join(" · ");
  }

  // One change at a time, in the order made: a quick game edit then a "Whose video?" pick both land.
  let queue = Promise.resolve();
  const act = (task: () => Promise<void>, note = "") =>
    (queue = queue.then(async () => {
      busy = true;
      problem = "";
      try {
        await task();
      } catch (e) {
        problem = String(e);
      }
      await refresh();
      problem ||= note;
      busy = false;
    }));

  const add = (paths: string[]) => {
    const videos = paths.filter((p) => VIDEO.includes(p.split(".").pop()?.toLowerCase() ?? ""));
    const note = videos.length < paths.length ? "Only video files can be learned from." : "";
    if (videos.length) void act(() => learnAddFiles(videos), note);
    else problem = note;
  };

  async function pickFiles() {
    if (!isTauri()) return add([String.raw`C:\Users\Player\Downloads\Swiftplay Breeze Full Gameplay.mp4`]);
    const files = await open({ title: "Add videos to learn from", multiple: true, filters: [{ name: "Videos", extensions: VIDEO }] });
    if (Array.isArray(files)) add(files);
  }

  const choose = (v: Listed, typed: string, own: boolean) => {
    const game = typed.trim();
    if (game === v.game && own === v.own) return;
    // Kept on the row at once, so the next change sends it too; without a game, sent with the game.
    v.game = game;
    v.own = own;
    if (game) void act(() => learnChoose(v.id, game, own));
  };

  async function forget(v: Listed) {
    const yes = isTauri()
      ? await ask(`Forget ${v.title || v.name}? What Backsight learned only from it goes.${v.state === "kept" ? "" : " The video file stays where it is."}`, {
          title: "Forget this video", kind: "warning", okLabel: "Forget", cancelLabel: "Keep",
        })
      : true;
    if (yes) void act(() => learnForget(v.id));
  }

  async function startOver(v: Listed) {
    const yes = isTauri()
      ? await ask(`Start over with ${v.title || v.name}? ${glossary["learn-start-over"].eli5}`, {
          title: "Start over", kind: "warning", okLabel: "Start over", cancelLabel: "Keep",
        })
      : true;
    if (yes) void act(() => learnStartOver(v.id));
  }

  const waitingForCaptions = $derived(!learn.can_listen && learn.videos.some((v) => v.state === "ready" && v.game));

  onMount(() => {
    void refresh();
    if (!isTauri()) return;
    // A download or getting the downloader moved on: at most a few times a second.
    let pending = false;
    const changed = listen("learn-changed", () => {
      if (pending) return;
      pending = true;
      setTimeout(() => {
        pending = false;
        void refresh();
      }, 300);
    });
    const off = getCurrentWebview().onDragDropEvent((e) => {
      const t = e.payload.type;
      dragging = t === "enter" || t === "over";
      if (t === "drop") add(e.payload.paths);
    });
    return () => {
      void off.then((f) => f());
      void changed.then((f) => f());
    };
  });

  const when = (ms: number) => new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
</script>

<div class="stack" class:dragging>
  <section class="box" aria-labelledby="learn-intro">
    <h2 id="learn-intro">{intro.short}</h2>
    <p class="dim">{intro.eli5}</p>
    <div class="actions">
      <button type="button" class="btn primary" onclick={pickFiles} disabled={busy}>
        <Icon name="folder" size={15} /> Add video files
      </button>
      <span class="dim">or drop videos on this page.</span>
    </div>
    {#if tools.installed}
      <form class="link-box" onsubmit={(e) => { e.preventDefault(); addLink(); }}>
        <Term id="learn-link">Or paste a video's link</Term>
        <div class="actions">
          <label class="text-input grow">
            <input type="url" placeholder="https://www.youtube.com/watch?v=…" aria-label="Video link" bind:value={link} />
          </label>
          <button type="submit" class="btn" disabled={busy || !link.trim()}>Download</button>
        </div>
        <p class="dim small">{glossary["learn-link"].short}</p>
      </form>
    {:else}
      <div class="actions">
        <button type="button" class="btn" onclick={() => act(downloaderGet)} disabled={busy || !!tools.getting}>
          <Icon name="download" size={15} /> Get the downloader
        </button>
        <Term id="learn-downloader">To add videos by their link</Term>
      </div>
      {#if tools.getting}
        <p class="dim">
          Getting the downloader{tools.getting[1] ? `: ${Math.floor((tools.getting[0] * 100) / tools.getting[1])} %` : "…"}
        </p>
      {/if}
    {/if}
    {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
    {#if waitingForCaptions}
      <p class="note">Learning listens to what is said in each video: press <strong>Download captions</strong> on the Audio &amp; captions page first.</p>
    {/if}
  </section>

  {#if learn.videos.length === 0}
    <section class="empty">
      <span class="empty-icon"><Icon name="memory" size={20} /></span>
      <div>
        <h2>No videos yet</h2>
        <p class="dim">Add a recording of yours, or a video of someone else playing the same game.</p>
      </div>
    </section>
  {:else}
    <datalist id="learn-games">
      {#each learn.games as g (g)}<option value={g}></option>{/each}
    </datalist>
    <ul class="videos" aria-label="Videos to learn from">
      {#each learn.videos as v (v.id)}
        <li class="video">
          <div class="head">
            <div class="grow">
              <h3 title={v.path || v.source_url}>{v.title || v.name}</h3>
              <p class="dim">{v.bytes ? `${formatBytes(v.bytes)} · ` : ""}added {when(v.added_ms)}</p>
            </div>
            <span class="state" class:failed={v.state === "failed"}>{progress(v)}</span>
          </div>
          {#if v.state === "failed" && v.error}<p class="problem">{v.error}</p>{/if}
          {#if v.state === "learning" && learn.live?.[0] === v.id && learn.line}<p class="dim small">{learn.line}</p>{/if}
          {#if v.state === "kept"}
            <p class="dim">{v.game} · {v.own ? "Mine" : "Someone else's"}</p>
          {/if}
          <div class="choices">
            {#if v.state !== "kept"}
            <div class="field">
              <Term id="learn-game">Which game is this?</Term>
              <label class="text-input" class:missing={!v.game}>
                <input
                  type="text"
                  list="learn-games"
                  maxlength="100"
                  placeholder="Type or pick the game"
                  aria-label="Which game is this?"
                  value={v.game}
                  onchange={(e) => choose(v, e.currentTarget.value, v.own)}
                />
              </label>
            </div>
            <div class="field">
              <Term id="learn-whose">Whose video?</Term>
              <Select name={`whose-${v.id}`} label="Whose video?" value={v.own} choices={whose} onchange={(own) => choose(v, v.game, own)} />
            </div>
            {/if}
            {#if v.state === "waiting" || v.state === "downloading" || v.state === "learning"}
              <button type="button" class="btn" onclick={() => act(() => learnStop(v.id))} disabled={busy}>Stop</button>
            {:else}
              {#if v.state === "failed"}
                <button type="button" class="btn" onclick={() => act(() => learnRetry(v.id))} disabled={busy}>Try again</button>
              {:else if v.state === "stopped"}
                <button type="button" class="btn" title={glossary["learn-resume"].short} onclick={() => act(() => learnRetry(v.id))} disabled={busy}>
                  Resume
                </button>
              {/if}
              {#if v.state === "stopped" || v.state === "learned"}
                <button type="button" class="btn" title={glossary["learn-start-over"].short} onclick={() => startOver(v)} disabled={busy}>
                  Start over
                </button>
              {/if}
              {#if v.state === "learned" && v.source_url}
                <button type="button" class="btn" title={glossary["learn-delete-keep"].short} onclick={() => deleteVideo(v)} disabled={busy}>
                  Delete the video, keep what was learned
                </button>
              {/if}
              <button type="button" class="btn" title={glossary["learn-forget"].short} onclick={() => forget(v)} disabled={busy}>
                Forget this video
              </button>
            {/if}
          </div>
          {#if v.stages_done > 0}
            <details class="learned" ontoggle={(e) => showLearned(v.id, e.currentTarget.open)}>
              <summary><Term id="learn-learned">What Backsight learned</Term></summary>
              {#if learned[v.id]?.length === 0}
                <p class="dim">Nothing from this video is kept: nothing was heard or measured in it, or it made way for newer lessons.</p>
              {:else if learned[v.id]}
                <p class="dim small">A game line is used once it was heard in 3 videos of the game. Style is measured in short videos (up to 3 minutes); once 3 of a game have it, your shorts open on the action as theirs do.</p>
                {#each kinds as [kind, heading] (kind)}
                  {@const items = learned[v.id].filter((f) => f.kind === kind)}
                  {#if items.length}
                    <h4>{heading} <span class="dim">({items.length})</span></h4>
                    <ul class="facts">
                      {#each items as f (f.id)}
                        <li>
                          <span class="grow" class:struck={f.wrong}>{kind === "style" ? styleText(f) : f.key}</span>
                          {#if f.videos > 1}<span class="dim small">in {f.videos} videos</span>{/if}
                          {#if f.wrong}
                            <span class="dim small">won't be used</span>
                          {:else}
                            <button type="button" class="link small" onclick={() => wrong(f)} disabled={busy}>This was wrong</button>
                          {/if}
                        </li>
                      {/each}
                    </ul>
                  {/if}
                {/each}
              {/if}
            </details>
          {/if}
          {#if !v.game}<p class="note">Pick the game, so what Backsight learns goes with its other videos.</p>{/if}
        </li>
      {/each}
    </ul>
  {/if}
  {#if tools.installed}
    <p class="dim small tools">
      Downloader: yt-dlp {tools.yt_dlp} and Deno {tools.deno}, {formatBytes(tools.bytes)}, kept up to date by Backsight.
      <button type="button" class="link" onclick={removeTools} disabled={busy}>Remove the downloader</button>
    </p>
  {/if}
</div>

<style>
  .box {
    padding: 18px 22px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    display: grid;
    gap: 8px;
  }
  .box h2 {
    font-size: 15px;
  }
  .dragging .box {
    border: 1px dashed var(--accent);
    background: var(--accent-soft);
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }
  .dim {
    font-size: 13px;
    color: var(--text-dim);
  }
  .problem {
    font-size: 13px;
    color: var(--danger, #e5484d);
  }
  .empty {
    display: flex;
    align-items: center;
    gap: 16px;
    padding: 16px 20px;
    border-radius: var(--radius);
    border: 1px dashed var(--border-strong);
  }
  .empty h2 {
    margin-bottom: 3px;
    font-size: 15px;
  }
  .empty-icon {
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    flex: none;
    border-radius: 50%;
    background: var(--accent-soft);
    color: var(--accent);
  }
  .videos {
    list-style: none;
    display: grid;
    gap: 10px;
    padding: 0;
    margin: 0;
  }
  .video {
    padding: 14px 18px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    display: grid;
    gap: 10px;
  }
  .head {
    display: flex;
    align-items: flex-start;
    gap: 12px;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  h3 {
    font-size: 14px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .state {
    font-size: 12px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent);
    white-space: nowrap;
  }
  .choices {
    display: flex;
    align-items: flex-end;
    gap: 14px;
    flex-wrap: wrap;
  }
  .field {
    display: grid;
    gap: 4px;
    font-size: 13px;
  }
  .field .text-input input {
    width: 240px;
  }
  .missing {
    border-color: var(--accent);
  }
  .note {
    font-size: 12px;
    color: var(--text-dim);
  }
  .link-box {
    display: grid;
    gap: 6px;
    margin-top: 6px;
    font-size: 13px;
  }
  .link-box .grow input {
    width: 100%;
  }
  .small {
    font-size: 12px;
  }
  .state.failed {
    background: rgb(240 80 110 / 0.14);
    color: var(--rec);
  }
  .learned summary {
    cursor: pointer;
    font-size: 13px;
  }
  .learned h4 {
    margin: 10px 0 4px;
    font-size: 13px;
  }
  .facts {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 240px;
    overflow-y: auto;
    display: grid;
    gap: 2px;
    font-size: 13px;
  }
  .facts li {
    display: flex;
    align-items: baseline;
    gap: 10px;
    padding: 2px 0;
  }
  .struck {
    text-decoration: line-through;
    color: var(--text-dim);
  }
  .tools {
    padding: 0 4px;
  }
  .link {
    padding: 0;
    border: none;
    background: none;
    color: var(--accent);
    font: inherit;
    text-decoration: underline;
    cursor: pointer;
  }
</style>
