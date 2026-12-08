//! Where a short's picture comes from (ADR 0021): the crop glides after the action (the part of
//! the picture that changes most), and with a webcam box the tall short is stacked, webcam on top.
//! Pure logic, no FFmpeg: [`crate::short`] decodes the frames, measures them here and crops by the
//! path. Nothing here allocates per frame; the path is one number per [`STEP_US`].

use crate::vertical::{Aspect, vertical_crop};
use serde::{Deserialize, Serialize};

/// The action is measured, and the crop placed, every 100 ms; frames in between are interpolated.
pub const STEP_US: i64 = 100_000;
/// A luma sample counts as changed when it differs by more than this (8-bit levels) from 100 ms
/// before: above compression noise and film grain.
const CHANGE: u8 = 16;
/// About this many samples across and down a frame, whatever its size.
const GRID: (u32, u32) = (160, 90);
/// The crop's part of the picture must change this much more than the picture as a whole, or the
/// change is everywhere (a camera turning) and says nothing about where to look.
const CONCENTRATED: f32 = 1.3;
/// The crop doesn't move for action this close to its centre (a part of the crop's width).
const DEAD_ZONE: f32 = 0.2;
/// The fastest glide, in frame widths per second: crossing a 1080p frame takes about 2 s.
const MAX_SPEED: f32 = 0.4;
/// Targets are averaged over ±1 s (the action must stay somewhere a while to be followed) and the
/// glide over ±0.3 s, in steps.
const TARGET_AVERAGE: usize = 10;
const GLIDE_AVERAGE: usize = 3;
/// A new shot (a cut in an edited video): this share of the picture changed and its brightness
/// mix (a 16-bin histogram) moved this much. A camera turning keeps its mix, so a game never cuts.
const CUT_CHANGED: f32 = 0.6;
const CUT_MIX: f32 = 0.4;
/// A shot shorter than this many steps (2 s) keeps one place: following inside it looks restless.
const SHORT_SHOT: usize = 20;
/// A tall short's webcam is at most this much of the 1920 rows (the game keeps 60 %).
const TOP_MOST: u32 = 768;
/// A step where at least this share of the picture changed is busy (the camera turning in a game).
const BUSY: f32 = 0.5;
/// A sample that stayed the same in this share of the busy steps is part of the game's overlay
/// (health, map, buttons): it is left out of where the action is.
const HUD_STILL: f32 = 0.9;
/// Fewer busy steps than this say too little to tell an overlay from a still part of the picture.
const HUD_STEPS: usize = 5;
const HUD_WORDS: usize = ((GRID.0 * GRID.1) as usize).div_ceil(64);

/// A game's still overlay on [`Motion`]'s sample grid (`cols`×`rows`, at most [`GRID`]), one bit a
/// sample: learned in one short ([`Motion::learned_hud`]), or the game's map from earlier shorts
/// ([`Motion::know_hud`], ADR 0022). Fixed size, so a [`crate::short::Framing`] stays `Copy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hud {
    pub cols: u32,
    pub rows: u32,
    bits: [u64; HUD_WORDS],
}

impl Hud {
    /// From one flag per sample, row by row; `None` when it isn't a grid's worth or none is set.
    pub fn new(cols: u32, rows: u32, still: &[bool]) -> Option<Hud> {
        let n = (cols as usize).checked_mul(rows as usize)?;
        if n == 0 || n > HUD_WORDS * 64 || still.len() != n || !still.contains(&true) {
            return None;
        }
        let mut bits = [0; HUD_WORDS];
        for (i, _) in still.iter().enumerate().filter(|(_, s)| **s) {
            bits[i / 64] |= 1 << (i % 64);
        }
        Some(Hud { cols, rows, bits })
    }

    /// One flag per sample, row by row.
    pub fn still(&self) -> Vec<bool> {
        (0..(self.cols * self.rows) as usize).map(|i| self.bits[i / 64] >> (i % 64) & 1 == 1).collect()
    }
}
/// A shooter's crop stays this close to the middle (a part of the crop's width either side).
const CROSSHAIR: f32 = 0.15;
/// Another face takes over from the one followed only when it scores this much more: two people
/// of about the same size never make the crop swing between them.
const SWITCH: f32 = 1.5;

/// How a kind of video is framed (`content/encoders.json`, `videoKinds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Follows where the picture changes most (Backsight's way before kinds existed).
    #[default]
    Action,
    /// Like `Action`, with the game's still overlay ([`Motion::without_hud`]) left out.
    Game,
    /// A shooter: near the middle, where the crosshair is ([`crosshair`]), overlay left out.
    Crosshair,
    /// Follows the main face ([`pick_face`]); the action when no face is found.
    Faces,
}

impl Mode {
    /// Whether the game's still overlay is left out of the action.
    pub fn hud(self) -> bool {
        matches!(self, Mode::Game | Mode::Crosshair)
    }
}

/// The left edges a shooter's crop may take: [`CROSSHAIR`] of its width either side of `centre`,
/// inside `range`.
pub fn crosshair(range: (u32, u32), centre: u32, crop_w: u32) -> (u32, u32) {
    let room = (CROSSHAIR * crop_w as f32) as u32;
    let (lo, hi) = (centre.saturating_sub(room).max(range.0), (centre + room).min(range.1));
    (lo.min(hi), hi)
}

/// The webcam's box, in parts of the picture from its top-left corner (0 to 1), so one box fits
/// every recording size of a game. Untrusted (the window, the jobs file): [`Facecam::pixels`]
/// checks it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Facecam {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// A part of a frame in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    /// Whether `other`'s centre is inside this part.
    pub fn contains_centre(&self, other: Rect) -> bool {
        let (x, y) = (other.x + other.w / 2, other.y + other.h / 2);
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }
}

impl Facecam {
    /// The box in a `width`×`height` frame: even (4:2:0 chroma), inside it, at least 16 pixels each
    /// way. `None` for a box that isn't one (NaN, outside, too small).
    pub fn pixels(&self, width: u32, height: u32) -> Option<Rect> {
        let side = |at: f64, len: f64, of: u32| {
            let (a, b) = (at.clamp(0.0, 1.0), (at + len).clamp(0.0, 1.0));
            let (a, b) = ((a * f64::from(of)) as u32 & !1, (b * f64::from(of)) as u32 & !1);
            (b >= a + 16).then(|| (a, b - a))
        };
        if ![self.x, self.y, self.w, self.h].iter().all(|v| v.is_finite()) {
            return None;
        }
        let ((x, w), (y, h)) = (side(self.x, self.w, width)?, side(self.y, self.h, height)?);
        Some(Rect { x, y, w, h })
    }
}

/// How a short is made from a frame: the game's part (its `x` is the centred place, the path
/// moves it sideways within `x_range`) and, stacked, the webcam's part above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub game: Rect,
    pub game_to: Rect,
    /// The webcam's part of the frame (taken in whole) and where it goes.
    pub cam: Option<(Rect, Rect)>,
    /// The game part's left edge stays in `x_range.0..=x_range.1`: beside the webcam when stacked.
    pub x_range: (u32, u32),
}

/// The left edges a `w`-wide part of a `width` frame can take without the webcam `cam` in it, when
/// its rows `y..y + h` meet the webcam's: the wider side of the webcam that fits it; else anywhere.
fn beside(width: u32, (y, w, h): (u32, u32, u32), cam: Rect) -> (u32, u32) {
    let anywhere = (0, even(width - w));
    if cam.y >= y + h || cam.y + cam.h <= y {
        return anywhere;
    }
    let (left, right) = (cam.x, width.saturating_sub(cam.x + cam.w));
    match (left >= w, right >= w) {
        (true, true) if left >= right => (0, even(left - w)),
        (_, true) => ((cam.x + cam.w + 1) & !1, even(width - w)),
        (true, false) => (0, even(left - w)),
        (false, false) => anywhere,
    }
}

fn even(v: u32) -> u32 {
    v & !1
}

/// The layout of a `out`-sized short of a `width`×`height` frame in `shape`. A tall short with a
/// webcam box is stacked: the whole box scaled to the short's width on top (at most [`TOP_MOST`]
/// rows: a box taller than that takes in more of the picture at its sides instead of being cut;
/// only when even the frame's whole width isn't enough is the top taller, up to half the short),
/// the game below in the shape that is left, kept beside the webcam when there is room. Square and
/// 4:5 shorts are too short to stack: they are one crop, as without a box. `None` when the frame is
/// too small.
pub fn layout(width: u32, height: u32, out: (u32, u32), shape: Aspect, cam: Option<Rect>) -> Option<Layout> {
    let one = |c: crate::vertical::VerticalCrop| Layout {
        game: Rect { x: c.x, y: c.y, w: c.width, h: c.height },
        game_to: Rect { x: 0, y: 0, w: out.0, h: out.1 },
        cam: None,
        x_range: (0, even(width - c.width)),
    };
    let plain = vertical_crop(width, height, shape).map(one);
    let Some(cam) = cam.filter(|_| shape == Aspect::TALL) else { return plain };
    let (ow, oh) = out;
    let natural = even((u64::from(ow) * u64::from(cam.h) / u64::from(cam.w)) as u32);
    let (from, top) = if natural <= TOP_MOST {
        (cam, natural.max(2))
    } else {
        let need = even((u64::from(cam.h) * u64::from(ow)).div_ceil(u64::from(TOP_MOST)) as u32 + 1);
        if need <= width {
            let x = (cam.x + cam.w / 2).saturating_sub(need / 2).min(width - need);
            (Rect { x: even(x), w: need, ..cam }, TOP_MOST)
        } else {
            let w = even(width);
            (Rect { x: 0, w, ..cam }, even((u64::from(ow) * u64::from(cam.h) / u64::from(w)) as u32))
        }
    };
    let rest = oh.saturating_sub(top);
    if rest < oh / 2 {
        return plain; // a box this tall leaves too little room for the game
    }
    // The game's part in the shape of what is left (ow × rest): as tall as the frame, or as wide.
    let (mut gw, mut gh) = (even((u64::from(height) * u64::from(ow) / u64::from(rest)) as u32), even(height));
    if gw > width {
        (gw, gh) = (even(width), even((u64::from(width) * u64::from(rest) / u64::from(ow)) as u32));
    }
    if gh < 64 {
        return plain;
    }
    let y = even((height - gh) / 2);
    let x_range = beside(width, (y, gw, gh), cam);
    Some(Layout {
        game: Rect { x: even((width - gw) / 2).clamp(x_range.0, x_range.1), y, w: gw, h: gh },
        game_to: Rect { x: 0, y: top, w: ow, h: rest },
        cam: Some((from, Rect { x: 0, y: 0, w: ow, h: top })),
        x_range,
    })
}

/// Where a pixel's luma is in its plane: `step` bytes from one pixel to the next, `offset` bytes
/// into the pixel (packed 4:2:2 such as UYVY has its Y second), two bytes (little-endian) when
/// `wide`, shifted right by `shift` to 8 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Luma {
    pub step: usize,
    pub offset: usize,
    pub wide: bool,
    pub shift: u32,
}

impl Luma {
    /// One byte per pixel (yuv420p, NV12).
    pub const PLAIN: Luma = Luma { step: 1, offset: 0, wide: false, shift: 0 };

    /// The 8-bit luma of pixel `x` of the row starting at byte `row`; 0 outside `luma`.
    fn read(self, luma: &[u8], row: usize, x: usize) -> u8 {
        let o = row + x * self.step + self.offset;
        match self.wide {
            false => luma.get(o).copied(),
            true => luma.get(o..o + 2).map(|b| (u16::from_le_bytes([b[0], b[1]]) >> self.shift) as u8),
        }
        .unwrap_or(0)
    }
}

/// A `width`×`height` frame's luma as one byte per pixel, at most `most_h` rows tall (every
/// `n`th pixel each way), into `out` (reused). Returns its size and `n`: what faces are looked for in.
pub fn gray(
    luma: &[u8],
    stride: usize,
    at: Luma,
    (width, height): (u32, u32),
    most_h: u32,
    out: &mut Vec<u8>,
) -> (u32, u32, u32) {
    let n = height.div_ceil(most_h.max(1)).max(1);
    // Packed rows, any width (odd ones too): what SoftwareBitmap reads (platform-notes.md).
    let (w, h) = (width / n, height / n);
    out.clear();
    for y in 0..h {
        let row = (y * n) as usize * stride;
        out.extend((0..w).map(|x| at.read(luma, row, (x * n) as usize)));
    }
    (w, h, n)
}

/// Measures where a picture changes: luma samples on a [`GRID`], compared with the frame 100 ms
/// before, counted per column. Its buffers are made once, so measuring a frame allocates nothing.
pub struct Motion {
    step: (u32, u32),
    cols: usize,
    rows: usize,
    prev: Vec<u8>,
    seen: bool,
    /// Frames were skipped since `prev`: the next one only tells whether the shot changed.
    gap: bool,
    cut: bool,
    /// The share of the picture that changed in the last frame measured (0 to 1).
    share: f32,
    mix: [u32; 16],
    prev_mix: [u32; 16],
    /// Samples inside the webcam box, which never count.
    skip: Vec<bool>,
    changed: Vec<u32>,
    counted: Vec<u32>,
    /// Which samples changed in the last frame, one bit each (left out ones never do).
    now: Vec<u64>,
    /// The last frame said where the action is (it wasn't the first, after a gap, or a cut).
    measured: bool,
    /// `now` of every step [`Motion::keep`] was told of, and those steps, once [`Motion::record`]
    /// is on: what [`Motion::without_hud`] reads.
    records: Vec<u64>,
    record_steps: Vec<usize>,
    recording: bool,
    window: usize,
    crop_w: u32,
    max_x: u32,
    /// The game's overlay from earlier shorts, left out with what this one learns.
    known: Option<Hud>,
}

impl Motion {
    /// For `width`×`height` frames cropped `crop_w` wide, leaving out `exclude` (the webcam).
    pub fn new(width: u32, height: u32, crop_w: u32, exclude: Option<Rect>) -> Self {
        let step = (width.div_ceil(GRID.0).max(1), height.div_ceil(GRID.1).max(1));
        let (cols, rows) = ((width / step.0).max(1) as usize, (height / step.1).max(1) as usize);
        let at = |c: usize, r: usize| (c as u32 * step.0 + step.0 / 2, r as u32 * step.1 + step.1 / 2);
        let inside = |(x, y): (u32, u32)| {
            exclude.is_some_and(|e| (e.x..e.x + e.w).contains(&x) && (e.y..e.y + e.h).contains(&y))
        };
        let skip: Vec<bool> = (0..rows * cols).map(|i| inside(at(i % cols, i / cols))).collect();
        let counted = (0..cols).map(|c| (0..rows).filter(|r| !skip[r * cols + c]).count() as u32).collect();
        let window = ((crop_w as f32 / step.0 as f32).round() as usize).clamp(1, cols);
        Motion {
            step,
            cols,
            rows,
            prev: vec![0; rows * cols],
            seen: false,
            gap: false,
            cut: false,
            share: 0.0,
            mix: [0; 16],
            prev_mix: [0; 16],
            skip,
            changed: vec![0; cols],
            counted,
            now: vec![0; (rows * cols).div_ceil(64)],
            measured: false,
            records: Vec::new(),
            record_steps: Vec::new(),
            recording: false,
            window,
            crop_w,
            max_x: width.saturating_sub(crop_w),
            known: None,
        }
    }

    /// Frames were skipped: the next one is compared with the last only to find a new shot.
    pub fn restart(&mut self) {
        self.gap = true;
    }

    /// Whether the last frame measured starts a new shot (a cut).
    pub fn cut(&self) -> bool {
        self.cut
    }

    /// The share of the picture that changed since the frame before (0 to 1).
    pub fn share(&self) -> f32 {
        self.share
    }

    /// Keeps what changed at each step from now on, for about `steps` steps (room made once), so
    /// the game's overlay can be left out at the end ([`Motion::without_hud`]).
    pub fn record(&mut self, steps: usize) {
        self.recording = true;
        self.records.reserve(steps * self.now.len());
        self.record_steps.reserve(steps);
    }

    /// The last frame measured was step `step` of the targets: kept when recording and it
    /// said where the action is.
    pub fn keep(&mut self, step: usize) {
        if self.recording && self.measured {
            self.records.extend_from_slice(&self.now);
            self.record_steps.push(step);
        }
    }

    /// Whether the last frame was compared with the one just before it (not the first, after a gap
    /// or a cut): only then does [`Motion::moving`] say anything.
    pub fn measured(&self) -> bool {
        self.measured
    }

    /// The share of the samples inside `r` (frame pixels) that changed in the last frame; 0 when it
    /// wasn't [`Motion::measured`].
    pub fn moving(&self, r: Rect) -> f32 {
        let cols = (r.x / self.step.0) as usize..((r.x + r.w).div_ceil(self.step.0) as usize).min(self.cols);
        let rows = (r.y / self.step.1) as usize..((r.y + r.h).div_ceil(self.step.1) as usize).min(self.rows);
        let (mut on, mut n) = (0, 0);
        for row in rows {
            for c in cols.clone() {
                let i = row * self.cols + c;
                n += 1;
                on += (self.now[i / 64] >> (i % 64) & 1) as u32;
            }
        }
        if n == 0 { 0.0 } else { on as f32 / n as f32 }
    }

    /// The samples that are the game's still overlay: the same in [`HUD_STILL`] of the steps kept
    /// where most of the picture changed ([`BUSY`]), when there are [`HUD_STEPS`] such steps.
    /// Empty when there is none (a talking video, a still game).
    // shortcut: a third-person character standing still while the camera turns counts as overlay
    // too (harmless: the change around it is everywhere, so the crop stays put); keep the mask to
    // the frame's edges if a still character ever needs to be followed.
    fn learned(&self) -> Vec<bool> {
        let words = self.now.len();
        let n_all = self.counted.iter().sum::<u32>().max(1);
        let mut still = vec![0usize; self.rows * self.cols];
        let mut busy = 0;
        for rec in self.records.chunks_exact(words) {
            let on: u32 = rec.iter().map(|w| w.count_ones()).sum();
            if (on as f32) < BUSY * n_all as f32 {
                continue;
            }
            busy += 1;
            for (i, s) in still.iter_mut().enumerate() {
                *s += usize::from(rec[i / 64] >> (i % 64) & 1 == 0);
            }
        }
        if busy < HUD_STEPS {
            return Vec::new();
        }
        let hud: Vec<bool> =
            still.iter().zip(&self.skip).map(|(&s, &skip)| !skip && s as f32 >= HUD_STILL * busy as f32).collect();
        if hud.contains(&true) { hud } else { Vec::new() }
    }

    /// The game's overlay from earlier shorts (ADR 0022), left out from the first step on, also
    /// when this short has too few busy steps to learn it. A map of another grid is ignored:
    /// `false` then, so nothing says it was used.
    pub fn know_hud(&mut self, hud: Hud) -> bool {
        let fits = (hud.cols as usize, hud.rows as usize) == (self.cols, self.rows);
        if fits {
            self.known = Some(hud);
        }
        fits
    }

    /// What this short learned of the overlay ([`Motion::learned`]), to merge into the game's map.
    pub fn learned_hud(&self) -> Option<Hud> {
        Hud::new(self.cols as u32, self.rows as u32, &self.learned())
    }

    /// The overlay left out: what this short learned and what is known from earlier shorts.
    fn hud(&self) -> Vec<bool> {
        let mut hud = self.learned();
        if let Some(known) = self.known {
            hud.resize(self.rows * self.cols, false);
            for ((h, k), skip) in hud.iter_mut().zip(known.still()).zip(&self.skip) {
                *h = (*h || k) && !skip;
            }
        }
        if hud.contains(&true) { hud } else { Vec::new() }
    }

    /// Measures the kept steps again with the game's still overlay ([`Motion::hud`]) left out, into
    /// `targets`. In a game whose whole world moves with the camera, the overlay was the only part
    /// that stood still, so the crop chased the side away from it; without it the change is
    /// everywhere and the crop stays put. Returns how many samples were left out.
    pub fn without_hud(&self, targets: &mut [Option<f32>]) -> usize {
        let hud = self.hud();
        if hud.is_empty() {
            return 0;
        }
        let out = |i: usize| self.skip[i] || hud[i];
        let counted: Vec<u32> =
            (0..self.cols).map(|c| (0..self.rows).filter(|r| !out(r * self.cols + c)).count() as u32).collect();
        let mut changed = vec![0u32; self.cols];
        for (rec, &step) in self.records.chunks_exact(self.now.len()).zip(&self.record_steps) {
            changed.fill(0);
            for i in (0..self.rows * self.cols).filter(|&i| !out(i) && rec[i / 64] >> (i % 64) & 1 == 1) {
                changed[i % self.cols] += 1;
            }
            if let Some(t) = targets.get_mut(step) {
                *t = self.target_of(&changed, &counted);
            }
        }
        hud.iter().filter(|&&h| h).count()
    }

    /// One frame's luma: rows of `stride` bytes laid out as `at` says. Returns where the crop's left
    /// edge would centre the change since the last frame measured, when the change is in one place;
    /// `None` for a still picture, a change everywhere, or the first frame.
    pub fn sample(&mut self, luma: &[u8], stride: usize, at: Luma) -> Option<f32> {
        self.changed.fill(0);
        self.now.fill(0);
        self.measured = false;
        self.prev_mix = std::mem::take(&mut self.mix);
        for r in 0..self.rows {
            let row = (r as u32 * self.step.1 + self.step.1 / 2) as usize * stride;
            for c in 0..self.cols {
                let v = at.read(luma, row, (c as u32 * self.step.0 + self.step.0 / 2) as usize);
                let i = r * self.cols + c;
                if !self.skip[i] {
                    self.mix[v as usize / 16] += 1;
                }
                if self.seen && !self.skip[i] && v.abs_diff(self.prev[i]) > CHANGE {
                    self.changed[c] += 1;
                    self.now[i / 64] |= 1 << (i % 64);
                }
                self.prev[i] = v;
            }
        }
        let (seen, gap) = (std::mem::replace(&mut self.seen, true), std::mem::take(&mut self.gap));
        let (all, all_n) = (self.changed.iter().sum::<u32>(), self.counted.iter().sum::<u32>().max(1));
        let moved: u32 = self.mix.iter().zip(&self.prev_mix).map(|(a, b)| a.abs_diff(*b)).sum();
        self.share = if seen { all as f32 / all_n as f32 } else { 0.0 };
        self.cut = seen && all as f32 / all_n as f32 > CUT_CHANGED && moved as f32 / (2 * all_n) as f32 > CUT_MIX;
        if !seen || gap || self.cut {
            // Compared with a frame from before a gap or another shot: no movement to tell of.
            self.now.fill(0);
            return None;
        }
        self.measured = true;
        self.target_of(&self.changed, &self.counted)
    }

    /// The crop's left edge for these column counts (`changed` of `counted` samples per column).
    fn target_of(&self, changed: &[u32], counted: &[u32]) -> Option<f32> {
        let w = self.window;
        let (mut sum, mut n) = (changed[..w].iter().sum::<u32>(), counted[..w].iter().sum::<u32>());
        let (mut best, mut best_sum, mut best_n) = (0, sum, n);
        for start in 1..=self.cols - w {
            sum = sum + changed[start + w - 1] - changed[start - 1];
            n = n + counted[start + w - 1] - counted[start - 1];
            if sum > best_sum {
                (best, best_sum, best_n) = (start, sum, n);
            }
        }
        let (all, all_n) = (changed.iter().sum::<u32>(), counted.iter().sum::<u32>());
        // At least 3 samples and 0.2 % of the window: a few noisy samples are not action.
        if best_sum < 3.max(best_n / 500) || best_n == 0 {
            return None;
        }
        if (best_sum as f32 / best_n as f32) < CONCENTRATED * (all as f32 / all_n.max(1) as f32) {
            return None;
        }
        let weighted: f32 = (best..best + w).map(|c| (c as f32 + 0.5) * changed[c] as f32).sum();
        let centre = weighted / best_sum as f32 * self.step.0 as f32;
        Some((centre - self.crop_w as f32 / 2.0).clamp(0.0, self.max_x as f32))
    }
}

/// The crop's left edge at each step, from the targets measured at each step (`None`: nothing to
/// follow there) and the steps where a new shot starts (`cuts`). At a cut the crop jumps to the new
/// shot's action (a jump at a cut can't be seen; a glide after it would be); a shot shorter than
/// [`SHORT_SHOT`] keeps one place. Inside a longer shot a still part keeps the last place (the
/// start takes the first); targets are averaged over ±1 s; the crop only sets off when the action
/// is further than [`DEAD_ZONE`] from its centre, eases towards it at most [`MAX_SPEED`], and the
/// glide is averaged again so it never jerks. Nothing to follow anywhere: `centre`. A `width` frame
/// cropped `crop_w` wide, the left edge kept in `range` (beside a webcam, [`Layout::x_range`]).
pub fn path(
    targets: &[Option<f32>],
    cuts: &[usize],
    width: u32,
    crop_w: u32,
    range: (u32, u32),
    centre: u32,
) -> Vec<f32> {
    let (lo, hi) = (range.0 as f32, range.1 as f32);
    let Some(first) = targets.iter().flatten().next() else { return vec![centre as f32; targets.len()] };
    let mut ends: Vec<usize> = cuts.iter().copied().filter(|&c| c > 0 && c < targets.len()).collect();
    ends.sort_unstable();
    ends.dedup();
    ends.push(targets.len());
    let (mut out, mut from, mut last) = (Vec::with_capacity(targets.len()), 0, first.clamp(lo, hi));
    for to in ends {
        let shot = &targets[from..to];
        // A shot with nothing to follow stays where the last one ended.
        let Some(first) = shot.iter().flatten().next() else {
            out.resize(to, last);
            from = to;
            continue;
        };
        let mut held = Vec::with_capacity(shot.len());
        let mut at = first.clamp(lo, hi);
        for t in shot {
            at = t.map_or(at, |t| t.clamp(lo, hi));
            held.push(at);
        }
        let placed = if shot.len() < SHORT_SHOT {
            vec![held.iter().sum::<f32>() / held.len() as f32; held.len()]
        } else {
            glide(&held, width, crop_w)
        };
        last = *placed.last().expect("a shot has steps");
        out.extend(placed.into_iter().map(|x| x.clamp(lo, hi)));
        from = to;
    }
    out
}

/// One shot's crop: the held targets averaged, followed past the dead zone at most at the
/// fastest glide, and smoothed.
fn glide(held: &[f32], width: u32, crop_w: u32) -> Vec<f32> {
    let aimed = average(held, TARGET_AVERAGE);
    let (dead, fastest) = (DEAD_ZONE * crop_w as f32, MAX_SPEED * width as f32 * STEP_US as f32 / 1e6);
    let (mut at, mut moving) = (aimed[0], false);
    let glide: Vec<f32> = aimed
        .iter()
        .map(|&aim| {
            let off = aim - at;
            moving = if moving { off.abs() > dead / 4.0 } else { off.abs() > dead };
            if moving {
                at += (off * 0.25).clamp(-fastest, fastest);
            }
            at
        })
        .collect();
    average(&glide, GLIDE_AVERAGE)
}

/// Each value averaged with up to `k` on either side (fewer at the ends).
fn average(v: &[f32], k: usize) -> Vec<f32> {
    (0..v.len())
        .map(|i| {
            let part = &v[i.saturating_sub(k)..(i + k + 1).min(v.len())];
            part.iter().sum::<f32>() / part.len() as f32
        })
        .collect()
}

/// The face to follow among `faces` (frame pixels): the biggest, counting up to double the more of
/// it moves (`moving`, 0 to 1: a face that talks and nods), so most often the one talking. The face
/// followed until now (`last`) keeps it unless another scores [`SWITCH`] times more.
pub fn pick_face(faces: &[Rect], moving: impl Fn(Rect) -> f32, last: Option<Rect>) -> Option<Rect> {
    let score = |f: Rect| (f.w as f32 * f.h as f32) * (1.0 + moving(f).clamp(0.0, 1.0));
    let best = faces.iter().copied().max_by(|a, b| score(*a).total_cmp(&score(*b)))?;
    // The same person: the face nearest the last one, its centre within the bigger one's width.
    let centre = |f: Rect| (f.x as f32 + f.w as f32 / 2.0, f.y as f32 + f.h as f32 / 2.0);
    let same = last.and_then(|l| {
        let (lx, ly) = centre(l);
        let off = |f: Rect| (centre(f).0 - lx).hypot(centre(f).1 - ly);
        faces.iter().copied().filter(|&f| off(f) <= l.w.max(f.w) as f32).min_by(|a, b| off(*a).total_cmp(&off(*b)))
    });
    match same {
        Some(s) if score(best) < SWITCH * score(s) => Some(s),
        _ => Some(best),
    }
}

/// A face box the detector found in the [`gray`] picture read at every `n`th pixel, in the pixels
/// of the `size` frame, held inside it; `None` when it starts outside.
pub fn face_in_frame((x, y, w, h): (u32, u32, u32, u32), n: u32, size: (u32, u32)) -> Option<Rect> {
    let (x, y) = (x.saturating_mul(n), y.saturating_mul(n));
    (x < size.0 && y < size.1).then(|| Rect {
        x,
        y,
        w: w.saturating_mul(n).min(size.0 - x),
        h: h.saturating_mul(n).min(size.1 - y),
    })
}

/// The crop's left edge that centres `face` in a `crop_w` crop of a `width` frame.
pub fn face_target(face: Rect, width: u32, crop_w: u32) -> f32 {
    (face.x as f32 + face.w as f32 / 2.0 - crop_w as f32 / 2.0).clamp(0.0, width.saturating_sub(crop_w) as f32)
}

/// Each step's target in a faces video: from a look that found a face (`looks`: the step looked at
/// and the place the face puts the crop, `None` for no face), that place until the next look; from
/// a look that found none, and before the first, the action's target (`action`). So when the camera
/// turns away from the person, the crop goes back to following the action at the next look.
pub fn with_faces(action: &[Option<f32>], looks: &[(usize, Option<f32>)]) -> Vec<Option<f32>> {
    let mut held = None;
    let mut next = looks.iter().peekable();
    (0..action.len())
        .map(|i| {
            while let Some(&&(step, place)) = next.peek()
                && step <= i
            {
                held = place;
                next.next();
            }
            held.or(action[i])
        })
        .collect()
}

/// A short's crop as measured: its left edge per [`STEP_US`] ([`path`]) and when new shots start
/// (µs into the short, in order).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Follow {
    pub xs: Vec<f32>,
    pub cuts_us: Vec<i64>,
    /// The game's still overlay this short learned, when it learned one.
    pub hud: Option<Hud>,
    /// The game's map from earlier shorts fitted this video and was used.
    pub knew_hud: bool,
}

/// The crop's left edge (even) `rel_us` into the short, between the path's steps; `None` without
/// a path. Up to a cut the old shot's place holds, so the crop jumps at the cut's frame instead
/// of sliding into the new place over the step before it.
pub fn x_at(follow: &Follow, rel_us: i64) -> Option<u32> {
    let path = &follow.xs;
    let last = path.len().checked_sub(1)?;
    let rel = rel_us.max(0);
    let at = (rel as f64 / STEP_US as f64).min(last as f64);
    let (i, part) = (at.floor() as usize, at.fract() as f32);
    let cut = follow.cuts_us.iter().map(|&c| (c, (c / STEP_US) as usize)).find(|&(c, _)| c > rel);
    let x = match cut {
        Some((_, step)) if step <= i + 1 => path[step.saturating_sub(1).min(last)],
        _ => path[i] + (path[(i + 1).min(last)] - path[i]) * part,
    };
    Some(even(x.round().max(0.0) as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 640;
    const H: u32 = 360;

    /// A dark 640×360 luma frame with a bright 40×40 block at `x` (and one at `cam` that flickers).
    fn frame(block_x: Option<u32>, cam: Option<(Rect, bool)>) -> Vec<u8> {
        let mut f = vec![20u8; (W * H) as usize];
        let mut fill = |r: Rect, v: u8| {
            for y in r.y..r.y + r.h {
                f[(y * W + r.x) as usize..(y * W + r.x + r.w) as usize].fill(v);
            }
        };
        if let Some((c, on)) = cam {
            fill(c, if on { 230 } else { 60 });
        }
        if let Some(x) = block_x {
            fill(Rect { x, y: 200, w: 40, h: 40 }, 235);
        }
        f
    }

    /// The tall crop of a 640×360 frame is 198 wide.
    fn crop_w() -> u32 {
        vertical_crop(W, H, Aspect::TALL).unwrap().width
    }

    /// Steps of frames 100 ms apart through `motion`.
    fn measure(motion: &mut Motion, frames: impl Iterator<Item = Vec<u8>>) -> Vec<Option<f32>> {
        frames.map(|f| motion.sample(&f, W as usize, Luma::PLAIN)).collect()
    }

    #[test]
    fn an_off_centre_moving_block_is_followed_smoothly() {
        let cw = crop_w();
        let mut m = Motion::new(W, H, cw, None);
        // 2 s still, then a block moving right from x = 420 to 540 over 3 s, then 5 s still.
        let block = |i: u32| match i {
            0..20 => 420,
            20..50 => 420 + (i - 20) * 4,
            _ => 540,
        };
        let targets = measure(&mut m, (0..100).map(|i| frame(Some(block(i)), None)));
        assert!(targets[..20].iter().all(Option::is_none), "a still picture says nothing");
        assert!(targets[21..51].iter().all(Option::is_some), "the moving block is seen");
        let p = path(&targets, &[], W, cw, (0, W - cw), (W - cw) / 2);
        assert_eq!(p.len(), 100);
        let centre = (W - cw) as f32 / 2.0;
        // It starts where the action first is, not at the centre, and keeps the block in the crop.
        assert!(p[0] > centre + 100.0, "starts on the action: {}", p[0]);
        for (i, &x) in p.iter().enumerate().skip(25) {
            let b = block(i as u32) as f32;
            assert!(x <= b && b + 40.0 <= x + cw as f32, "step {i}: the block ({b}) is inside the crop at {x}");
        }
        let fastest = MAX_SPEED * W as f32 / 10.0;
        let speeds: Vec<f32> = p.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(speeds.iter().all(|s| s.abs() <= fastest + 0.01), "never faster than the limit: {speeds:?}");
        // Smooth: the speed itself never jumps.
        assert!(speeds.windows(2).all(|w| (w[1] - w[0]).abs() <= fastest / 2.0), "glides: {speeds:?}");
        assert!(p[99] <= (W - cw) as f32 && p[99] > 540.0 + 40.0 - cw as f32);
    }

    #[test]
    fn a_still_or_everywhere_changing_picture_stays_centred() {
        let cw = crop_w();
        let mut m = Motion::new(W, H, cw, None);
        let still = measure(&mut m, (0..30).map(|_| frame(Some(100), None)));
        assert!(still.iter().all(Option::is_none));
        assert!(
            path(&still, &[], W, cw, (0, W - cw), (W - cw) / 2).iter().all(|&x| x == (W - cw) as f32 / 2.0),
            "nothing moves: centred"
        );
        // The whole picture changing (a camera turning): no preference.
        let mut m = Motion::new(W, H, cw, None);
        let flashing = measure(&mut m, (0..10).map(|i| vec![if i % 2 == 0 { 20 } else { 200 }; (W * H) as usize]));
        assert!(flashing.iter().all(Option::is_none), "{flashing:?}");
        assert!(path(&[], &[], W, cw, (0, W - cw), (W - cw) / 2).is_empty());
    }

    #[test]
    fn a_cut_jumps_to_the_new_shot_and_a_short_shot_keeps_still() {
        let cw = crop_w();
        let (left, right) = (Some(60.0), Some(400.0));
        let mut targets = vec![left; 30];
        targets.extend(vec![right; 30]);
        let p = path(&targets, &[30], W, cw, (0, W - cw), (W - cw) / 2);
        assert!((p[29] - 60.0).abs() < 1.0 && (p[30] - 400.0).abs() < 1.0, "jumps at the cut: {} {}", p[29], p[30]);
        // Restless action in a 1.5 s shot: one place, the shot's average.
        let mut targets = vec![left; 30];
        targets.extend((0..15).map(|i| Some(if i % 2 == 0 { 300.0 } else { 420.0 })));
        targets.extend(vec![left; 30]);
        let p = path(&targets, &[30, 45], W, cw, (0, W - cw), (W - cw) / 2);
        assert!(p[30..45].iter().all(|&x| (x - p[30]).abs() < 0.01), "still: {:?}", &p[30..45]);
        // Action jumping across in a 1.5 s shot: still, at the average; in a 2 s shot it is followed.
        let jump = |steps: usize| {
            let mut t = vec![left; 30];
            t.extend((0..steps).map(|i| Some(if i < steps / 2 { 60.0 } else { 400.0 })));
            t.extend(vec![left; 30]);
            path(&t, &[30, 30 + steps], W, cw, (0, W - cw), (W - cw) / 2)
        };
        let p = jump(14);
        assert!(p[30..44].iter().all(|&x| (x - 230.0).abs() < 0.01), "{:?}", &p[30..44]);
        let p = jump(SHORT_SHOT);
        assert!(p[49] - p[30] > 100.0, "followed: {:?}", &p[30..50]);
        // A shot with nothing to follow stays where the last ended.
        let mut targets = vec![left; 30];
        targets.extend(vec![None; 30]);
        let p = path(&targets, &[30], W, cw, (0, W - cw), (W - cw) / 2);
        assert!(p[30..].iter().all(|&x| (x - p[29]).abs() < 0.01));
        // Cuts at the start or past the end are no cuts.
        let one = |cuts: &[usize]| path(&targets, cuts, W, cw, (0, W - cw), (W - cw) / 2);
        assert_eq!(one(&[0, 60, 99]), one(&[]));
    }

    #[test]
    fn a_new_shot_is_a_cut_but_a_turning_camera_is_not() {
        let textured = |shift: u32| -> Vec<u8> {
            (0..W * H).map(|i| (((i % W + shift) * 7 + (i / W) * 13) % 200 + 20) as u8).collect()
        };
        let mut m = Motion::new(W, H, crop_w(), None);
        m.sample(&textured(0), W as usize, Luma::PLAIN);
        m.sample(&textured(50), W as usize, Luma::PLAIN);
        assert!(!m.cut(), "everything moved, the same kind of picture: the camera turned");
        m.sample(&vec![235u8; (W * H) as usize], W as usize, Luma::PLAIN);
        assert!(m.cut(), "a different picture: a new shot");
        // Seen across skipped frames too, where nothing else is measured.
        m.restart();
        assert_eq!(m.sample(&textured(0), W as usize, Luma::PLAIN), None);
        assert!(m.cut());
        m.restart();
        assert_eq!(m.sample(&textured(10), W as usize, Luma::PLAIN), None, "after a gap: no target");
        assert!(!m.cut());
    }

    #[test]
    fn small_jitter_inside_the_dead_zone_never_moves_the_crop() {
        let cw = crop_w() as f32;
        let targets: Vec<_> = (0..50).map(|i| Some(200.0 + if i % 2 == 0 { 8.0 } else { -8.0 })).collect();
        let p = path(&targets, &[], W, cw as u32, (0, W - cw as u32), (W - cw as u32) / 2);
        assert!(p.iter().all(|&x| (x - p[0]).abs() < 1.0), "stays put: {p:?}");
        assert_eq!(average(&[1.0, 2.0, 3.0, 4.0, 5.0], 2), [2.0, 2.5, 3.0, 3.5, 4.0], "fewer at the ends");
        // Action jumping across the frame inside one shot: glided to at the fastest speed, no faster.
        let mut targets = vec![Some(0.0); 30];
        targets.extend(vec![Some(440.0); 30]);
        let p = path(&targets, &[], W, cw as u32, (0, W - cw as u32), (W - cw as u32) / 2);
        let fastest = MAX_SPEED * W as f32 / 10.0;
        assert!(p.windows(2).all(|w| (w[1] - w[0]).abs() <= fastest + 0.01), "{p:?}");
        // Across a 1920 frame the action moves faster than the limit (76.8 px a step): held to it.
        let mut wide = vec![Some(0.0); 30];
        wide.extend(vec![Some(1800.0); 30]);
        let p1920 = path(&wide, &[], 1920, 100, (0, 1820), 910);
        let fastest = MAX_SPEED * 1920.0 / 10.0;
        assert!(p1920.windows(2).all(|w| (w[1] - w[0]).abs() <= fastest + 0.01), "{p1920:?}");
        // Once moving it closes in to within a quarter of the dead zone (10 px), easing a quarter at a time.
        assert!((430.0..433.0).contains(&p[59]), "{p:?}");
        // A lasting move of 20 pixels, inside the dead zone (40 of a 198 crop): still put.
        let targets: Vec<_> = (0..50).map(|i| Some(if i < 25 { 200.0 } else { 220.0 })).collect();
        let p = path(&targets, &[], W, cw as u32, (0, W - cw as u32), (W - cw as u32) / 2);
        assert!(p.iter().all(|&x| (x - p[0]).abs() < 1.0), "stays put: {p:?}");
    }

    #[test]
    fn the_webcam_never_counts_as_action() {
        let cw = crop_w();
        let cam = Rect { x: 480, y: 10, w: 140, h: 100 };
        let mut m = Motion::new(W, H, cw, Some(cam));
        // The webcam flickers on the right; the block sits still on the left, then moves a little.
        let targets = measure(&mut m, (0..20).map(|i| frame(Some(60 + (i / 10) * 30), Some((cam, i % 2 == 0)))));
        assert!(targets[1..10].iter().all(Option::is_none), "the flickering webcam is left out: {targets:?}");
        assert!(targets[10].is_some_and(|x| x < 100.0), "the block's step is followed: {targets:?}");
    }

    #[test]
    fn ten_bit_luma_is_read_down_to_eight() {
        let cw = crop_w();
        let mut m = Motion::new(W, H, cw, None);
        let to16 = |f: Vec<u8>| f.into_iter().flat_map(|v| (u16::from(v) << 2).to_le_bytes()).collect::<Vec<u8>>();
        let t: Vec<_> = (0..3)
            .map(|i| {
                m.sample(
                    &to16(frame(Some(400 + i * 20), None)),
                    W as usize * 2,
                    Luma { step: 2, offset: 0, wide: true, shift: 2 },
                )
            })
            .collect();
        assert!(t[0].is_none() && t[1].is_some_and(|x| x > 250.0), "{t:?}");
        // Levels 16 and 48 (64 and 192 in 10 bits): read down, never up (which would make both 0).
        let mut m = Motion::new(W, H, cw, None);
        let at = Luma { step: 2, offset: 0, wide: true, shift: 2 };
        m.sample(&to16(lit(400, 16, 48)), W as usize * 2, at);
        assert!(m.sample(&to16(lit(420, 16, 48)), W as usize * 2, at).is_some());
    }

    #[test]
    fn packed_4_2_2_luma_is_read_at_its_offset() {
        // UYVY: U Y V Y, so Y is the second byte of every 2; the chroma here flickers, the luma moves.
        let cw = crop_w();
        let mut m = Motion::new(W, H, cw, None);
        let uyvy = |f: Vec<u8>, chroma: u8| f.into_iter().flat_map(|y| [chroma, y]).collect::<Vec<u8>>();
        let at = Luma { step: 2, offset: 1, wide: false, shift: 0 };
        let t: Vec<_> = (0..3u8)
            .map(|i| m.sample(&uyvy(frame(Some(400 + u32::from(i) * 20), None), i * 100), W as usize * 2, at))
            .collect();
        assert!(t[1].is_some_and(|x| x > 250.0), "the block, not the flickering chroma: {t:?}");
    }

    #[test]
    fn a_stacked_game_part_stays_beside_the_webcam() {
        let out = (1080, 1920);
        // The sheet's starting box, bottom-right, on 1080p: the centred game part would take in its left edge.
        let cam = Facecam { x: 0.7, y: 0.64, w: 0.28, h: 0.34 }.pixels(1920, 1080).unwrap();
        let l = layout(1920, 1080, out, Aspect::TALL, Some(cam)).unwrap();
        assert!((1920 - l.game.w) / 2 + l.game.w > cam.x, "centred it would overlap");
        assert!(l.x_range.1 + l.game.w <= cam.x, "kept left of it: {:?} {cam:?}", l.x_range);
        assert!((l.x_range.0..=l.x_range.1).contains(&l.game.x));
        // Following can't pull it in: targets on the webcam are held at the edge.
        let p = path(&[Some(1500.0); 20], &[], 1920, l.game.w, l.x_range, l.game.x);
        assert!(p.iter().all(|&x| x as u32 + l.game.w <= cam.x), "{p:?}");
        // A webcam in the middle with no room either side: anywhere, as before.
        let wide = Rect { x: 700, y: 300, w: 520, h: 300 };
        assert_eq!(layout(1920, 1080, out, Aspect::TALL, Some(wide)).unwrap().x_range.0, 0);
        // A webcam above the game's rows doesn't limit it (a 4:3 source cut top and bottom).
        assert_eq!(beside(1920, (100, 900, 800), Rect { x: 0, y: 0, w: 400, h: 90 }), (0, 1020));
    }

    #[test]
    fn x_between_steps_is_interpolated_and_even() {
        let p = Follow { xs: vec![100.0, 110.0, 130.0], cuts_us: vec![], hud: None, knew_hud: false };
        assert_eq!(x_at(&p, 0), Some(100));
        assert_eq!(x_at(&p, 50_000), Some(104), "halfway is 105, made even");
        assert_eq!(x_at(&p, 150_000), Some(120));
        assert_eq!(x_at(&p, 10_000_000), Some(130), "past the end: the last place");
        assert_eq!(x_at(&p, -5), Some(100));
        assert_eq!(x_at(&Follow::default(), 0), None);
        // A cut at 0.25 s (step 2): no slide over the step before, the jump at the cut's frame.
        let p = Follow { xs: vec![100.0, 100.0, 400.0, 400.0], cuts_us: vec![250_000], hud: None, knew_hud: false };
        for (rel, x) in [(100_000, 100), (199_000, 100), (240_000, 100), (250_000, 400), (290_000, 400), (350_000, 400)]
        {
            assert_eq!(x_at(&p, rel), Some(x), "{rel}");
        }
        let far = Follow { xs: vec![100.0, 110.0, 130.0, 400.0], cuts_us: vec![350_000], hud: None, knew_hud: false };
        assert_eq!(x_at(&far, 50_000), Some(104), "a cut steps away doesn't hold the place yet");
    }

    #[test]
    fn facecam_boxes_are_checked_and_even() {
        let b = |x, y, w, h| Facecam { x, y, w, h }.pixels(1920, 1080);
        assert_eq!(b(0.0, 0.0, 0.25, 0.25), Some(Rect { x: 0, y: 0, w: 480, h: 270 & !1 }));
        assert_eq!(b(0.8, 0.7, 0.5, 0.5), Some(Rect { x: 1536, y: 756, w: 384, h: 324 }), "cut at the edge");
        assert_eq!(b(f64::NAN, 0.0, 0.2, 0.2), None);
        assert_eq!(b(0.5, 0.5, 0.001, 0.2), None, "too thin");
        assert_eq!(b(1.2, 0.0, 0.2, 0.2), None, "outside");
        assert_eq!(b(0.1, 0.1, -0.1, 0.2), None);
    }

    #[test]
    fn layouts_come_out_exactly() {
        let out = (1080, 1920);
        let r = |x, y, w, h| Rect { x, y, w, h };
        let plain = layout(1920, 1080, out, Aspect::TALL, None).unwrap();
        assert_eq!((plain.game, plain.x_range), (r(662, 12, 594, 1056), (0, 1326)));
        // A tall box takes in more at its sides, held inside the frame; the game stays left of the box.
        let l = layout(1920, 1080, out, Aspect::TALL, Some(r(1600, 300, 300, 400))).unwrap();
        assert_eq!(l.cam, Some((r(1356, 300, 564, 400), r(0, 0, 1080, 768))));
        let mid = layout(1920, 1080, out, Aspect::TALL, Some(r(600, 300, 300, 400))).unwrap();
        assert_eq!(mid.cam.map(|c| c.0), Some(r(468, 300, 564, 400)), "widened around its centre");
        assert_eq!((l.game, l.game_to, l.x_range), (r(454, 0, 1012, 1080), r(0, 768, 1080, 1152), (0, 588)));
        // A frame too narrow for the box's width: the whole width, the top taller, the game as wide as the frame.
        let l = layout(640, 1080, out, Aspect::TALL, Some(r(100, 0, 100, 500))).unwrap();
        assert_eq!(l.cam, Some((r(0, 0, 640, 500), r(0, 0, 1080, 842))));
        assert_eq!((l.game, l.game_to), (r(0, 220, 640, 638), r(0, 842, 1080, 1078)));
        // The top at exactly half the short still stacks.
        let l = layout(640, 1080, out, Aspect::TALL, Some(r(100, 0, 100, 569))).unwrap();
        assert_eq!((l.game, l.game_to.h), (r(0, 256, 640, 568), 960));
        // A game part exactly 64 rows tall is still big enough.
        let l = layout(1920, 64, out, Aspect::TALL, Some(r(0, 0, 400, 20))).unwrap();
        assert_eq!((l.game, l.x_range, l.cam.map(|c| c.1.h)), (r(942, 0, 36, 64), (400, 1884), Some(54)));
    }

    #[test]
    fn beside_takes_the_wider_side_that_fits() {
        let r = |x, w| Rect { x, y: 200, w, h: 300 };
        let rows = (100, 600, 800);
        assert_eq!(beside(1920, rows, r(1300, 300)), (0, 700), "only the left fits");
        assert_eq!(beside(1920, rows, r(700, 300)), (1000, 1320), "both fit, the right is wider");
        assert_eq!(beside(1920, rows, r(921, 299)), (0, 320), "both fit, the left is wider");
        assert_eq!(beside(1920, rows, r(301, 300)), (602, 1320), "the right side starts even");
        assert_eq!(beside(1920, rows, Rect { x: 0, y: 10, w: 400, h: 80 }), (0, 1320), "a box above the rows");
        assert_eq!(beside(1920, rows, Rect { x: 0, y: 950, w: 400, h: 80 }), (0, 1320), "a box below the rows");
    }

    /// A 640×360 luma frame of `bg` with a 40×40 block of `v` at `x`.
    fn lit(x: u32, bg: u8, v: u8) -> Vec<u8> {
        let mut f = vec![bg; (W * H) as usize];
        for y in 200..240 {
            f[(y * W + x) as usize..(y * W + x + 40) as usize].fill(v);
        }
        f
    }

    #[test]
    fn targets_come_out_exactly() {
        let target = |from: u32, to: u32| {
            let mut m = Motion::new(W, H, crop_w(), None);
            m.sample(&lit(from, 20, 235), W as usize, Luma::PLAIN);
            m.sample(&lit(to, 20, 235), W as usize, Luma::PLAIN)
        };
        // The block's old and new places, centred: (120 + 140) / 2 + 10 less half the crop (99).
        assert_eq!(target(100, 120), Some(31.0));
        assert_eq!(target(500, 520), Some(431.0));
        // Two actions too far apart for one crop: the bigger, or the first of equals.
        let two = |left: u32, right_h: u32| {
            let mut m = Motion::new(W, H, crop_w(), None);
            let mut at = |l: u32, r: u32| {
                let mut f = lit(l, 20, 235);
                for y in 200..200 + right_h {
                    f[(y * W + r) as usize..(y * W + r + 40) as usize].fill(235);
                }
                m.sample(&f, W as usize, Luma::PLAIN)
            };
            at(left, 500);
            at(left + 20, 520)
        };
        assert_eq!(two(100, 40), Some(31.0), "the first of equals");
        assert_eq!(two(100, 20), Some(31.0), "the bigger");
        assert_eq!(two(0, 40), Some(0.0), "the first of equals, at the frame's edge");
        // A change of exactly 16 levels is noise; 17 is not.
        let mut m = Motion::new(W, H, crop_w(), None);
        let t: Vec<_> = [(400, 36), (420, 36), (440, 37)]
            .iter()
            .map(|&(x, v)| m.sample(&lit(x, 20, v), W as usize, Luma::PLAIN))
            .collect();
        assert_eq!((t[1], t[2].is_some()), (None, true), "{t:?}");
        // After skipped frames the first frame only says whether the shot changed; then it follows again.
        let mut m = Motion::new(W, H, crop_w(), None);
        m.sample(&lit(400, 20, 235), W as usize, Luma::PLAIN);
        m.restart();
        assert_eq!(m.sample(&lit(420, 20, 235), W as usize, Luma::PLAIN), None);
        assert!(m.sample(&lit(440, 20, 235), W as usize, Luma::PLAIN).is_some());
        // Three changed samples in a small frame are just enough, centred on their column.
        let mut m = Motion::new(64, 64, 8, None);
        let mut f = vec![20u8; 64 * 64];
        m.sample(&f, 64, Luma::PLAIN);
        for y in 10..13 {
            f[y * 64 + 30] = 200;
        }
        assert_eq!(m.sample(&f, 64, Luma::PLAIN), Some(26.5));
    }

    #[test]
    fn cuts_and_changes_everywhere_at_their_limits() {
        // Columns left of `k` at `a`, the rest at `b`.
        let split = |k: u32, a: u8, b: u8| (0..W * H).map(|i| if i % W < k { a } else { b }).collect::<Vec<u8>>();
        let pair = |one: Vec<u8>, two: Vec<u8>| {
            let mut m = Motion::new(W, H, crop_w(), None);
            m.sample(&one, W as usize, Luma::PLAIN);
            let t = m.sample(&two, W as usize, Luma::PLAIN);
            (t, m.cut())
        };
        assert!(!pair(vec![10; (W * H) as usize], split(384, 100, 10)).1, "exactly 60 % changed: no cut");
        assert_eq!(pair(split(448, 10, 100), split(448, 100, 10)), (None, false), "the mix moved exactly 0.4");
        assert_eq!(pair(split(320, 10, 100), split(320, 100, 10)), (None, false), "changed everywhere, same mix");
        let top = (0..W * H).map(|i| if i / W < 180 { 100 } else { 10 }).collect();
        assert_eq!(pair(vec![10; (W * H) as usize], top), (None, false), "the top half changed: everywhere across");
    }

    /// A game frame: the world's texture turned `shift` pixels, and a still overlay over the
    /// columns left of `hud` (a big map and buttons).
    fn game(shift: u32, hud: u32) -> Vec<u8> {
        (0..W * H)
            .map(|i| if i % W < hud { 90 } else { (((i % W + shift) * 7 + (i / W) * 13) % 200 + 20) as u8 })
            .collect()
    }

    #[test]
    fn a_games_still_overlay_is_left_out_of_the_action() {
        let cw = crop_w();
        let mut m = Motion::new(W, H, cw, None);
        m.record(30);
        let mut targets = Vec::new();
        for i in 0..30 {
            targets.push(m.sample(&game(i * 10, 256), W as usize, Luma::PLAIN));
            m.keep(i as usize);
        }
        // Without knowing the overlay, the turning world beside it looks like action on the right.
        assert!(targets[1..].iter().all(|t| t.is_some_and(|x| x > 256.0)), "{targets:?}");
        let left_out = m.without_hud(&mut targets);
        assert!(left_out > 0, "the overlay is found");
        assert!(targets.iter().all(Option::is_none), "the change is everywhere else: {targets:?}");
        let p = path(&targets, &[], W, cw, (0, W - cw), (W - cw) / 2);
        assert!(p.iter().all(|&x| x == ((W - cw) / 2) as f32), "centred, still: {p:?}");
    }

    #[test]
    fn a_games_overlay_from_earlier_shorts_is_left_out_from_the_first_step() {
        let cw = crop_w();
        // Learned in one short...
        let mut m = Motion::new(W, H, cw, None);
        m.record(30);
        for i in 0..30 {
            m.sample(&game(i * 10, 256), W as usize, Luma::PLAIN);
            m.keep(i as usize);
        }
        let hud = m.learned_hud().expect("learned");
        assert_eq!(Hud::new(hud.cols, hud.rows, &hud.still()), Some(hud), "reads back");
        // ...and known in the next, which has only 3 busy steps: too few to learn it again.
        let mut m = Motion::new(W, H, cw, None);
        assert!(m.know_hud(hud));
        m.record(4);
        let mut t = Vec::new();
        for i in 0..4 {
            t.push(m.sample(&game(i * 10, 256), W as usize, Luma::PLAIN));
            m.keep(i as usize);
        }
        assert!(t[1].is_some_and(|x| x > 256.0), "measured with the overlay first: {t:?}");
        assert!(m.without_hud(&mut t) > 0, "left out from what was known");
        assert!(t.iter().all(Option::is_none), "{t:?}");
        assert_eq!(m.learned_hud(), None, "nothing new learned");
        // A map of another grid is ignored.
        let mut other = Motion::new(W + 7, H, cw, None);
        assert!(!other.know_hud(hud), "not said to be used");
        assert!(other.known.is_none());
        assert_eq!(Hud::new(2, 2, &[false; 4]), None, "nothing still: no map");
        assert_eq!(Hud::new(2, 2, &[true; 3]), None);
        assert_eq!(Hud::new(1000, 1000, &vec![true; 1_000_000]), None, "bigger than the grid");
    }

    #[test]
    fn a_still_background_is_no_overlay() {
        // A talking video: a still room, someone moving on the right. Nothing is busy, nothing left out.
        let cw = crop_w();
        let mut m = Motion::new(W, H, cw, None);
        m.record(20);
        let mut targets = Vec::new();
        for i in 0..20 {
            targets.push(m.sample(&frame(Some(420 + (i % 2) * 20), None), W as usize, Luma::PLAIN));
            m.keep(i as usize);
        }
        let before = targets.clone();
        assert_eq!(m.without_hud(&mut targets), 0);
        assert_eq!(targets, before);
        // Too few busy steps say nothing either.
        let mut m = Motion::new(W, H, cw, None);
        m.record(4);
        let mut t = vec![None; 4];
        for i in 0..4 {
            m.sample(&game(i * 10, 256), W as usize, Luma::PLAIN);
            m.keep(i as usize);
        }
        assert_eq!(m.without_hud(&mut t), 0, "3 busy steps");
        // Not recording keeps nothing.
        let mut m = Motion::new(W, H, cw, None);
        for i in 0..10 {
            m.sample(&game(i * 10, 256), W as usize, Luma::PLAIN);
            m.keep(i as usize);
        }
        assert_eq!(m.without_hud(&mut [None; 10]), 0);
    }

    #[test]
    fn a_shooters_crop_stays_near_the_crosshair() {
        let cw = crop_w();
        let (range, centre) = ((0, W - cw), (W - cw) / 2);
        let near = crosshair(range, centre, cw);
        let room = (CROSSHAIR * cw as f32) as u32;
        assert_eq!(near, (centre - room, centre + room));
        // Action far to either side: the crop only leans towards it, and glides there.
        let mut targets = vec![Some(0.0); 30];
        targets.extend(vec![Some((W - cw) as f32); 30]);
        let p = path(&targets, &[], W, cw, near, centre);
        assert!(p.iter().all(|&x| (near.0 as f32..=near.1 as f32).contains(&x)), "{p:?}");
        let fastest = MAX_SPEED * W as f32 / 10.0;
        assert!(p.windows(2).all(|w| (w[1] - w[0]).abs() <= fastest + 0.01), "{p:?}");
        // Held inside the range it is given (a webcam beside it), even off the middle.
        assert_eq!(crosshair((0, 100), 90, cw), (90 - room, 100));
        assert_eq!(crosshair((300, 400), 300, cw), (300, 300 + room));
    }

    #[test]
    fn the_crop_is_inside_the_frame_whatever_the_targets() {
        // A fixed pseudo-random walk of targets, wild ones included, through every kind of range.
        let mut seed = 7u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f32 / (1u64 << 31) as f32
        };
        for (width, cw) in [(640, 198), (1920, 594), (3440, 810), (1080, 1080)] {
            let full = (0, width - cw);
            let centre = (width - cw) / 2;
            for range in [full, crosshair(full, centre, cw), (0, (width - cw) / 3)] {
                let targets: Vec<Option<f32>> = (0..300)
                    .map(|_| match next() {
                        r if r < 0.2 => None,
                        r if r < 0.25 => Some(-5000.0),
                        r if r < 0.3 => Some(1e7),
                        r => Some(r * width as f32),
                    })
                    .collect();
                let cuts: Vec<usize> = (0..5).map(|_| (next() * 300.0) as usize).collect();
                let p = path(&targets, &cuts, width, cw, range, centre.clamp(range.0, range.1));
                assert_eq!(p.len(), 300);
                for &x in &p {
                    assert!(x >= range.0 as f32 && x <= range.1 as f32, "{width}: {x} in {range:?}");
                    let at = x_at(&Follow { xs: vec![x], cuts_us: vec![], hud: None, knew_hud: false }, 0).unwrap();
                    assert!(at + cw <= width, "{width}: the crop at {at} is inside");
                }
            }
        }
    }

    #[test]
    fn the_biggest_most_moving_face_is_followed_without_swinging() {
        let r = |x, w| Rect { x, y: 100, w, h: w };
        let still = |_: Rect| 0.0;
        assert_eq!(pick_face(&[], still, None), None);
        assert_eq!(pick_face(&[r(100, 80), r(400, 120)], still, None), Some(r(400, 120)), "the biggest");
        // A smaller face that talks beats a bigger one that doesn't.
        let talks = |f: Rect| if f.x == 100 { 1.0 } else { 0.0 };
        assert_eq!(pick_face(&[r(100, 100), r(400, 120)], talks, None), Some(r(100, 100)));
        // Two about the same: the one followed keeps it, also when it moved a little.
        let last = Some(r(100, 100));
        assert_eq!(pick_face(&[r(110, 100), r(400, 110)], still, last), Some(r(110, 100)));
        // Much bigger (more than 1.5 times): it takes over.
        assert_eq!(pick_face(&[r(110, 100), r(400, 130)], still, last), Some(r(400, 130)));
        // The one followed is gone: the best of the others.
        assert_eq!(pick_face(&[r(400, 50), r(500, 60)], still, last), Some(r(500, 60)));
        // A face in the webcam box is the webcam's.
        let cam = Rect { x: 1400, y: 0, w: 400, h: 300 };
        assert!(cam.contains_centre(Rect { x: 1500, y: 50, w: 100, h: 100 }));
        assert!(!cam.contains_centre(Rect { x: 1300, y: 50, w: 100, h: 100 }), "centre at 1350: beside it");
        // Centred in the crop, inside the frame.
        assert_eq!(face_target(r(400, 120), 640, 198), 361.0);
        assert_eq!(face_target(r(0, 40), 640, 198), 0.0);
        assert_eq!(face_target(r(600, 40), 640, 198), 442.0);
    }

    #[test]
    fn a_faces_share_of_movement_is_measured_where_it_is() {
        let mut m = Motion::new(W, H, crop_w(), None);
        m.sample(&frame(None, None), W as usize, Luma::PLAIN);
        m.sample(&frame(Some(400), None), W as usize, Luma::PLAIN);
        assert_eq!(m.moving(Rect { x: 400, y: 200, w: 40, h: 40 }), 1.0, "the block lit up");
        assert_eq!(m.moving(Rect { x: 0, y: 0, w: 100, h: 100 }), 0.0);
        let half = m.moving(Rect { x: 380, y: 200, w: 80, h: 40 });
        assert!((0.4..0.6).contains(&half), "{half}");
        assert_eq!(m.moving(Rect { x: 700, y: 0, w: 10, h: 10 }), 0.0, "outside the frame");
    }

    #[test]
    fn movement_is_only_told_of_a_frame_compared_with_the_one_just_before() {
        let face = Rect { x: 400, y: 200, w: 40, h: 40 };
        let mut m = Motion::new(W, H, crop_w(), None);
        m.sample(&frame(None, None), W as usize, Luma::PLAIN);
        assert!(!m.measured(), "the first frame");
        // A burst starts after skipped frames: the block lit up since, but that is 1 s of change.
        m.restart();
        m.sample(&frame(Some(400), None), W as usize, Luma::PLAIN);
        assert!(!m.measured());
        assert_eq!(m.moving(face), 0.0, "nothing told across a gap");
        // The burst's next frame, 100 ms on: still, then lit again.
        m.sample(&frame(Some(400), None), W as usize, Luma::PLAIN);
        assert!(m.measured());
        assert_eq!(m.moving(face), 0.0, "still since the frame before");
        m.sample(&frame(None, None), W as usize, Luma::PLAIN);
        assert_eq!(m.moving(face), 1.0);
        // A new shot tells of no movement either.
        m.sample(&vec![235u8; (W * H) as usize], W as usize, Luma::PLAIN);
        assert!(m.cut() && !m.measured());
        assert_eq!(m.moving(face), 0.0);
    }

    #[test]
    fn a_face_holds_until_a_look_finds_none_then_the_action_leads() {
        let action: Vec<Option<f32>> = (0..10).map(|i| if i % 3 == 0 { None } else { Some(i as f32) }).collect();
        // A face at step 2, none from step 5 (the camera turned away), one again at 8.
        let mixed = with_faces(&action, &[(2, Some(100.0)), (5, None), (8, Some(200.0))]);
        assert_eq!(
            mixed,
            [
                None,
                Some(1.0),
                Some(100.0),
                Some(100.0),
                Some(100.0),
                Some(5.0),
                None,
                Some(7.0),
                Some(200.0),
                Some(200.0)
            ]
        );
        assert_eq!(with_faces(&action, &[]), action, "no look: the action throughout");
        assert_eq!(with_faces(&action, &[(1, None), (4, None)]), action, "no face found: the action");
        assert_eq!(with_faces(&action, &[(30, Some(5.0))]), action, "a look past the end changes nothing");
        assert!(with_faces(&[], &[(0, Some(1.0))]).is_empty());
    }

    #[test]
    fn a_found_face_is_scaled_back_into_the_frame() {
        // Found in a 640×360 picture read at every 3rd pixel of a 1920×1080 frame.
        assert_eq!(face_in_frame((100, 50, 20, 30), 3, (1920, 1080)), Some(Rect { x: 300, y: 150, w: 60, h: 90 }));
        assert_eq!(face_in_frame((630, 350, 20, 30), 3, (1920, 1080)), Some(Rect { x: 1890, y: 1050, w: 30, h: 30 }));
        assert_eq!(face_in_frame((640, 0, 5, 5), 3, (1920, 1080)), None, "starts outside");
        assert_eq!(face_in_frame((u32::MAX, 0, 5, 5), 3, (1920, 1080)), None);
        assert_eq!(face_in_frame((0, 0, u32::MAX, 5), 3, (1920, 1080)).map(|r| r.w), Some(1920));
    }

    #[test]
    fn faces_are_looked_for_in_a_small_gray_picture() {
        let mut out = Vec::new();
        let f = frame(Some(400), None);
        assert_eq!(gray(&f, W as usize, Luma::PLAIN, (W, H), 720, &mut out), (W, H, 1));
        assert_eq!(out, f, "small enough already: as it is");
        // 4K is read at every 3rd pixel each way: 1280×720.
        let big = vec![50u8; 3840 * 2160];
        assert_eq!(gray(&big, 3840, Luma::PLAIN, (3840, 2160), 720, &mut out), (1280, 720, 3));
        assert_eq!(out.len(), 1280 * 720);
        // 10-bit luma is read down to 8 bits.
        let wide: Vec<u8> = f.iter().flat_map(|&v| (u16::from(v) << 2).to_le_bytes()).collect();
        let at = Luma { step: 2, offset: 0, wide: true, shift: 2 };
        gray(&wide, W as usize * 2, at, (W, H), 720, &mut out);
        assert_eq!(out, f);
    }

    #[test]
    fn modes_read_from_content() {
        let m: Vec<Mode> = serde_json::from_str(r#"["action","game","crosshair","faces"]"#).unwrap();
        assert_eq!(m, [Mode::Action, Mode::Game, Mode::Crosshair, Mode::Faces]);
        assert!(!Mode::Action.hud() && Mode::Game.hud() && Mode::Crosshair.hud() && !Mode::Faces.hud());
        assert_eq!(Mode::default(), Mode::Action);
    }

    #[test]
    fn a_tall_short_with_a_webcam_is_stacked() {
        let out = (1080, 1920);
        // A 16:9 webcam of 480×270 in 1080p: 1080×606 on top, the game in the 1080×1314 below.
        let cam = Rect { x: 0, y: 0, w: 480, h: 270 };
        let l = layout(1920, 1080, out, Aspect::TALL, Some(cam)).unwrap();
        let (from, to) = l.cam.unwrap();
        assert_eq!((from, to), (cam, Rect { x: 0, y: 0, w: 1080, h: 606 }));
        assert_eq!(l.game_to, Rect { x: 0, y: 606, w: 1080, h: 1314 });
        assert_eq!((l.game.w, l.game.h), (886, 1080), "the game in the shape left: 1080×1314");
        assert_eq!(l.game.x, ((1920 - 886) / 2) & !1);
        // A tall webcam (a 3:4 box): never cut, it takes in more at its sides to fill 768 rows.
        let tall = Rect { x: 1600, y: 300, w: 300, h: 400 };
        let (from, to) = layout(1920, 1080, out, Aspect::TALL, Some(tall)).unwrap().cam.unwrap();
        assert_eq!(to.h, 768);
        assert!(from.x <= tall.x && from.x + from.w >= tall.x + tall.w && from.x + from.w <= 1920, "{from:?}");
        assert_eq!((from.y, from.h), (tall.y, tall.h));
        assert!((from.w as f32 / from.h as f32 - 1080.0 / 768.0).abs() < 0.01, "not stretched: {from:?}");
        // Square and 4:5: one crop, as without a box.
        for s in ["1:1", "4:5"] {
            let a = Aspect::from_setting(s);
            let size = (1080, 1080 / a.w * a.h);
            assert_eq!(layout(1920, 1080, size, a, Some(cam)), layout(1920, 1080, size, a, None), "{s}");
        }
        // A box nearly as tall as an upright video leaves too little room: one crop.
        let whole = Rect { x: 0, y: 0, w: 540, h: 1600 };
        assert_eq!(layout(1080, 1920, out, Aspect::TALL, Some(whole)).unwrap().cam, None);
        for (w, h) in [(1280, 720), (2560, 1440), (3440, 1440), (1440, 1080)] {
            let c = Facecam { x: 0.7, y: 0.05, w: 0.28, h: 0.3 }.pixels(w, h);
            let l = layout(w, h, out, Aspect::TALL, c).unwrap();
            let (from, to) = l.cam.unwrap();
            assert!(from.x + from.w <= w && from.y + from.h <= h, "{w}x{h}: the box inside");
            assert!(l.game.x + l.game.w <= w && l.game.y + l.game.h <= h, "{w}x{h}: the game inside");
            assert_eq!(to.h + l.game_to.h, 1920, "{w}x{h}: fills the short");
            let even = [from.x, from.y, from.w, from.h, to.h, l.game.x, l.game.y, l.game.w, l.game.h];
            assert!(even.iter().all(|v| v % 2 == 0), "{w}x{h}: even {even:?}");
        }
    }
}
