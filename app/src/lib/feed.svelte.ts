// What's in the Library, for Home (today's numbers, latest captures) and the side menu ("new"
// badge, free space). One scan shared by both, done again whenever a file is saved; the Library
// page keeps its own.
import { isTauri } from "@tauri-apps/api/core";
import { invoke } from "./uiwatch";
import type { Library } from "./library";

const SEEN = "backsight.librarySeen";

export const feed = $state<{ lib: Library | null; failed: boolean; seen: number; space: [number, number] | null }>({
  lib: null,
  failed: false, // the Library couldn't be read (shown instead of loading forever)
  seen: readSeen(),
  space: null,
});

function readSeen() {
  try {
    return Number(localStorage.getItem(SEEN)) || 0;
  } catch {
    return 0;
  }
}

/** The Library page was opened: what's there now is no longer new. */
export function markSeen() {
  feed.seen = Date.now();
  try {
    localStorage.setItem(SEEN, String(feed.seen));
  } catch {}
}

let started = false;
export function startFeed() {
  if (started) return;
  started = true;
  if (!isTauri()) {
    // Preview mode: set `backsightFeed.lib` from the browser console to try Home and the celebrations.
    if (import.meta.env.DEV) (globalThis as any).backsightFeed = feed;
    return;
  }
  // First run: nothing counts as new yet.
  if (!feed.seen) markSeen();
  let retries = 0;
  const scan = () =>
    invoke<Library>("list_library").then((l) => {
      feed.lib = l;
      feed.failed = false;
      // A clip read too early has no thumbnail yet: the Library tries again while it's new.
      const newest = l.items[0];
      if (newest?.kind === "video" && !newest.thumbnail && Date.now() - newest.created_ms < 120_000 && retries++ < 2) {
        setTimeout(scan, 3000);
      }
    }, () => (feed.failed = true));
  const load = () => {
    retries = 0;
    void scan();
    invoke<[number, number] | null>("clips_space").then((s) => (feed.space = s), () => {});
  };
  load();
  void import("@tauri-apps/api/event").then((m) => m.listen("library-changed", load));
}
