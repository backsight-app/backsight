// The engine's live state (Instant Replay, recording), asked once a second while the window is
// open and shown. One poll for the whole window: Home, the side menu and Instant Replay read it.
import { isTauri } from "@tauri-apps/api/core";
import { invoke } from "./uiwatch";
import type { ReplayStatus } from "./settings.svelte";

export const live = $state<{ status: ReplayStatus | null }>({ status: null });

let started = false;
export function startLive() {
  if (started) return;
  started = true;
  if (!isTauri()) {
    // Preview mode: set `backsightLive.status` from the browser console to see the live looks.
    if (import.meta.env.DEV) (globalThis as any).backsightLive = live;
    return;
  }
  const poll = () => {
    if (!document.hidden) invoke<ReplayStatus>("get_status").then((v) => (live.status = v), () => {});
  };
  poll();
  setInterval(poll, 1000);
  document.addEventListener("visibilitychange", poll);
}
