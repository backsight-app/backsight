// The webcam box of a game (ADR 0021): remembered by the engine, drawn on a still in the sheet.
import { isTauri } from "@tauri-apps/api/core";
import { invoke } from "./uiwatch";

/** In parts of the picture (0 to 1) from its top-left corner. */
export type Facecam = { x: number; y: number; w: number; h: number };
/** `kind`: the kind of video last chosen for the game (`videoKinds` in `content/encoders.json`). */
export type FacecamInfo = { game: string; facecam: Facecam | null; kind: string | null };

// Preview mode (`npm run dev`): remembered until the page reloads, by the name before the time stamp.
const mock = new Map<string, Facecam>();
const mockKinds = new Map<string, string>();
const mockGame = (path: string) =>
  path.split(/[\\/]/).pop()!.replace(/\.[^.]+$/, "").replace(/ \d{4}-\d\d-\d\d \d\d[.-]\d\d[.-]\d\d( \(\d+\))?$/, "");

export async function facecamFor(path: string): Promise<FacecamInfo> {
  if (isTauri()) return invoke<FacecamInfo>("facecam_for", { path });
  const game = mockGame(path);
  return { game, facecam: mock.get(game) ?? null, kind: mockKinds.get(game) ?? null };
}

/** Remembers `kind` for `path`'s game: suggested for its next videos. */
export async function setVideoKind(path: string, kind: string) {
  if (isTauri()) return invoke("set_video_kind", { path, kind });
  mockKinds.set(mockGame(path), kind);
}

/** Remembers `facecam` for `path`'s game; `null` forgets it. */
export async function setFacecam(path: string, facecam: Facecam | null) {
  if (isTauri()) return invoke("set_facecam", { path, facecam });
  if (facecam) mock.set(mockGame(path), facecam);
  else mock.delete(mockGame(path));
}

/** A still of the video (about 10 % in, or at `atMs`) as an object URL (revoke it when done); `null` in preview mode. */
export async function videoStill(path: string, atMs?: number): Promise<string | null> {
  if (!isTauri()) return null;
  const jpeg = await invoke<ArrayBuffer>("video_still", { path, atMs: atMs === undefined ? null : Math.round(atMs) });
  return URL.createObjectURL(new Blob([jpeg], { type: "image/jpeg" }));
}
