// The optional AI helper (ADR 0020): the services from content/ai-providers.json and the engine's
// commands, with stand-ins for preview mode (`npm run dev`), where nothing is sent anywhere.
import { isTauri } from "@tauri-apps/api/core";
import { invoke } from "./uiwatch";
import type { Choice } from "./content";
import providersJson from "../../../content/ai-providers.json";

export type Provider = {
  id: string;
  name: string;
  glossary: string;
  kind: "openai" | "ollama" | "messages";
  address: string;
  models: string[];
  key: boolean;
  keyUrl: string;
  getUrl: string;
  data: string;
  /** The service's own page on what it does with what you send; empty for helpers on this PC. */
  terms?: string;
  /** The model Backsight offers to download through the helper itself (helpers on this PC). */
  download?: { model: string; size: string };
};

/** Where a service stands (`backsight_ai::Status`). */
export type Status =
  | { state: "notInstalled" }
  | { state: "notRunning"; startable: boolean }
  | { state: "needsKey" }
  | { state: "noModels" }
  | { state: "ready"; models: string[] }
  | { state: "problem"; message: string; slow?: boolean };
/** What `ai_status` gives: the status, whether a key is kept for the service, and whether its
 * address is this PC or the home network (only then is it asked every few seconds). */
export type Shown = Status & { keySaved: boolean; local: boolean };

/** The `ai-download` event. `error` is empty when it was stopped. */
export type Downloaded = { provider: string; done: number; total: number; finished: boolean; error: string | null };

export const providers = providersJson.providers as Provider[];
export const providerById = (id: string) => providers.find((p) => p.id === id);
export const providerChoices: Choice[] = [
  { value: "off", label: "Off", glossary: "ai-provider-off", hint: "Default" },
  ...providers.map((p) => ({ value: p.id, label: p.name, glossary: p.glossary, group: p.key ? "Online, with your key" : "On this PC" })),
];
/** "Ollama" for "Ollama (on this PC)". */
export const shortName = (p: Provider) => p.name.split(" (")[0];

// Preview mode: a pretend PC where Ollama is installed but stopped and LM Studio isn't, and online
// keys say how they'd be answered ("bad", "nocredit", "offline", anything else works).
const pretend = {
  running: new Set<string>(),
  downloaded: new Set<string>(),
  keys: new Map<string, string>(),
  stop: false,
  saving: "off" as Saving,
};
const preview = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Where the service stands, with its models when it answers. */
export async function aiStatus(provider: string, address: string): Promise<Shown> {
  if (isTauri()) return invoke<Shown>("ai_status", { provider, address });
  await preview(400);
  const p = providerById(provider);
  const local = !p?.key && !/^https:/i.test(address);
  return { ...pretendStatus(provider, address), keySaved: pretend.keys.has(provider), local };
}

function pretendStatus(provider: string, address: string): Status {
  const p = providerById(provider);
  if (!p) return { state: "problem", message: "Pick an AI helper first." };
  if (!p.key) {
    if (provider === "lmstudio") return { state: "notInstalled" };
    if (!pretend.running.has(provider)) return { state: "notRunning", startable: !address };
    const models = provider === "ollama" ? ["qwen3:4b", "qwen3:8b", "gemma3:1b", "llama3.1:70b"] : [p.download?.model ?? "model"];
    return pretend.downloaded.has(provider) ? { state: "ready", models } : { state: "noModels" };
  }
  const key = pretend.keys.get(provider);
  if (!key) return { state: "needsKey" };
  const said: Record<string, string> = {
    bad: "The service didn't accept your key. Check it, or make a new one on the service's site.",
    nocredit: "Your account at the service has no credit left, or no billing set up, or its spending limit is reached. Add credit on the service's site.",
    offline: "Backsight couldn't reach the online service. Check your internet connection. If it works, the service may be down for a while.",
  };
  return said[key] ? { state: "problem", message: said[key] } : { state: "ready", models: p.models.length ? p.models : ["model-a", "model-b"] };
}

/** Starts the helper's own program on this PC. */
export async function aiStart(provider: string) {
  if (isTauri()) return invoke("ai_start", { provider });
  setTimeout(() => pretend.running.add(provider), 2500);
}

/** Starts downloading the helper's suggested model; progress comes as `ai-download` events. */
export async function aiDownload(provider: string, address: string) {
  if (isTauri()) return invoke("ai_download", { provider, address });
  pretend.stop = false;
  const tell = (d: Omit<Downloaded, "provider">) => listeners.forEach((f) => f({ provider, ...d }));
  void (async () => {
    const total = 5.2e9;
    for (let done = 0; done < total; done += total / 40) {
      await preview(150);
      if (pretend.stop) return tell({ done, total, finished: true, error: "" });
      tell({ done, total, finished: false, error: null });
    }
    pretend.downloaded.add(provider);
    tell({ done: total, total, finished: true, error: null });
  })();
}

export async function aiDownloadStop() {
  if (isTauri()) return invoke("ai_download_stop");
  pretend.stop = true;
}

const listeners = new Set<(d: Downloaded) => void>();
/** Follows `ai-download`; returns the way to stop following it. */
export function onAiDownload(f: (d: Downloaded) => void): () => void {
  if (!isTauri()) {
    listeners.add(f);
    return () => listeners.delete(f);
  }
  let unlisten: (() => void) | undefined;
  let gone = false;
  void import("@tauri-apps/api/event")
    .then(({ listen }) => listen<Downloaded>("ai-download", (e) => f(e.payload)))
    .then((u) => (gone ? u() : (unlisten = u)));
  return () => {
    gone = true;
    unlisten?.();
  };
}

/** Opens the service's own page ("key", "get" or "terms") in the browser. */
export async function aiOpenSite(provider: string, site: "key" | "get" | "terms") {
  if (isTauri()) return invoke("ai_open_site", { provider, site });
  const p = providerById(provider);
  const url = { key: p?.keyUrl, get: p?.getUrl, terms: p?.terms }[site];
  if (url) window.open(url, "_blank", "noopener");
}

/** How a model runs on this PC (`backsight_ai::fit::Rating`). */
export type Rating = { fit: "fast" } | { fit: "snug" } | { fit: "slower"; shareOnCard: number } | { fit: "tooBig" };
/** One model as the model list's card shows it (`highlights::models::ModelFit`). */
export type ModelFit = {
  name: string;
  rating: Rating | null;
  memory: number;
  download: number;
  /** Glossary id: how smart its picks are likely to be. */
  quality: string;
  /** About how long the answer for a 10-minute video takes. */
  seconds: number | null;
  measured: boolean;
  best: boolean;
};

/** Each model of a helper on this PC with its fit (Ollama only; others give none). */
export async function aiModels(provider: string, address: string): Promise<ModelFit[]> {
  if (isTauri()) return invoke<ModelFit[]>("ai_models", { provider, address });
  if (provider !== "ollama" || !pretend.downloaded.has(provider)) return [];
  // A pretend 4 GB laptop card: the small model mostly fits, the big one spills.
  return [
    { name: "qwen3:8b", rating: { fit: "slower", shareOnCard: 36 }, memory: 6.77e9, download: 5.23e9, quality: "ai-model-smart", seconds: 242, measured: true, best: false },
    { name: "qwen3:4b", rating: { fit: "slower", shareOnCard: 84 }, memory: 4.04e9, download: 2.5e9, quality: "ai-model-quick", seconds: 52, measured: false, best: false },
    { name: "gemma3:1b", rating: { fit: "snug" }, memory: 3.2e9, download: 0.8e9, quality: "ai-model-quick", seconds: 18, measured: false, best: true },
    { name: "llama3.1:70b", rating: { fit: "tooBig" }, memory: 43e9, download: 42.5e9, quality: "ai-model-smart", seconds: null, measured: false, best: false },
  ];
}

/** Ollama's memory-saving settings: off, on (set by Backsight, which can undo it), set the same way
 * outside Backsight, or set otherwise (`ollama_env::Saving`). */
export type Saving = "off" | "on" | "outside" | "other";

export async function aiMemorySaving(): Promise<Saving> {
  if (isTauri()) return invoke<Saving>("ai_memory_saving");
  return pretend.saving;
}

/** Switches Ollama's memory-saving settings on, or takes back what Backsight set. */
export async function aiSetMemorySaving(on: boolean) {
  if (isTauri()) return invoke("ai_set_memory_saving", { on });
  pretend.saving = on ? "on" : "off";
}

/** Asks a tiny made-up question; a plain sentence on how it went. */
export async function aiTest(provider: string, model: string, address: string): Promise<string> {
  if (isTauri()) return invoke<string>("ai_test", { provider, model, address });
  return "Preview mode: nothing was sent.";
}

/** Keeps the key for `provider`, bound to `address` (its own when empty): it's sent nowhere else. */
export async function aiSetKey(provider: string, key: string, address: string) {
  if (isTauri()) return invoke("ai_set_key", { provider, key, address });
  pretend.keys.set(provider, key.trim());
}

export async function aiForgetKey(provider: string) {
  if (isTauri()) return invoke("ai_forget_key", { provider });
  pretend.keys.delete(provider);
}

/** What is sent, for a made-up example video. */
export async function aiPreview(provider: string, model: string, address: string): Promise<string> {
  if (isTauri()) return invoke<string>("ai_preview", { provider, model, address });
  return `To: ${providerById(provider)?.name ?? provider}\n(Preview mode: the real text shows in the app.)`;
}
