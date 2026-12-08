<script lang="ts">
  // The Shorts page's AI helper section (ADR 0020): which service, one status line saying where it
  // stands and what to do (start it, get it, download a model, add a key), its model, the key
  // (kept in Windows Credential Manager, never shown again), Test and See what's sent. A helper
  // on this PC is checked every few seconds while this section is on screen, so one started later
  // turns Ready by itself. Picking a service first shows what is sent where (the consent screen).
  import { untrack } from "svelte";
  import Row from "./Row.svelte";
  import Select from "./Select.svelte";
  import { glossary } from "../content";
  import { app } from "../settings.svelte";
  import {
    aiDownload,
    aiDownloadStop,
    aiMemorySaving,
    aiModels,
    aiSetMemorySaving,
    aiForgetKey,
    aiOpenSite,
    aiPreview,
    aiSetKey,
    aiStart,
    aiStatus,
    aiTest,
    onAiDownload,
    providerById,
    providerChoices,
    shortName,
    type ModelFit,
    type Saving,
    type Provider,
    type Shown,
  } from "../ai";
  import ProgressBar from "./ProgressBar.svelte";
  import StatusDot, { type DotState } from "./StatusDot.svelte";

  /** How often a helper on this PC is checked while on screen, and while it starts. */
  const POLL_MS = 4000;
  const STARTING_POLL_MS = 1500;
  /** How long Backsight waits for a started helper to answer. */
  const START_WAIT_MS = 45_000;

  const sh = $derived(app.settings.shorts);
  const current = $derived(providerById(sh.ai_provider));
  const consentText = glossary["shorts-ai-consent"];

  let section = $state<HTMLElement>();
  let consent = $state<HTMLDialogElement>();
  let asking = $state<Provider | null>(null);
  let sentDialog = $state<HTMLDialogElement>();
  let sent = $state("");
  let status = $state<Shown | null>(null);
  let onScreen = $state(false);
  /** When Start was pressed (0: not starting). */
  let startedAt = $state(0);
  let download = $state<{ provider: string; done: number; total: number } | null>(null);
  let keyText = $state("");
  let note = $state("");
  let error = $state("");
  // Each service and address is its own round: an answer from an earlier one is dropped, and a
  // task still running for it doesn't keep this one's buttons waiting.
  let round = $state(0);
  let busyIn = $state(-1);
  const busy = $derived(busyIn === round);
  /** At this PC or the home network: asked every few seconds while on screen. */
  const polled = $derived(status?.local === true);

  function choose(id: string) {
    if (id === sh.ai_provider) return;
    if (id === "off") {
      sh.ai_provider = "off";
      return;
    }
    asking = providerById(id) ?? null;
    consent?.showModal();
  }
  function connect() {
    if (!asking) return;
    sh.ai_provider = asking.id;
    sh.ai_model = "";
    sh.ai_address = "";
    consent?.close();
  }

  let checkingRound = -1;
  async function check() {
    const p = current;
    if (!p || checkingRound === round) return;
    const mine = (checkingRound = round);
    let s: Shown;
    try {
      s = await aiStatus(p.id, sh.ai_address);
    } catch (e) {
      // Unknown, so the key box shows rather than "Key saved".
      s = { state: "problem", message: String(e), keySaved: false, local: status?.local ?? false };
    }
    if (mine !== round) return;
    checkingRound = -1;
    status = s;
    // A slow first answer while it starts (Ollama takes about 20 s) is still starting, up to START_WAIT_MS.
    if (s.state !== "notRunning" && !(s.state === "problem" && s.slow)) startedAt = 0;
    // How each model fits this PC: asked again only when the list changes.
    const listed = s.state === "ready" ? s.models.join("\n") : "";
    if (listed !== fitsFor) {
      fitsFor = listed;
      const got = listed ? await aiModels(p.id, sh.ai_address).catch(() => []) : [];
      const on: Saving = got.length ? await aiMemorySaving().catch((): Saving => "other") : "off";
      if (mine === round) [fits, saving] = [got, on];
    }
  }
  let fitsFor = "";
  let fits = $state<ModelFit[]>([]);
  /** Ollama's memory-saving settings: off, on (Backsight's, with Undo), outside or other. */
  let saving = $state<Saving>("off");
  let savingDialog = $state<HTMLDialogElement>();
  const savingText = glossary["ai-memory-saving"];
  /** Offered when a model doesn't fit, or to undo. */
  const offerSaving = $derived(saving === "on" || saving === "outside" || (saving === "off" && fits.some((f) => f.rating?.fit !== "fast")));
  const setSaving = (on: boolean) => run(async () => {
    savingDialog?.close();
    await aiSetMemorySaving(on);
    saving = on ? "on" : "off";
    fitsFor = "";
    void check();
    return on
      ? "Done. Now quit Ollama from its icon by the clock and start it again, so it uses the new settings."
      : "Removed. Quit Ollama from its icon by the clock and start it again to go back.";
  });
  const fitOf = (name: string) => fits.find((f) => f.name === name);
  /** "Fits your graphics card", "About 36 % fits; the rest is slower", "Too big for this PC". */
  function fitLine(f: ModelFit): string {
    const r = f.rating;
    if (!r) return "Not known yet";
    if (r.fit === "fast") return glossary["ai-fit-fast"].term;
    if (r.fit === "snug") return glossary["ai-fit-snug"].term;
    if (r.fit === "tooBig") return glossary["ai-fit-too-big"].term;
    return r.shareOnCard > 0 ? `About ${r.shareOnCard} % fits; the rest is slower` : "Runs on the processor only, slower";
  }
  function timeLine(f: ModelFit): string {
    if (f.seconds === null) return "";
    const t = f.seconds < 60 ? "under a minute" : `about ${Math.round(f.seconds / 60)} min`;
    return `${t[0].toUpperCase()}${t.slice(1)} for a 10-minute video (${f.measured ? "measured on this PC" : "estimate"})`;
  }
  function fresh() {
    round++;
    status = null;
    fits = [];
    fitsFor = "";
    startedAt = 0;
    void check();
  }
  $effect(() => {
    void current;
    void sh.ai_address;
    untrack(() => {
      note = error = "";
      fresh();
    });
  });

  // While on screen: a helper on this PC or the home network every few seconds, and any helper
  // while it starts. An online service is asked only when chosen, its key saved or its address
  // changed: never in the background.
  $effect(() => {
    if (!section) return;
    const seen = new IntersectionObserver(([e]) => (onScreen = e.isIntersecting));
    seen.observe(section);
    const back = () => !document.hidden && onScreen && polled && void check();
    document.addEventListener("visibilitychange", back);
    return () => {
      seen.disconnect();
      document.removeEventListener("visibilitychange", back);
    };
  });
  $effect(() => {
    const p = current;
    const starting = startedAt;
    if (!p || !onScreen || !(starting || polled)) return;
    const timer = setInterval(
      () => {
        if (document.hidden) return;
        if (starting && Date.now() - starting > START_WAIT_MS) {
          startedAt = 0;
          error = `${shortName(p)} didn't answer yet. If its window opened, give it a moment; otherwise start it from the Start menu.`;
          return;
        }
        void check();
      },
      starting ? STARTING_POLL_MS : POLL_MS,
    );
    return () => clearInterval(timer);
  });

  $effect(() =>
    onAiDownload((d) => {
      if (!d.finished) {
        download = { provider: d.provider, done: d.done, total: d.total };
        return;
      }
      if (download?.provider === d.provider) download = null;
      // Said only under the service it was for.
      if (d.provider !== untrack(() => current?.id)) return;
      if (d.error) error = d.error;
      else if (d.error === null) note = "Downloaded.";
      void check();
    }),
  );

  /** Runs `task` for this round: its answer (a note) or error shows only if still in it. */
  const run = async (task: (still: () => boolean) => Promise<string | void>) => {
    const mine = round;
    const still = () => mine === round;
    busyIn = mine;
    error = note = "";
    try {
      const said = await task(still);
      if (said && still()) note = said;
    } catch (e) {
      if (still()) error = String(e);
    } finally {
      if (busyIn === mine) busyIn = -1;
    }
  };
  const start = () => run(async (still) => {
    if (!current) return;
    await aiStart(current.id);
    if (still()) startedAt = Date.now();
  });
  const startDownload = () => run(async () => {
    if (!current) return;
    download = { provider: current.id, done: 0, total: 0 };
    try {
      await aiDownload(current.id, sh.ai_address);
    } catch (e) {
      download = null;
      throw e;
    }
  });
  // The status line then says whether the key works, or exactly why not.
  const saveKey = () => run(async () => {
    if (!current) return;
    await aiSetKey(current.id, keyText, sh.ai_address);
    keyText = "";
    fresh();
  });
  const forgetKey = () => run(async () => {
    if (!current) return;
    await aiForgetKey(current.id);
    note = "Key removed.";
    fresh();
  });
  const site = (p: Provider, which: "key" | "get" | "terms") => run(async () => void (await aiOpenSite(p.id, which)));
  // Saved only without a key, user name, `?` or `#` in it, so none ends up in settings.toml.
  function setAddress(input: HTMLInputElement) {
    const a = input.value.trim();
    const host = a.replace(/^[a-z]+:\/\//i, "").split("/")[0];
    if (/[?#]/.test(a) || host.includes("@")) {
      error = "Put only the address here, without a key or anything after a ? or #. Keys go in the Key box.";
      input.value = sh.ai_address;
      return;
    }
    error = "";
    sh.ai_address = a;
  }
  // The test measures the model's speed: the model list then shows it as measured.
  const test = () => run(async () => {
    if (!current) return;
    const said = await aiTest(current.id, sh.ai_model, sh.ai_address);
    fitsFor = "";
    void check();
    return said;
  });
  const showSent = (p: Provider, model: string, address: string) => run(async () => {
    sent = await aiPreview(p.id, model, address);
    sentDialog?.showModal();
  });

  const gb = (bytes: number) => (bytes / 1e9).toFixed(1);
  const downloading = $derived(download && download.provider === current?.id ? download : null);
  const percent = $derived(downloading?.total ? Math.floor((100 * downloading.done) / downloading.total) : 0);
  /** What the status line shows: the service's own state, or what Backsight is doing. */
  const shown = $derived(downloading ? "downloading" : startedAt ? "starting" : (status?.state ?? "checking"));
  const tone = $derived<DotState>(
    shown === "ready" ? "ok" : shown === "problem" ? "problem" : ["checking", "starting", "downloading"].includes(shown) ? "working" : "warn",
  );
  const label = $derived(
    {
      notInstalled: "Not installed",
      notRunning: "Not running",
      starting: "Starting…",
      needsKey: "Needs a key",
      checking: "Checking…",
      ready: "Ready",
      noModels: "No model yet",
      downloading: `Downloading ${percent}%`,
      problem: "Problem",
    }[shown],
  );
  const listed = $derived(status?.state === "ready" ? status.models : []);
  // Ollama says which can answer: models it leaves out of the fit list (embedding models) aren't offered.
  const models = $derived(fits.length ? listed.filter((m) => fitOf(m)) : listed);
  const bestModel = $derived(fits.find((f) => f.best)?.name ?? models[0]);
  const modelChoices = $derived([
    { value: "", label: bestModel ? `Best available (${bestModel})` : "Best available" },
    ...models.map((m) => {
      const f = fitOf(m);
      return { value: m, label: m, hint: f ? fitLine(f) : undefined };
    }),
    ...(sh.ai_model && !models.includes(sh.ai_model)
      ? [{ value: sh.ai_model, label: models.length ? `${sh.ai_model} (not there any more)` : sh.ai_model }]
      : []),
  ]);
</script>

{#snippet modelCard(c: { value: string })}
  {@const f = fitOf(c.value || bestModel || "")}
  {#if f}
    {@const quality = glossary[f.quality]}
    <div class="fit">
      <div class="fit-title">{c.value ? f.name : `Best available: ${f.name}`}</div>
      {#if !c.value}<div>{glossary["ai-model-best"].eli5}</div>{/if}
      <div class="fit-main" class:fast={f.rating?.fit === "fast"} class:big={f.rating?.fit === "tooBig"}>{fitLine(f)}</div>
      {#if f.seconds !== null}<div>{timeLine(f)}</div>{/if}
      <div><strong>{quality.term}.</strong> {quality.short}</div>
      <div class="dim">Download {gb(f.download)} GB · uses about {gb(f.memory)} GB of memory</div>
    </div>
  {:else}
    <p class="dim">{glossary["shorts-ai-model"].eli5}</p>
  {/if}
{/snippet}

<section class="card" aria-label="AI helper" bind:this={section}>
  <Row term="shorts-ai-provider">
    <Select name="ai-provider" label="AI helper" value={sh.ai_provider} choices={providerChoices} onchange={choose} />
  </Row>
  {#if current}
    {@const name = shortName(current)}
    <Row term="shorts-ai-status">
      <span class="state" role="status"><StatusDot state={tone} size={9} />{label}</span>
      {#if shown === "notInstalled"}
        <button type="button" class="btn" disabled={busy} onclick={() => site(current, "get")}>Get {name}</button>
      {:else if shown === "notRunning" && status?.state === "notRunning" && status.startable}
        <button type="button" class="btn primary" disabled={busy} onclick={start}>Start {name}</button>
      {:else if shown === "needsKey"}
        <button type="button" class="btn" disabled={busy} onclick={() => site(current, "key")}>Get a key</button>
      {:else if shown === "noModels" && current.download}
        <button type="button" class="btn primary" disabled={busy} onclick={startDownload}>
          Download {current.download.model} ({current.download.size})
        </button>
      {:else if shown === "downloading"}
        <ProgressBar value={downloading?.total ? percent : null} label="Model download" width="140px" />
        <button type="button" class="btn" onclick={() => void aiDownloadStop()}>Stop</button>
      {/if}
    </Row>
    <p class="dim pad" class:bad={shown === "problem"} role={shown === "problem" ? "alert" : undefined}>
      {#if shown === "notInstalled"}
        {name} isn't on this PC. Get it free from its site; once it runs, Backsight notices by itself.
      {:else if shown === "notRunning" && status?.state === "notRunning" && status.startable}
        {name} is on this PC but isn't running.
      {:else if shown === "notRunning"}
        Nothing answers at {sh.ai_address || current.address}. Start {name} on that PC.
      {:else if shown === "starting"}
        Waiting for {name} to answer…
      {:else if shown === "needsKey"}
        Paste your key from {current.name} below. Backsight checks it right away.
      {:else if shown === "noModels"}
        {name} runs, but has no AI model yet.{#if !current.download} Download one in {name}.{/if}
      {:else if shown === "downloading" && downloading}
        {current.download?.model}: {gb(downloading.done)} of {downloading.total ? gb(downloading.total) : "?"} GB, from {name}'s own servers.
      {:else if shown === "ready" && current.key}
        Your key works.
      {:else if shown === "ready"}
        {models.length === 1 ? "1 model" : `${models.length} models`} in {name}. The first answer can take a minute while the model loads.
      {:else if status?.state === "problem"}
        {status.message}
      {/if}
    </p>
    {#if current.key && status?.keySaved}
      <Row term="shorts-ai-key">
        <span class="dim">Key saved</span>
        <button type="button" class="btn" disabled={busy} onclick={forgetKey}>Forget key</button>
      </Row>
    {:else if current.key && status && !status.keySaved}
      <Row term="shorts-ai-key">
        <form class="key" onsubmit={(e) => { e.preventDefault(); void saveKey(); }}>
          <input type="password" autocomplete="off" bind:value={keyText} aria-label={`Key for ${current.name}`} placeholder="Paste your key" />
          <button type="submit" class="btn" disabled={busy || !keyText.trim()}>Save</button>
        </form>
      </Row>
    {/if}
    <Row term="shorts-ai-model">
      <Select name="ai-model" label="Model" value={sh.ai_model} choices={modelChoices} onchange={(v) => (sh.ai_model = v)}
        detail={fits.length ? modelCard : undefined} />
    </Row>
    {#if offerSaving}
      <Row term="ai-memory-saving">
        {#if saving === "on"}
          <span class="dim">On</span>
          <button type="button" class="btn" disabled={busy} onclick={() => setSaving(false)}>Undo</button>
        {:else if saving === "outside"}
          <span class="dim">On (set outside Backsight)</span>
        {:else}
          <button type="button" class="btn" disabled={busy} onclick={() => savingDialog?.showModal()}>Save memory…</button>
        {/if}
      </Row>
    {/if}
    <Row term="shorts-ai-address">
      <input type="text" value={sh.ai_address} aria-label="Address" placeholder={current.address} spellcheck="false"
        onchange={(e) => setAddress(e.currentTarget)} />
    </Row>
    <div class="actions">
      <button type="button" class="btn" disabled={busy || shown !== "ready"} onclick={test}>Test</button>
      <button type="button" class="btn" disabled={busy} onclick={() => showSent(current, sh.ai_model, sh.ai_address)}>See what's sent</button>
      {#if busy}<span class="dim" role="status">Waiting for the answer…</span>{/if}
    </div>
    {#if note}<p class="dim pad" role="status">{note}</p>{/if}
    {#if error}<p class="bad pad" role="alert">{error}</p>{/if}
    <p class="dim pad">Finding highlights by itself after a recording only ever asks a helper on this PC or your home network.</p>
  {/if}
</section>

<dialog bind:this={consent} class="sheet" aria-labelledby="consent-title" onclose={() => (asking = null)}>
  {#if asking}
    {@const name = shortName(asking)}
    <h2 id="consent-title">{consentText.term}</h2>
    <ul class="facts">
      <li><strong>Sent:</strong> {consentText.eli5}</li>
      {#if asking.key}
        <li><strong>Where:</strong> {asking.name}, only when you press Ask on the highlights sheet, which first shows how many words.</li>
        <li><strong>Cost:</strong> {asking.name} may charge your account, usually a few cents per video.</li>
      {:else}
        <li><strong>Where:</strong> {name}, on this PC (or your home network). Asked when highlights are found.</li>
        <li><strong>Cost:</strong> free.</li>
      {/if}
    </ul>
    <p><strong>{asking.name}:</strong> {asking.data}</p>
    <p class="dim">
      {#if asking.terms}
        <button type="button" class="link" onclick={() => asking && site(asking, "terms")}>Their terms</button> (as of November 2026; services change them).
      {/if}
      <button type="button" class="link" onclick={() => asking && showSent(asking, "", "")}>See exactly what's sent</button>
    </p>
    <div class="actions">
      <button type="button" class="btn" onclick={() => consent?.close()}>Cancel</button>
      <button type="button" class="btn primary" onclick={connect}>Connect {name}</button>
    </div>
  {/if}
</dialog>

<dialog bind:this={savingDialog} class="sheet" aria-labelledby="saving-title">
  <h2 id="saving-title">{savingText.term}</h2>
  <p>{savingText.eli5}</p>
  <ul class="facts">
    <li><strong>Changes:</strong> two of Ollama's own settings, for your Windows account only.</li>
    <li><strong>Then:</strong> quit Ollama from its icon by the clock and start it again. Backsight doesn't close it for you.</li>
    <li><strong>Undo:</strong> the Undo button removes them again. Uninstalling Backsight leaves them.</li>
  </ul>
  <div class="actions">
    <button type="button" class="btn" onclick={() => savingDialog?.close()}>Cancel</button>
    <button type="button" class="btn primary" onclick={() => setSaving(true)}>Switch on</button>
  </div>
</dialog>

<dialog bind:this={sentDialog} class="sheet" aria-labelledby="sent-title">
  <h2 id="sent-title">{glossary["shorts-ai-sent"].term}</h2>
  <p class="dim">An example for a made-up two-minute video. For your videos it holds their words instead.</p>
  <pre>{sent}</pre>
  <div class="actions"><button type="button" class="btn" onclick={() => sentDialog?.close()}>Close</button></div>
</dialog>

<style>
  .dim {
    font-size: 13px;
    color: var(--text-dim);
  }
  .pad {
    padding: 0 16px 10px;
  }
  .bad {
    font-size: 13px;
    color: var(--danger, #ff6b6b);
  }
  .state {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    font-weight: 600;
    white-space: nowrap;
  }
  .key {
    display: flex;
    gap: 6px;
  }
  .fit {
    display: grid;
    gap: 8px;
    font-size: 13px;
    line-height: 1.5;
    color: var(--text-dim);
  }
  .fit-title {
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: var(--accent-2);
  }
  .fit-main {
    font-size: 15px;
    font-weight: 600;
    color: var(--text);
  }
  .fit-main.fast {
    color: var(--ok, #4ade80);
  }
  .fit-main.big {
    color: var(--danger, #ff6b6b);
  }
  input[type="text"],
  input[type="password"] {
    min-width: 0;
    width: 220px;
    padding: 5px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--bg);
    color: var(--text);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 6px 16px 12px;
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
  .sheet {
    width: min(560px, calc(100vw - 32px));
    max-height: calc(100vh - 40px);
    padding: 18px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius);
    background: var(--bg-elev);
    color: var(--text);
  }
  .sheet::backdrop {
    background: rgb(0 0 0 / 0.68);
  }
  .sheet h2 {
    font-size: 16px;
    margin-bottom: 10px;
  }
  .sheet p {
    margin: 8px 0;
  }
  .facts {
    margin: 0;
    padding-left: 18px;
    display: grid;
    gap: 6px;
  }
  .sheet .actions {
    justify-content: flex-end;
    padding: 8px 0 0;
  }
  pre {
    max-height: 50vh;
    overflow: auto;
    white-space: pre-wrap;
    word-break: break-word;
    font-size: 12px;
    padding: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--bg);
  }
</style>
