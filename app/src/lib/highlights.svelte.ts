// Finding highlights (ADR 0018): the engine's commands, plus sample data for preview mode.
import { isTauri } from "@tauri-apps/api/core";
import { invoke } from "./uiwatch";
import { catalog } from "./content";

export type Moment = { start_ms: number; end_ms: number; score: number; reasons: string[] };
/** A pick from the optional AI helper (ADR 0020), checked by the engine. */
export type HelperPick = { start_ms: number; end_ms: number; score: number; title: string; description: string; why: string };
/** What the helper did: `words` it gets (or got), whether it was `asked`, and a plain `note` when its picks aren't there. */
export type Helped = { provider: string; name: string; words: number; asked: boolean; picks: HelperPick[]; note: string | null; used?: Used[] };
/** One thing the knowledge bank changed, in plain words, and the facts behind it for "This was wrong". */
export type Used = { text: string; facts: number[] };
export type Found = { source: string; duration_ms: number; length_ms: number; moments: Moment[]; helper?: Helped | null; used?: Used[] };
/** A search's steps, in the order they run (`highlights::Stage`). */
export type Stage = "sound" | "listen" | "load" | "ask" | "check" | "style";
/** What a search is doing: its stages, the one running, a one-line status, and `slow` once nothing moved for a minute. */
export type Live = { stages: Stage[]; stage: Stage; line: string; slow: boolean };
/** Each stage in plain words. */
export const stageText: Record<Stage, string> = {
  sound: "Checking the sound",
  listen: "Listening to what's said",
  load: "Loading the AI model",
  ask: "Asking the AI helper",
  check: "Checking and saving picks",
  style: "Measuring the style",
};
export type Status =
  | { state: "waiting" }
  /** `progress`: percent done (0-100), when the search can tell; `live`: what it is doing. */
  | { state: "finding"; progress?: number | null; live?: Live | null }
  | { state: "failed"; message: string }
  | { state: "found"; found: Found; seen: boolean };
export type Ready = { path: string; count: number };
/** A search running or waiting, for the live chip. */
export type Running = { path: string; status: Status };

/** The file whose highlights the Library should show (set by Home's and the Shorts page's Pick). */
export const pick = $state({ path: null as string | null });

/** Plain words for why a moment was picked. */
export const reasonText = (r: string): string => catalog.highlightReasons[r] ?? r;

/** `C:\Videos\Raid night.mp4` → `Raid night`. */
export const fileTitle = (path: string) => path.split(/[\\/]/).pop()!.replace(/\.[^.]+$/, "");

// Preview mode (`npm run dev`): a made-up result after a short wait.
const mock = new Map<string, Status>();
function mockFound(path: string): Found {
  const m = (s: number, reasons: string[], score: number) => ({ start_ms: s * 1000, end_ms: (s + 30) * 1000, score, reasons });
  return {
    source: path,
    duration_ms: 3_600_000,
    length_ms: 30_000,
    moments: [m(1220, ["marker", "loud_game"], 100), m(2410, ["saved_clip"], 90), m(610, ["loud_voice", "loud_game"], 74), m(3020, ["loud"], 52)],
  };
}

// The preview's search, step by step as a real one reports: `?mock=stall` gets stuck while asking
// and falls back to Backsight's own picks, `?mock=fast` skips the slow steps.
const mockScenario = () => new URLSearchParams(location.search).get("mock") ?? "";
type MockStep = [ms: number, progress: number, live: Live];
function mockSteps(): MockStep[] {
  const stages: Stage[] = ["sound", "listen", "load", "ask", "check"];
  const at = (stage: Stage, line: string, slow = false): Live => ({ stages, stage, line, slow });
  const steps: MockStep[] = [
    [300, 3, at("sound", "Checking the sound for loud moments")],
    [900, 10, at("listen", "Listening to what's said: 3:10 of 33:50, about 21 min left")],
    [1700, 38, at("listen", "Listening to what's said: 12:30 of 33:50, about 14 min left")],
    [2600, 60, at("listen", "Still listening, 22:10 of 33:50. Your PC is busy, so this goes slowly.", true)],
    [3600, 74, at("listen", "Listening to what's said: 33:20 of 33:50, less than a minute left")],
    [4300, 75, at("load", "Loading qwen3:8b into memory (about 40 s last time)")],
    [5200, 77, at("ask", "Asking qwen3:8b, part 1 of 2: it reads the words first, about 4 min left")],
    [6000, 82, at("ask", "Asking qwen3:8b, part 1 of 2: writing… 120 words, about 3 min left")],
    [6800, 87, at("ask", "Asking qwen3:8b, part 2 of 2: writing… 340 words, about 1 min left")],
  ];
  if (mockScenario() === "stall")
    steps.push(
      [7800, 87, at("ask", "Still waiting for qwen3:8b, part 2 of 2. On this PC a model takes a while to read a long video.", true)],
      [8800, 88, at("ask", "Asking qwen3:8b, part 2 of 2: asked once more, it reads the words first")],
      [9800, 88, at("ask", "Still waiting for qwen3:8b, part 2 of 2. On this PC a model takes a while to read a long video.", true)],
    );
  const last = steps[steps.length - 1][0];
  steps.push([last + 700, 99, at("check", "Checking and saving the picks")]);
  return mockScenario() === "fast" ? steps.map(([ms, p, l]) => [ms / 4, p, l]) : steps;
}

/** `ask`: the sheet's Ask buttons, `"words"` (read what was said first) or `"any"` (ask the helper). */
export async function findHighlights(path: string, ask?: "words" | "any") {
  if (isTauri()) return invoke("find_highlights", { path, ask });
  mock.set(path, { state: "finding" });
  const steps = mockSteps();
  for (const [ms, progress, live] of steps)
    setTimeout(() => {
      if (mock.get(path)?.state !== "finding") return;
      mock.set(path, { state: "finding", progress, live });
      dispatchEvent(new Event("highlights-changed"));
    }, ms);
  setTimeout(() => {
    if (mock.get(path)?.state !== "finding") return;
    const found = mockFound(path);
    if (mockScenario() === "stall")
      found.helper = { provider: "ollama", name: "Ollama", words: 6120, asked: true, picks: [],
        note: "The AI helper stopped answering partway, twice, so Backsight stopped waiting. Try again, or pick a smaller model. These are Backsight's own picks." };
    if (ask) {
      const p = (s: number, title: string, why: string) => ({ start_ms: s * 1000, end_ms: (s + 30) * 1000, score: 90, title, description: `${title}. Watch to the end.`, why });
      found.helper = ask === "words"
        ? { provider: "openai", name: "OpenAI", words: 6120, asked: false, picks: [], note: null }
        : { provider: "openai", name: "OpenAI", words: 6120, asked: true, picks: [p(1225, "Alone against three", "You calmly clutch a 1v3"), p(1840, "The worst jump ever", "A funny miss everyone laughs at")], note: null };
    }
    mock.set(path, { state: "found", found, seen: false });
    dispatchEvent(new Event("highlights-changed"));
  }, steps[steps.length - 1][0] + 600);
}

export async function highlightsFor(path: string): Promise<Status | null> {
  if (isTauri()) return invoke<Status | null>("highlights_for", { path });
  const s = mock.get(path) ?? null;
  if (s?.state === "found" && !s.seen) {
    mock.set(path, { ...s, seen: true });
    dispatchEvent(new Event("highlights-changed"));
  }
  return s;
}

export async function highlightsReady(): Promise<Ready[]> {
  if (isTauri()) return invoke<Ready[]>("highlights_ready");
  return [...mock].flatMap(([path, s]) => (s.state === "found" && !s.seen ? [{ path, count: s.found.moments.length }] : []));
}

export async function highlightsRunning(): Promise<Running[]> {
  if (isTauri()) return invoke<Running[]>("highlights_running");
  return [...mock].flatMap(([path, status]) => (status.state === "finding" || status.state === "waiting" ? [{ path, status }] : []));
}

export async function cancelHighlights(path: string) {
  if (isTauri()) return invoke("cancel_highlights", { path });
  mock.delete(path);
  dispatchEvent(new Event("highlights-changed"));
}

/** Calls `f` whenever finding moves on; returns the stop function. */
export function onHighlightsChanged(f: () => void): () => void {
  if (!isTauri()) {
    addEventListener("highlights-changed", f);
    return () => removeEventListener("highlights-changed", f);
  }
  let gone = false;
  let stop: (() => void) | undefined;
  import("@tauri-apps/api/event")
    .then((m) => m.listen("highlights-changed", f))
    .then((u) => (gone ? u() : (stop = u)));
  return () => {
    gone = true;
    stop?.();
  };
}

// Making shorts (ADR 0019).
/** `captions`: the sheet's switch (else Backsight uses the setting); `description` is kept with the made short. */
export type Request = {
  source: string; start_ms: number; end_ms: number; shape: string; title: string;
  captions?: boolean | null; title_on_screen?: boolean | null; description?: string | null;
  /** What kind of video it is (`videoKinds` in `content/encoders.json`); Backsight adds the game's when missing. */
  kind?: string | null;
};
/** `note`: something to know about how it was made, in plain words. */
export type ShortItem = { request: Request; note?: string | null; used?: Used[] } & (
  | { state: "waiting" }
  | { state: "making"; percent: number }
  | { state: "made"; path: string }
  | { state: "failed"; message: string }
);
/** One row of the sheet: a moment the user may keep, with their title and edges. `auto`: the title is
 * Backsight's stand-in, replaced by the first words said once they are read (typing clears it).
 * `stand_in`: the title is still that stand-in (no words were found), so it never goes on screen. */
export type Row = {
  start_ms: number; end_ms: number; title: string; keep: boolean; reasons: string[]; why?: string; description?: string;
  auto?: boolean; stand_in?: boolean;
  /** The user typed in the title (counted as a fix). */
  edited?: boolean;
};
/** `from`: the moments the rows were made from ("manual" for Make a short), so a new search starts afresh.
 * A made short's own entry (`from` is `MADE`) holds only its `description`. */
export type Sheet = { shape: string; rows: Row[]; from: string; description?: string };

const mockShorts: ShortItem[] = [];
const mockSheets = new Map<string, Sheet>([
  // The mock Library's short (`library-mock.ts`), made from an AI helper's pick.
  ["C:\\Users\\Player\\Videos\\Backsight\\Shorts\\Alone against three (short).mp4|manual",
    { from: "made", shape: "", rows: [], description: "You calmly clutch a 1v3. Watch to the end." }],
]);

export async function makeShorts(requests: Request[]) {
  if (isTauri()) return invoke("make_shorts", { requests });
  for (const request of requests) mockShorts.push({ request, state: "waiting" });
  let n = 0;
  const step = () => {
    const next = mockShorts.find((s) => s.state === "waiting" || s.state === "making");
    if (!next) return;
    const p = next.state === "making" ? next.percent + 25 : 0;
    const path = "C:\\Users\\Player\\Videos\\Backsight\\" + next.request.title + " (short).mp4";
    if (p >= 100 && next.request.description)
      mockSheets.set(`${path}|manual`, { from: MADE, shape: "", rows: [], description: next.request.description });
    // The second short tells how it was made, as a real one can.
    const note = mockShorts.indexOf(next) === 1 ? "Made with the standard encoder because the graphics card's failed." : null;
    Object.assign(next, p >= 100 ? { state: "made", path, note } : { state: "making", percent: p });
    dispatchEvent(new Event("shorts-changed"));
    // 0 % lasts a while, as reading the words does.
    if (++n < 100) setTimeout(step, p === 0 ? 2500 : 400);
  };
  setTimeout(step, 300);
}

export async function shortsStatus(): Promise<ShortItem[]> {
  if (isTauri()) return invoke<ShortItem[]>("shorts_status");
  return mockShorts.map((s) => ({ ...s }));
}

export async function cancelShorts(source: string) {
  if (isTauri()) return invoke("cancel_shorts", { source });
  for (let i = mockShorts.length - 1; i >= 0; i--) {
    const s = mockShorts[i];
    if (s.request.source === source && (s.state === "waiting" || s.state === "making")) mockShorts.splice(i, 1);
  }
  dispatchEvent(new Event("shorts-changed"));
}

/** What a made short's own entry in the sheets store says it is (`shorts::MADE_SHEET`). */
const MADE = "made";

/** The description kept with the made short at `path` (an AI helper's), or "". */
export async function madeDescription(path: string): Promise<string> {
  const s = await sheetFor(`${path}|manual`).catch(() => null);
  return s?.from === MADE ? (s.description ?? "") : "";
}

/** The title from the first words said in each of `ranges` of `path`: `null` where nothing is said or
 * captions aren't downloaded. Takes seconds per pick (a background process reads them); rejects when stopped. */
export async function firstWords(path: string, ranges: [number, number][]): Promise<(string | null)[]> {
  if (isTauri()) return invoke<(string | null)[]>("first_words", { path, ranges });
  const said = ["No way he's still alive!", null, "Okay we push now", "Did you see that?"];
  return new Promise((done) => setTimeout(() => done(ranges.map((_, i) => said[i % said.length])), 1200));
}

/** Stops reading the first words of `path` (the sheet closed). */
export async function stopFirstWords(path: string) {
  if (isTauri()) return invoke("stop_first_words", { path });
}

/** Whether this PC can make captions (the speech model is downloaded and the processor can run it). */
export async function captionsReady(): Promise<boolean> {
  if (!isTauri()) return true;
  const c = await invoke<{ installed: boolean; cpu_supported: boolean }>("captions_status");
  return c.installed && c.cpu_supported;
}

export async function saveSheet(path: string, sheet: Sheet) {
  if (isTauri()) return invoke("save_sheet", { path, sheet });
  mockSheets.set(path, structuredClone(sheet));
}

export async function sheetFor(path: string): Promise<Sheet | null> {
  if (isTauri()) return invoke<Sheet | null>("sheet_for", { path });
  return structuredClone(mockSheets.get(path) ?? null);
}

/** "This was wrong" on a line saying what the knowledge bank changed: those facts stop steering at once. */
export async function knowledgeWrong(facts: number[]) {
  if (isTauri()) return invoke("knowledge_wrong", { facts });
}

export async function openShort(path: string) {
  if (!isTauri()) throw new Error("Open the Backsight desktop app to use this command.");
  return invoke("open_short", { path });
}

/** Calls `f` whenever a short moves on; returns the stop function. */
export function onShortsChanged(f: () => void): () => void {
  if (!isTauri()) {
    addEventListener("shorts-changed", f);
    return () => removeEventListener("shorts-changed", f);
  }
  let gone = false;
  let stop: (() => void) | undefined;
  import("@tauri-apps/api/event")
    .then((m) => m.listen("shorts-changed", f))
    .then((u) => (gone ? u() : (stop = u)));
  return () => {
    gone = true;
    stop?.();
  };
}

/** `Raid night (short).mp4`, also `… (short) (2).mp4` (mirrors `shorts::is_short`). */
export const isShort = (name: string) => /. \(short\)( \(\d+\))?\.mp4$/i.test(name);
/** A short's title: its name without ` (short)` and the extension. */
export const shortTitle = (name: string) => name.replace(/ \(short\)( \(\d+\))?\.mp4$/i, "");
