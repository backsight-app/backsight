// The Learn page's videos (ADR 0024), from the knowledge bank (`learn.rs`). In a browser preview a
// made-up list stands in, and changes last until the page reloads.
import { invoke, isTauri } from "@tauri-apps/api/core";

export type Listed = {
  id: number;
  name: string;
  title: string;
  path: string;
  source_url: string;
  game: string;
  own: boolean;
  bytes: number;
  state: string;
  stages_done: number;
  error: string;
  added_ms: number;
};

/** One thing learned from a video: `kind` is the bank's (`caption-word`, `voice-line`, …), `videos`
 * how many videos it was heard in, `wrong` the user said This was wrong. */
export type Learned = { id: number; kind: string; key: string; value: string; videos: number; wrong: boolean };

/** How far the running download is. */
export type Live = { phase: string; percent: number | null; bytes_per_s: number | null; seconds_left: number | null };

/** `line`: what learning is doing now; `can_listen`: the captions model is there to learn with. */
export type Learn = { videos: Listed[]; games: string[]; live: [number, Live] | null; line: string; can_listen: boolean };

/** The downloader (yt-dlp and Deno): whether it is there, and getting it (bytes done, total). */
export type Downloader = { installed: boolean; yt_dlp: string; deno: string; bytes: number; getting: [number, number] | null };

const hour = 3_600_000;
const mock: Learn = {
  videos: [
    {
      id: 3, name: "SWIFTPLAY BREEZE VALORANT Full Gameplay! (No Commentary) [RvKwNAgp9sE].mp4", title: "SWIFTPLAY BREEZE VALORANT Full Gameplay! (No Commentary)",
      path: String.raw`C:\Users\Player\Videos\Backsight Learning\Swiftplay Breeze.mp4`, source_url: "https://www.youtube.com/watch?v=RvKwNAgp9sE",
      game: "Valorant", own: false, bytes: 467_873_767, state: "learned", stages_done: 1, error: "", added_ms: Date.now() - 2 * hour,
    },
    {
      id: 2, name: "Chamber Bind Full Gameplay (No Commentary).mp4", title: "", path: String.raw`C:\Users\Player\Downloads\Chamber Bind Full Gameplay (No Commentary).mp4`,
      source_url: "", game: "", own: false, bytes: 1_240_000_000, state: "ready", stages_done: 0, error: "", added_ms: Date.now() - hour,
    },
    {
      id: 1, name: "Valorant 2026-11-20 21.04.11.mp4", title: "", path: String.raw`C:\Users\Player\Videos\Backsight\Valorant 2026-11-20 21.04.11.mp4`,
      source_url: "", game: "Valorant", own: true, bytes: 812_000_000, state: "ready", stages_done: 0, error: "", added_ms: Date.now() - 26 * hour,
    },
  ],
  games: ["Valorant", "Dota 2"],
  live: null,
  line: "",
  can_listen: true,
};
const mockLearned: Learned[] = [
  { id: 1, kind: "caption-word", key: "Attackers", value: "{}", videos: 1, wrong: false },
  { id: 2, kind: "voice-line", key: "my ult is ready", value: "{}", videos: 2, wrong: false },
  { id: 3, kind: "voice-line", key: "last round before the switch", value: "{}", videos: 1, wrong: false },
  { id: 4, kind: "voice-line", key: "30 seconds left", value: "{}", videos: 1, wrong: false },
  { id: 5, kind: "style", key: "lead:v3", value: '{"v":2500}', videos: 1, wrong: false },
  { id: 6, kind: "style", key: "shot:v3", value: '{"v":1840}', videos: 1, wrong: false },
  { id: 7, kind: "style", key: "wpm:v3", value: '{"v":168}', videos: 1, wrong: false },
  { id: 8, kind: "style", key: "length:v3", value: '{"v":38000}', videos: 1, wrong: false },
];
const mockTools: Downloader ={ installed: false, yt_dlp: "", deno: "", bytes: 0, getting: null };

export async function learnList(): Promise<Learn> {
  if (isTauri()) return invoke<Learn>("learn_list");
  return structuredClone(mock);
}

export async function learnAddFiles(paths: string[]): Promise<void> {
  if (isTauri()) return invoke("learn_add_files", { paths });
  for (const path of paths) {
    const name = path.split("\\").pop() ?? path;
    if (mock.videos.some((v) => v.path === path)) continue;
    const id = Math.max(0, ...mock.videos.map((v) => v.id)) + 1;
    mock.videos.unshift({ id, name, title: "", path, source_url: "", game: "", own: false, bytes: 300_000_000, state: "ready", stages_done: 0, error: "", added_ms: Date.now() });
  }
}

export async function learnChoose(id: number, game: string, own: boolean): Promise<void> {
  if (isTauri()) return invoke("learn_choose", { id, game, own });
  if (!game.trim()) throw "Type the game's name (up to 100 letters).";
  const v = mock.videos.find((v) => v.id === id);
  if (v) Object.assign(v, { game: game.trim(), own });
  if (!mock.games.some((g) => g.toLowerCase() === game.trim().toLowerCase())) mock.games.push(game.trim());
}

export async function learnForget(id: number): Promise<void> {
  if (isTauri()) return invoke("learn_forget", { id });
  mock.videos = mock.videos.filter((v) => v.id !== id);
}

export async function learnLearned(id: number): Promise<Learned[]> {
  if (isTauri()) return invoke<Learned[]>("learn_learned", { id });
  return structuredClone(mockLearned);
}

/** **Delete the video, keep what was learned**: the file goes to the Recycle Bin. */
export async function learnDeleteVideo(id: number): Promise<void> {
  if (isTauri()) return invoke("learn_delete_video", { id });
  const v = mock.videos.find((v) => v.id === id);
  if (v) Object.assign(v, { state: "kept", bytes: 0 });
}

export async function learnAddLink(url: string): Promise<void> {
  if (isTauri()) return invoke("learn_add_link", { url });
  if (!mockTools.installed) throw "Press Get the downloader first.";
  if (!/^https?:\/\/\S{4,}$/.test(url.trim())) throw "Paste the video's address. It starts with https://";
  const id = Math.max(0, ...mock.videos.map((v) => v.id)) + 1;
  mock.videos.unshift({ id, name: url, title: "SWIFTPLAY BREEZE VALORANT Full Gameplay! (No Commentary)", path: "", source_url: url, game: "Valorant", own: false, bytes: 0, state: "downloading", stages_done: 0, error: "", added_ms: Date.now() });
  mock.live = [id, { phase: "Downloading", percent: 42, bytes_per_s: 6_500_000, seconds_left: 41 }];
}

/** Try again (a failed download or learning) and Resume (a stopped learning). */
export async function learnRetry(id: number): Promise<void> {
  if (isTauri()) return invoke("learn_retry", { id });
  const v = mock.videos.find((v) => v.id === id);
  if (!v) return;
  if (!v.path) return void Object.assign(v, { state: "waiting", error: "" });
  Object.assign(v, { state: "learning", error: "" });
  mock.live = [id, { phase: "Learning", percent: 37, bytes_per_s: null, seconds_left: null }];
  mock.line = "Listening to what is said: 14:20 of 38:44, about 9 min left";
}

export async function learnStartOver(id: number): Promise<void> {
  if (isTauri()) return invoke("learn_start_over", { id });
  const v = mock.videos.find((v) => v.id === id);
  if (v) Object.assign(v, { state: "ready", stages_done: 0, error: "" });
}

export async function learnStop(id: number): Promise<void> {
  if (isTauri()) return invoke("learn_stop", { id });
  const v = mock.videos.find((v) => v.id === id);
  if (v?.state === "learning") Object.assign(v, { state: "stopped" });
  else if (v) Object.assign(v, { state: "failed", error: "You stopped the download. Try again goes on where it stopped." });
  if (mock.live?.[0] === id) mock.live = null;
}

export async function downloaderStatus(): Promise<Downloader> {
  if (isTauri()) return invoke<Downloader>("downloader_status");
  return structuredClone(mockTools);
}

export async function downloaderGet(): Promise<void> {
  if (isTauri()) return invoke("downloader_get");
  Object.assign(mockTools, { installed: true, yt_dlp: "2026.11.23", deno: "v2.9.8", bytes: 104_000_000 });
}

export async function downloaderRemove(): Promise<void> {
  if (isTauri()) return invoke("downloader_remove");
  Object.assign(mockTools, { installed: false, yt_dlp: "", deno: "", bytes: 0 });
}
