//! Captions burned into a vertical clip's picture (ADR 0015): the clip's `.srt` is read once, each
//! caption is drawn with DirectWrite when it first shows (in a [`Look`] from `content/encoders.json`:
//! colours, outline, boxes, the word being said lit up), then blended into the encoder's frames.
//! FFmpeg's `subtitles` filter would need libass, which the slim build doesn't have.

use crate::{screenshot::Apartment, session::Planes};
use serde::Deserialize;
use std::{f32::consts::TAU, ops::Range, path::Path};
use windows::{
    Win32::{
        Graphics::{
            Direct2D::{
                Common::{D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT},
                D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
                D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                D2D1CreateFactory, ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush,
            },
            DirectWrite::{
                DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
                DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_FAR, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                DWRITE_READING_DIRECTION_RIGHT_TO_LEFT, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS,
                DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
                IDWriteTextLayout,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Imaging::{
                CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory,
                WICBitmapCacheOnLoad,
            },
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    },
    core::{Interface, w},
};
use windows_numerics::Vector2;

/// One caption, shown from `start_us` up to `end_us` (clip time). `words`: when each of its words
/// is said (clip time) and where it is in `text` (bytes), for styles that light up the word being
/// said; empty when not known (a `.srt` file).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cue {
    pub start_us: i64,
    pub end_us: i64,
    pub text: String,
    pub words: Vec<(i64, Range<usize>)>,
}

/// The cues of a SubRip file in time order, lines of one caption joined (DirectWrite wraps them to
/// the width) and tags (`<i>`, `{\an8}`) dropped. Read line by line so hand-edited files work: a
/// caption ends at an empty (or spaces-only) line or at the next timing line, whose number, just
/// before it, isn't text. Cues that don't parse are skipped.
pub fn parse_srt(srt: &str) -> Vec<Cue> {
    let lines: Vec<&str> = srt.trim_start_matches('\u{feff}').lines().map(str::trim).collect();
    let mut cues = Vec::new();
    for (i, timing) in lines.iter().enumerate().filter(|(_, l)| l.contains("-->")) {
        let mut text: Vec<String> = Vec::new();
        for (k, line) in lines.iter().enumerate().skip(i + 1) {
            let next_is_timing = lines.get(k + 1).is_some_and(|n| n.contains("-->"));
            if line.is_empty() || line.contains("-->") || (next_is_timing && line.parse::<u32>().is_ok()) {
                break;
            }
            text.push(strip_tags(line));
        }
        let text = text.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
        let Some((a, b)) = timing.split_once("-->") else { continue };
        // A timing line may end in position hints (`X1:0 X2:100`).
        let (Some(start_us), Some(end_us)) = (srt_time(a), b.split_whitespace().next().and_then(srt_time)) else {
            continue;
        };
        if !text.is_empty() && end_us > start_us {
            cues.push(Cue { start_us, end_us, text, words: Vec::new() });
        }
    }
    cues.sort_by_key(|c| c.start_us);
    cues
}

/// `line` without `<…>` and `{…}` tags; a `<` or `{` with no closing one is kept as text.
fn strip_tags(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find(['<', '{']) {
        let close = if rest[i..].starts_with('<') { '>' } else { '}' };
        // Only real tags: `{\an8}`, `<i>`, `</font>`, `<font color=..>`; "{laughs}" or "a < b > c" is text.
        let tag = rest[i..].find(close).filter(|&j| {
            let inner = &rest[i + 1..i + j];
            match close {
                '}' => inner.starts_with('\\'),
                // The only tags SubRip players know.
                _ => {
                    let name = inner.trim_start_matches('/').split(' ').next().unwrap_or("").to_ascii_lowercase();
                    ["i", "b", "u", "font"].contains(&name.as_str())
                }
            }
        });
        let Some(j) = tag else {
            out.push_str(&rest[..=i]);
            rest = &rest[i + 1..];
            continue;
        };
        out.push_str(&rest[..i]);
        rest = &rest[i + j + 1..];
    }
    out + rest
}

/// `HH:MM:SS,mmm` in microseconds.
fn srt_time(t: &str) -> Option<i64> {
    let (hms, ms) = t.trim().split_once([',', '.'])?;
    let mut parts = hms.split(':').map(|p| p.trim().parse::<i64>().ok());
    let (h, m, s) = (parts.next()??, parts.next()??, parts.next()??);
    // A fraction of a second: ",5" is 500 ms, ",05" 50 ms (other tools write fewer digits).
    let ms = ms.trim();
    if ms.is_empty() || !ms.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ms: i64 = format!("{ms:0<3}")[..3].parse().ok()?;
    let seconds = h.checked_mul(60)?.checked_add(m)?.checked_mul(60)?.checked_add(s)?;
    seconds.checked_mul(1_000_000)?.checked_add(ms * 1000)
}

/// Sample levels of the encoder's frames (limited range): black, white, neutral chroma.
struct Levels {
    black: u32,
    white: u32,
    neutral: u32,
    /// 16-bit samples (P010), the value in the top 10 bits.
    wide: bool,
}

const SDR: Levels = Levels { black: 16, white: 235, neutral: 128, wide: false };
/// PQ: caption white at about 203 nits (HDR's reference white), not the format's 10,000.
// shortcut: colours are mapped with BT.709 weights also into HDR (BT.2020) frames, so a yellow is
// a little off there; convert primaries if HDR shorts with coloured captions look wrong.
const HDR: Levels = Levels { black: 64, white: 572, neutral: 512, wide: true };

impl Levels {
    fn get(&self, row: &[u8], i: usize) -> u32 {
        if self.wide { u32::from(u16::from_le_bytes([row[2 * i], row[2 * i + 1]])) >> 6 } else { u32::from(row[i]) }
    }

    fn set(&self, row: &mut [u8], i: usize, v: u32) {
        if self.wide {
            row[2 * i..2 * i + 2].copy_from_slice(&((v << 6) as u16).to_le_bytes());
        } else {
            row[i] = v as u8;
        }
    }

    /// How far chroma reaches from neutral, per 255 of colour difference (224 of 219 luma steps).
    fn chroma_span(&self) -> i64 {
        i64::from(self.white - self.black) * 224 / 219
    }
}

/// A drawn caption: `[premultiplied luma, alpha]` per pixel for whole frame rows from `top`, and
/// for each 2×2 block (the half-size chroma planes from `top / 2`) its alpha and premultiplied blue
/// and red differences.
struct Overlay {
    top: usize,
    width: usize,
    px: Vec<[u8; 2]>,
    chroma: Vec<[i16; 3]>,
}

impl Overlay {
    /// From premultiplied BGRA pixels, `width` a row (BT.709).
    fn new(top: usize, width: usize, bgra: &[[u8; 4]]) -> Overlay {
        let parts = |p: &[u8; 4]| {
            let (b, g, r) = (f32::from(p[0]), f32::from(p[1]), f32::from(p[2]));
            let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            (l, (b - l) / 1.8556, (r - l) / 1.5748)
        };
        let px: Vec<[u8; 2]> = bgra.iter().map(|p| [parts(p).0.round().clamp(0.0, 255.0) as u8, p[3]]).collect();
        let rows = bgra.len() / width.max(1);
        let (cw, ctop) = (width.div_ceil(2), top / 2);
        let crows = (top + rows).div_ceil(2) - ctop;
        let at =
            |x: usize, y: usize| (x < width && (top..top + rows).contains(&y)).then(|| &bgra[(y - top) * width + x]);
        let chroma = (0..crows * cw)
            .map(|i| {
                let (x, y) = (2 * (i % cw), 2 * (ctop + i / cw));
                let block = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
                let (mut a, mut cb, mut cr) = (0.0, 0.0, 0.0);
                for p in block.into_iter().flatten() {
                    let (_, b, r) = parts(p);
                    (a, cb, cr) = (a + f32::from(p[3]), cb + b, cr + r);
                }
                [(a / 4.0) as i16, (cb / 4.0).round() as i16, (cr / 4.0).round() as i16]
            })
            .collect();
        Overlay { top, width, px, chroma }
    }

    /// Blends into a frame's planes: Y and interleaved UV (NV12, P010), or Y, U and V (yuv420p).
    fn blend(&self, planes: &mut Planes, l: &Levels) {
        let bytes = if l.wide { 2 } else { 1 };
        if let Some((y, stride)) = &mut planes[0] {
            for (r, px) in self.px.chunks(self.width).enumerate() {
                let Some(row) = y.get_mut((self.top + r) * *stride..) else { break };
                for (x, &[luma, a]) in px.iter().enumerate().filter(|(_, p)| p[1] > 0) {
                    let (a, luma) = (u32::from(a), u32::from(luma));
                    let v = (l.get(row, x) * (255 - a) + l.black * a + luma * (l.white - l.black)) / 255;
                    l.set(row, x, v);
                }
            }
        }
        let cw = self.width.div_ceil(2);
        let interleaved = planes[2].is_none();
        let (span, low, high) = (l.chroma_span(), i64::from(l.black), if l.wide { 960 } else { 240 });
        for (k, plane) in planes[1..].iter_mut().enumerate() {
            let Some((data, stride)) = plane else { continue };
            for (r, blocks) in self.chroma.chunks(cw).enumerate() {
                let Some(row) = data.get_mut((self.top / 2 + r) * *stride..) else { break };
                for (x, &[a, cb, cr]) in blocks.iter().enumerate().filter(|(_, b)| b[0] > 0) {
                    let a = i64::from(a);
                    // Interleaved: U then V in one plane; else this plane is U (k = 0) or V.
                    let samples = if interleaved { [(2 * x, cb), (2 * x + 1, cr)] } else { [(x, [cb, cr][k]); 2] };
                    for &(i, diff) in samples.iter().take(if interleaved { 2 } else { 1 }) {
                        if (i + 1) * bytes > row.len() {
                            continue;
                        }
                        let mixed =
                            i64::from(l.get(row, i)) * (255 - a) + i64::from(l.neutral) * a + i64::from(diff) * span;
                        l.set(row, i, (mixed / 255).clamp(low, high) as u32);
                    }
                }
            }
        }
    }
}

/// How long a short's title shows from its start (see [`title_cue`]).
pub const TITLE_US: i64 = 3_000_000;

/// The cue that shows `title` over the first [`TITLE_US`] of a short, drawn at the top. `None`
/// when there is nothing to show; whitespace (also line breaks) is collapsed to single spaces.
pub fn title_cue(title: &str) -> Option<Cue> {
    let text = title.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(Cue { start_us: 0, end_us: TITLE_US, text, words: Vec::new() })
}

/// How a caption style draws its text (`captionStyles` in `content/encoders.json`; the Shorts
/// page's previews read the same values). Colours are `#RRGGBB` or `#RRGGBBAA`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Look {
    /// The font size, as a share of the picture's width.
    pub size: f32,
    /// Segoe UI's weight, 100 to 900.
    pub weight: u32,
    /// In capitals.
    pub upper: bool,
    pub fill: String,
    /// The edge around each letter, and its thickness as a share of the font size.
    #[serde(default)]
    pub outline: Option<String>,
    #[serde(default)]
    pub outline_width: f32,
    /// The colour of the word being said.
    #[serde(default)]
    pub active: Option<String>,
    /// A box behind the word being said.
    #[serde(default)]
    pub active_box: Option<String>,
    /// A box behind each line.
    #[serde(default, rename = "box")]
    pub line_box: Option<String>,
    /// Where the last line ends, as a share of the picture's height from the top.
    pub bottom: f32,
}

impl Look {
    /// Vertical clips' captions and every title.
    fn classic() -> &'static Look {
        crate::catalog::Catalog::get().caption_look("classic")
    }

    /// Lights up the word being said.
    fn follows_words(&self) -> bool {
        self.active.is_some() || self.active_box.is_some()
    }
}

/// `#RRGGBB` or `#RRGGBBAA` as a colour; `None` for anything else.
pub fn colour(hex: &str) -> Option<D2D1_COLOR_F> {
    let hex = hex.strip_prefix('#').filter(|h| matches!(h.len(), 6 | 8) && h.is_ascii())?;
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok().map(|v| f32::from(v) / 255.0);
    let a = if hex.len() == 8 { byte(6)? } else { 1.0 };
    Some(D2D1_COLOR_F { r: byte(0)?, g: byte(2)?, b: byte(4)?, a })
}

/// Whether text reads right to left: its first letter is Hebrew or Arabic (also Persian and Urdu).
fn right_to_left(mut text: impl Iterator<Item = char>) -> bool {
    text.find(|c| c.is_alphabetic()).is_some_and(|c| {
        matches!(c as u32, 0x0590..=0x05FF | 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
    })
}

/// Where a painter's band is in the picture.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Place {
    /// Captions: 40% of the height, ending where the [`Look`] says (well above the bottom, so the
    /// phone apps' buttons don't cover them).
    Bottom,
    /// A title: larger, near the top, under the status bar of the phone apps.
    Top,
}

/// Draws captions with Direct2D into a software bitmap the size of the caption band.
struct Painter {
    width: usize,
    /// The band's first frame row and its height (see [`Place`]).
    top: usize,
    height: usize,
    size: f32,
    look: Look,
    target: ID2D1RenderTarget,
    bitmap: IWICBitmap,
    dwrite: IDWriteFactory,
    format: IDWriteTextFormat,
    fill: ID2D1SolidColorBrush,
    outline: Option<ID2D1SolidColorBrush>,
    active: Option<ID2D1SolidColorBrush>,
    active_box: Option<ID2D1SolidColorBrush>,
    line_box: Option<ID2D1SolidColorBrush>,
    _com: Apartment,
}

impl Painter {
    fn new(width: usize, height: usize, place: Place, look: &Look) -> windows::core::Result<Painter> {
        Painter::scaled(width, height, place, 1.0, look)
    }

    /// A title painter whose font is made smaller until `text` fits its band in whole lines
    /// (a long title in a square short would otherwise be cut through a line).
    fn for_title(width: usize, height: usize, text: &str) -> windows::core::Result<Painter> {
        let mut scale = 1.0;
        loop {
            let p = Painter::scaled(width, height, Place::Top, scale, Look::classic())?;
            if scale < 0.3 || p.fits(text)? {
                return Ok(p);
            }
            scale *= 0.85;
        }
    }

    /// Room kept around the text inside the band: for the outline, or a box's padding.
    fn margin(&self) -> f32 {
        let boxed = self.line_box.is_some() || self.active_box.is_some();
        (self.size * self.look.outline_width).max(if boxed { self.size * 0.15 } else { 0.0 })
    }

    /// `text` laid out the way [`Painter::draw`] puts it, from the band's top left.
    fn layout(&self, text: &[u16]) -> windows::core::Result<IDWriteTextLayout> {
        let (w, h) = (self.width as f32 * 0.9, self.height as f32 - 2.0 * self.margin());
        // SAFETY: `text` lives through the call; COM is entered (`_com`).
        let layout = unsafe { self.dwrite.CreateTextLayout(text, &self.format, w, h)? };
        if right_to_left(char::decode_utf16(text.iter().copied()).map(|c| c.unwrap_or(' '))) {
            // Centred text stays centred; only the order of words and the side lines start on change.
            // SAFETY: COM is entered (`_com`).
            unsafe { layout.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT)? };
        }
        Ok(layout)
    }

    /// Whether `text` fits the band where [`Painter::draw`] puts it.
    fn fits(&self, text: &str) -> windows::core::Result<bool> {
        let text: Vec<u16> = text.encode_utf16().collect();
        let layout = self.layout(&text)?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: `metrics` lives through the call.
        unsafe { layout.GetMetrics(&mut metrics)? };
        let (w, h) = (self.width as f32 * 0.9, self.height as f32 - 2.0 * self.margin());
        Ok(metrics.height <= h && metrics.width <= w)
    }

    fn scaled(width: usize, height: usize, place: Place, scale: f32, look: &Look) -> windows::core::Result<Painter> {
        let com = Apartment::enter()?;
        let ((top, band), size) = match place {
            Place::Bottom => {
                let band = height * 40 / 100;
                let end = ((height as f32 * look.bottom) as usize).clamp(band, height);
                ((end - band, band), (width as f32 * look.size).max(12.0))
            }
            Place::Top => ((height * 8 / 100, height * 22 / 100), (width as f32 / 11.0 * scale).max(16.0)),
        };
        // SAFETY: the process's MTA is held for good (`Apartment`), so COM works on this thread;
        // every pointer passed lives through its call.
        unsafe {
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let bitmap =
                wic.CreateBitmap(width as u32, band as u32, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let target = d2d.CreateWicBitmapRenderTarget(&bitmap, &props)?;
            // Grey antialiasing: ClearType's colour fringes would show around coloured words.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT(look.weight.clamp(100, 950) as i32),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )?;
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            format.SetParagraphAlignment(match place {
                Place::Bottom => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
                Place::Top => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            })?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            let brush = |hex: Option<&String>| -> windows::core::Result<Option<ID2D1SolidColorBrush>> {
                match hex.and_then(|h| colour(h)) {
                    Some(c) => Ok(Some(target.CreateSolidColorBrush(&c, None)?)),
                    None => Ok(None),
                }
            };
            let white = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
            let fill = target.CreateSolidColorBrush(&colour(&look.fill).unwrap_or(white), None)?;
            let outline = if look.outline_width > 0.0 { brush(look.outline.as_ref())? } else { None };
            let (active, active_box, line_box) =
                (brush(look.active.as_ref())?, brush(look.active_box.as_ref())?, brush(look.line_box.as_ref())?);
            Ok(Painter {
                width,
                top,
                height: band,
                size,
                look: look.clone(),
                target,
                bitmap,
                dwrite,
                format,
                fill,
                outline,
                active,
                active_box,
                line_box,
                _com: com,
            })
        }
    }

    /// The boxes `layout` puts around its characters `range` (UTF-16), one a line, from `origin`.
    fn boxes(layout: &IDWriteTextLayout, range: Range<u32>, origin: Vector2) -> Vec<D2D_RECT_F> {
        let mut hits = [DWRITE_HIT_TEST_METRICS::default(); 16];
        let mut count = 0;
        // SAFETY: `hits` and `count` live through the call; more lines than `hits` holds is an
        // error, and then no boxes are drawn.
        let found = unsafe {
            layout.HitTestTextRange(range.start, range.len() as u32, origin.X, origin.Y, Some(&mut hits), &mut count)
        };
        if found.is_err() {
            return Vec::new();
        }
        let hits = &hits[..(count as usize).min(hits.len())];
        hits.iter()
            .filter(|m| m.width > 0.0)
            .map(|m| D2D_RECT_F { left: m.left, top: m.top, right: m.left + m.width, bottom: m.top + m.height })
            .collect()
    }

    /// `text` in the painter's look, centred, its last line at the band's bottom (a title: its
    /// first line at the top). `active`: the word being said (bytes of `text`).
    fn draw(&self, text: &str, active: Option<Range<usize>>) -> windows::core::Result<Overlay> {
        // Capitals can change a letter's length (Turkish ı to I): the word's place is moved with them.
        let active = active.filter(|r| text.get(r.clone()).is_some());
        let (text, active) = if self.look.upper {
            let up = |b: usize| text[..b].to_uppercase().len();
            (text.to_uppercase(), active.map(|r| up(r.start)..up(r.end)))
        } else {
            (text.to_owned(), active)
        };
        let utf16 = |b: usize| text[..b].encode_utf16().count() as u32;
        let active = active.map(|r| utf16(r.start)..utf16(r.end));
        let wide: Vec<u16> = text.encode_utf16().collect();
        let layout = self.layout(&wide)?;
        let (outline, margin) = (self.size * self.look.outline_width, self.margin());
        let origin = Vector2 { X: self.width as f32 * 0.05, Y: margin };
        let mut bgra = vec![0u8; self.width * self.height * 4];
        let rounded = |r: D2D_RECT_F, (px, py): (f32, f32), radius: f32| D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: r.left - px, top: r.top - py, right: r.right + px, bottom: r.bottom + py },
            radiusX: radius,
            radiusY: radius,
        };
        let lines = match &self.line_box {
            Some(_) => Painter::boxes(&layout, 0..wide.len() as u32, origin),
            None => Vec::new(),
        };
        let word = match (&self.active_box, &active) {
            (Some(_), Some(r)) => Painter::boxes(&layout, r.clone(), origin),
            _ => Vec::new(),
        };
        // SAFETY: drawing between BeginDraw and EndDraw on this thread; `bgra` holds the whole
        // bitmap at a stride of `width * 4`.
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(Some(&D2D1_COLOR_F::default()));
            if let Some(b) = &self.line_box {
                for r in &lines {
                    self.target.FillRoundedRectangle(&rounded(*r, (self.size * 0.25, 0.0), self.size * 0.12), b);
                }
            }
            if let Some(b) = &self.active_box {
                for r in &word {
                    self.target.FillRoundedRectangle(&rounded(*r, (self.size * 0.12, 0.0), self.size * 0.15), b);
                }
            }
            // The outline: the text in its colour at 16 points around a circle, the fill on top.
            if let Some(o) = &self.outline {
                for k in 0..16 {
                    let angle = k as f32 * TAU / 16.0;
                    let at = Vector2 { X: origin.X + outline * angle.cos(), Y: origin.Y + outline * angle.sin() };
                    self.target.DrawTextLayout(at, &layout, o, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
            }
            if let (Some(colour), Some(r)) = (&self.active, &active) {
                layout.SetDrawingEffect(
                    &colour.cast::<windows::core::IUnknown>()?,
                    DWRITE_TEXT_RANGE { startPosition: r.start, length: r.len() as u32 },
                )?;
            }
            self.target.DrawTextLayout(origin, &layout, &self.fill, D2D1_DRAW_TEXT_OPTIONS_NONE);
            self.target.EndDraw(None, None)?;
            self.bitmap.CopyPixels(std::ptr::null(), (self.width * 4) as u32, &mut bgra)?;
        }
        // Only the rows with something drawn are kept.
        let px = bgra.as_chunks::<4>().0;
        let used = |r: &&[[u8; 4]]| r.iter().any(|p| p[3] > 0);
        let first = px.chunks(self.width).position(|r| used(&r)).unwrap_or(0);
        let last = px.chunks(self.width).rposition(|r| used(&r)).map_or(first, |l| l + 1);
        Ok(Overlay::new(self.top + first, self.width, &px[first * self.width..last * self.width]))
    }
}

/// The captions of one clip, burned into its vertical clip's frames as they are encoded.
pub struct Captions {
    cues: Vec<Cue>,
    look: Look,
    painter: Option<Painter>,
    /// The cue drawn last, its word lit up, and its picture.
    shown: Option<(usize, Option<usize>, Overlay)>,
    failed: bool,
    burned: bool,
    /// A title shown at the top for its cue's time ([`title_cue`]), drawn once on its first frame.
    title: Option<Cue>,
    title_shown: Option<Overlay>,
    title_failed: bool,
}

impl Captions {
    /// Reads the captions file `srt`; an error if it can't be read or holds no captions.
    pub fn load(srt: &Path) -> Result<Captions, String> {
        let text = std::fs::read_to_string(srt).map_err(|e| format!("can't read {}: {e}", srt.display()))?;
        Captions::new(parse_srt(&text)).ok_or_else(|| format!("{} has no captions", srt.display()))
    }

    /// Captions showing `cues`; `None` when there are none.
    pub fn new(cues: Vec<Cue>) -> Option<Captions> {
        Captions::with_title(cues, None)
    }

    /// Captions showing `cues` and `title` (from [`title_cue`]); `None` when there are neither.
    pub fn with_title(cues: Vec<Cue>, title: Option<Cue>) -> Option<Captions> {
        Captions::styled(cues, title, Look::classic())
    }

    /// Captions showing `cues` in `look`, and `title`; `None` when there are neither.
    pub fn styled(cues: Vec<Cue>, title: Option<Cue>, look: &Look) -> Option<Captions> {
        (!cues.is_empty() || title.is_some()).then(|| Captions {
            cues,
            look: look.clone(),
            painter: None,
            shown: None,
            failed: false,
            burned: false,
            title,
            title_shown: None,
            title_failed: false,
        })
    }

    /// At least one caption made it into the picture (the title doesn't count: it is not the
    /// clip's `.srt`).
    pub fn burned(&self) -> bool {
        self.burned
    }

    /// Blends the title into a frame while its cue shows. If drawing fails, the clip goes on
    /// without it (logged once).
    fn burn_title(&mut self, planes: &mut Planes, (width, height): (usize, usize), t_us: i64, hdr: bool) {
        let Some(title) = self.title.as_ref().filter(|t| (t.start_us..t.end_us).contains(&t_us)) else { return };
        if self.title_failed {
            return;
        }
        if self.title_shown.is_none() {
            match Painter::for_title(width, height, &title.text).and_then(|p| p.draw(&title.text, None)) {
                Ok(o) => self.title_shown = Some(o),
                Err(e) => {
                    tracing::warn!("short: the title can't be drawn, the rest goes without: {e}");
                    self.title_failed = true;
                    return;
                }
            }
        }
        if let Some(overlay) = &self.title_shown {
            overlay.blend(planes, if hdr { &HDR } else { &SDR });
        }
    }

    /// Blends the caption showing at `t_us` (clip time) into a `width`×`height` frame: of captions
    /// that overlap, the one that started last, with the word being said lit up when the look
    /// does that. If drawing fails, the rest of the clip goes on without captions (logged once)
    /// and none count as burned, so the `.srt` file is kept.
    pub fn burn(&mut self, planes: &mut Planes, width: usize, height: usize, t_us: i64, hdr: bool) {
        self.burn_title(planes, (width, height), t_us, hdr);
        let showing = self.cues.iter().enumerate().filter(|(_, c)| (c.start_us..c.end_us).contains(&t_us));
        let Some((index, cue)) = showing.max_by_key(|(_, c)| c.start_us) else { return };
        if self.failed {
            return;
        }
        // Before its first word's time (captions come up a moment early) the first word is lit.
        let word = (self.look.follows_words() && !cue.words.is_empty())
            .then(|| cue.words.iter().rposition(|(at, _)| *at <= t_us).unwrap_or(0));
        if self.shown.as_ref().is_none_or(|(i, w, _)| (*i, *w) != (index, word)) {
            let active = word.map(|w| self.cues[index].words[w].1.clone());
            let text = &self.cues[index].text;
            let drawn = match &self.painter {
                Some(p) => p.draw(text, active),
                None => Painter::new(width, height, Place::Bottom, &self.look)
                    .and_then(|p| self.painter.insert(p).draw(text, active)),
            };
            match drawn {
                Ok(o) => self.shown = Some((index, word, o)),
                Err(e) => {
                    tracing::warn!("vertical clip: captions can't be drawn, the rest goes without: {e}");
                    (self.failed, self.burned) = (true, false);
                    return;
                }
            }
        }
        if let Some((_, _, overlay)) = &self.shown {
            overlay.blend(planes, if hdr { &HDR } else { &SDR });
            self.burned = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_files_are_read_and_bad_blocks_skipped() {
        let srt = "1\r\n00:00:01,500 --> 00:00:03,000\r\nHello there,\r\nhow are you?\r\n\r\n\
                   2\n00:01:02,000 --> 00:01:04,250\nfine\n\n3\nnot a time\nskipped\n\n\
                   4\n00:00:05,000 --> 00:00:04,000\nbackwards\n\n5\n00:00:06,000 --> 00:00:06,000\nno time\n\n\
                   6\n01:00:00,000 --> 01:00:01,000\nan hour in\n";
        assert_eq!(
            parse_srt(srt),
            vec![
                Cue { start_us: 1_500_000, end_us: 3_000_000, text: "Hello there, how are you?".into(), words: vec![] },
                Cue { start_us: 62_000_000, end_us: 64_250_000, text: "fine".into(), words: vec![] },
                Cue { start_us: 3_600_000_000, end_us: 3_601_000_000, text: "an hour in".into(), words: vec![] },
            ]
        );
        assert!(Captions::new(parse_srt("")).is_none());
    }

    #[test]
    fn srt_times_with_few_digits_or_huge_hours() {
        assert_eq!(srt_time("00:00:01,5"), Some(1_500_000));
        assert_eq!(srt_time("00:00:01.05"), Some(1_050_000));
        assert_eq!(srt_time("00:00:01,5009"), Some(1_500_000));
        assert_eq!(srt_time("9999999999999:00:00,000"), None, "overflow skips the cue");
        assert_eq!(srt_time("00:00:01,x"), None);
    }

    #[test]
    fn only_real_tags_are_dropped() {
        assert_eq!(strip_tags(r"{\an8}<i>Hi</i> <font color=red>there</font>"), "Hi there");
        // Found by fuzzing: words in braces read back as nothing.
        assert_eq!(strip_tags("{laughs} a < b > c <3"), "{laughs} a < b > c <3");
        assert_eq!(strip_tags("{&A,-z-z}"), "{&A,-z-z}");
        assert_eq!(strip_tags("<zz------> <B>x</B>"), "<zz------> x");
    }

    #[test]
    fn hand_edited_srt_files_are_read_sensibly() {
        let cue = |s: i64, e: i64, t: &str| Cue { start_us: s * 1000, end_us: e * 1000, text: t.into(), words: vec![] };
        // A spaces-only separator, then a deleted one: the next cue's number and time aren't text.
        let srt = "\u{feff}1\n00:00:01,000 --> 00:00:02,000\nhi\n \n2\n00:00:03,000 --> 00:00:04,000\nthere\n\
                   3\n00:00:05,000 --> 00:00:06,000\nyou\n";
        assert_eq!(parse_srt(srt), vec![cue(1000, 2000, "hi"), cue(3000, 4000, "there"), cue(5000, 6000, "you")]);
        // Tags dropped, a lone `<` kept, position hints, dots, and out-of-order cues sorted.
        let srt = "00:00:09.000 --> 00:00:10.000 X1:0 X2:100\n{\\an8}<i>no</i> <font color=\"red\">way</font>\n\n\
                   00:00:01,000 --> 00:00:02,000\nI <3 it\n";
        assert_eq!(parse_srt(srt), vec![cue(1000, 2000, "I <3 it"), cue(9000, 10_000, "no way")]);
    }

    #[test]
    fn text_is_white_on_a_black_outline_and_blends_into_nv12_and_p010() {
        let (w, h) = (594, 1056);
        let mut c = Captions::new(vec![Cue {
            start_us: 0,
            end_us: 1_000_000,
            text: "Did you see that?".into(),
            words: vec![],
        }])
        .unwrap();
        let mut y = vec![128u8; w * h];
        let mut uv = vec![60u8; w * h / 2];
        let mut planes: Planes = [Some((&mut y, w)), Some((&mut uv, w)), None];
        c.burn(&mut planes, w, h, 2_000_000, false);
        assert!(!c.burned(), "nothing shows after the last caption");
        c.burn(&mut planes, w, h, 500_000, false);
        assert!(c.burned());
        let (top, overlay) = (h * 45 / 100, &c.shown.as_ref().unwrap().2);
        assert!(overlay.top >= top && overlay.top + overlay.px.len() / w <= h * 85 / 100, "inside the caption band");
        assert!(y[..top * w].iter().all(|&v| v == 128), "nothing above the band");
        assert!(y.contains(&235) && y.contains(&16), "white text, black outline");
        assert!(uv.contains(&128), "the text's colour is neutral");
        assert!(uv[..(top / 2) * w].iter().all(|&v| v == 60));

        // P010: the same picture at 10 bits, white at the HDR reference level.
        let mut y = vec![0u8; w * h * 2];
        let mut uv = vec![0u8; w * h];
        let mut planes: Planes = [Some((&mut y, w * 2)), Some((&mut uv, w * 2)), None];
        overlay.blend(&mut planes, &HDR);
        let max = y.chunks(2).map(|s| u16::from_le_bytes([s[0], s[1]]) >> 6).max();
        assert_eq!(max, Some(572));
    }

    #[test]
    fn every_caption_style_reads_and_its_colours_parse() {
        for s in &crate::catalog::Catalog::get().caption_styles {
            let l = &s.look;
            let colours =
                [Some(&l.fill), l.outline.as_ref(), l.active.as_ref(), l.active_box.as_ref(), l.line_box.as_ref()];
            for hex in colours.into_iter().flatten() {
                assert!(colour(hex).is_some(), "{}: {hex}", s.value);
            }
            assert!((0.02..0.15).contains(&l.size) && (0.5..=0.95).contains(&l.bottom), "{}", s.value);
        }
        assert!(colour("#000000B3").is_some_and(|c| (c.a - 0.702).abs() < 0.01 && c.r == 0.0));
        assert!(colour("#FFE14D").is_some_and(|c| c.a == 1.0 && c.g > 0.8 && c.b < 0.4));
        assert!(colour("FFFFFF").is_none() && colour("#GG0000").is_none() && colour("#FFF").is_none());
    }

    /// The U and V planes of `style`'s captions of `cue` at `t_us` on a black yuv420p frame, and
    /// which word is lit (`None` too when nothing was drawn).
    fn styled_frame(style: &str, cue: &Cue, t_us: i64) -> (Vec<u8>, Vec<u8>, Option<usize>) {
        let (u, v, lit, burned) = styled_burn(style, cue, t_us);
        assert!(burned, "{style} drew the caption");
        (u, v, lit)
    }

    fn styled_burn(style: &str, cue: &Cue, t_us: i64) -> (Vec<u8>, Vec<u8>, Option<usize>, bool) {
        let (w, h) = (594, 1056);
        let look = crate::catalog::Catalog::get().caption_look(style);
        let mut c = Captions::styled(vec![cue.clone()], None, look).unwrap();
        let (mut y, mut u, mut v) = (vec![16u8; w * h], vec![128u8; w * h / 4], vec![128u8; w * h / 4]);
        c.burn(&mut [Some((&mut y, w)), Some((&mut u, w / 2)), Some((&mut v, w / 2))], w, h, t_us, false);
        (u, v, c.shown.as_ref().and_then(|s| s.1), c.burned())
    }

    #[test]
    fn the_word_being_said_lights_up_in_colour() {
        let cue =
            Cue { start_us: 0, end_us: 2_000_000, text: "go go".into(), words: vec![(0, 0..2), (1_000_000, 3..5)] };
        // The lowest U (yellow has little blue) in the left and right halves of the picture.
        let lowest = |u: &[u8]| {
            let half = |left: bool| u.chunks(297).flat_map(|r| if left { &r[..148] } else { &r[149..] }).min().copied();
            (half(true).unwrap(), half(false).unwrap())
        };
        let (u, _, lit) = styled_frame("bold", &cue, 500_000);
        let (left, right) = lowest(&u);
        assert_eq!(lit, Some(0));
        assert!(left < 100 && right > 120, "the first word yellow, the second white: {left} {right}");
        let (u, _, lit) = styled_frame("bold", &cue, 1_500_000);
        let (left, right) = lowest(&u);
        assert_eq!(lit, Some(1));
        assert!(left > 120 && right < 100, "then the second: {left} {right}");
        // Classic lights nothing; Word box puts purple (much red and blue) behind the word.
        let (u, v, lit) = styled_frame("classic", &cue, 500_000);
        assert!(lit.is_none() && u.iter().chain(&v).all(|&s| s.abs_diff(128) <= 2));
        let (u, v, lit) = styled_frame("word-box", &cue, 500_000);
        assert_eq!(lit, Some(0));
        assert!(u.iter().any(|&s| s > 150) && v.iter().any(|&s| s > 150), "a purple box");
    }

    #[test]
    fn a_word_keeps_its_place_when_capitals_change_lengths() {
        // "ı" is 2 bytes, "I" 1: the second word moves one byte left in capitals.
        let cue = Cue {
            start_us: 0,
            end_us: 2_000_000,
            text: "bakın şuna".into(),
            words: vec![(0, 0..6), (1_000_000, 7..12)],
        };
        let (u, _, lit) = styled_frame("bold", &cue, 1_500_000);
        assert_eq!(lit, Some(1));
        assert!(u.iter().any(|&s| s < 100), "the second word still yellow");
    }

    #[test]
    fn a_title_is_a_cue_for_the_first_three_seconds() {
        let cue = title_cue("  Insane 1v3\n clutch ").unwrap();
        assert_eq!((cue.start_us, cue.end_us, cue.text.as_str()), (0, 3_000_000, "Insane 1v3 clutch"));
        assert!(title_cue(" \n\t").is_none() && title_cue("").is_none());
        assert!(Captions::with_title(vec![], None).is_none(), "nothing to show");
    }

    #[test]
    fn a_title_is_drawn_at_the_top_for_three_seconds_and_captions_stay_below() {
        let (w, h) = (594, 1056);
        let cue = Cue { start_us: 1_000_000, end_us: 2_000_000, text: "Did you see that?".into(), words: vec![] };
        let mut c = Captions::with_title(vec![cue], title_cue("Insane 1v3 clutch")).unwrap();
        let (mut y, mut uv) = (vec![128u8; w * h], vec![60u8; w * h / 2]);
        let at = |c: &mut Captions, t_us, y: &mut [u8], uv: &mut [u8]| {
            c.burn(&mut [Some((y, w)), Some((uv, w)), None], w, h, t_us, false)
        };
        at(&mut c, 500_000, &mut y, &mut uv);
        let rows: Vec<usize> = (0..h).filter(|&r| y[r * w..(r + 1) * w].iter().any(|&v| v != 128)).collect();
        assert!(!rows.is_empty(), "the title shows at 0.5 s");
        assert!(rows[0] >= h * 8 / 100 && *rows.last().unwrap() < h * 30 / 100, "in the top band: {rows:?}");
        assert!(c.shown.is_none() && !c.burned(), "no caption yet, and the title is not one");
        let before = y.clone();
        at(&mut c, 3_500_000, &mut y, &mut uv);
        assert_eq!(y, before, "nothing is added after 3 s");
        // The caption at 1.5 s goes below the title, which is still showing there.
        let mut y2 = vec![128u8; w * h];
        at(&mut c, 1_500_000, &mut y2, &mut uv);
        assert!(c.burned());
        assert!((h * 45 / 100..h).any(|r| y2[r * w..(r + 1) * w].iter().any(|&v| v != 128)), "the caption shows too");
    }

    #[test]
    fn a_long_title_in_a_square_short_shrinks_to_fit_its_band() {
        let (w, h) = (1080, 1080);
        let long = "This is the most insane clutch I have ever pulled off in ranked, no joke at all";
        let p = Painter::for_title(w, h, long).unwrap();
        assert!(p.size < w as f32 / 11.0, "made smaller: {}", p.size);
        assert!(p.fits(long).unwrap());
        let o = p.draw(long, None).unwrap();
        // The drawn rows end above the band's last rows (nothing cut at its edge).
        let end = o.top + o.px.len() / o.width;
        assert!(end < h * 8 / 100 + h * 22 / 100, "ends inside the band, not at its edge: {end}");
        assert!(
            (Painter::for_title(w, 1920, "Insane 1v3").unwrap().size - w as f32 / 11.0).abs() < 0.01,
            "short ones stay big"
        );
    }

    #[test]
    fn hebrew_and_arabic_read_right_to_left() {
        let rtl = |s: &str| right_to_left(s.chars());
        assert!(rtl("שלום") && rtl("مرحبا") && rtl("\"123, سلام GG\"") && rtl("ﷺ"));
        assert!(!rtl("Hello مرحبا") && !rtl("日本語") && !rtl("สวัสดี") && !rtl("123 ...") && !rtl(""));
    }

    #[test]
    fn overlapping_captions_show_the_newest() {
        let cue = |start_us, end_us, text: &str| Cue { start_us, end_us, text: text.into(), words: vec![] };
        let mut c = Captions::new(vec![cue(0, 3_000_000, "first"), cue(1_000_000, 2_000_000, "second")]).unwrap();
        let (w, h) = (64, 128);
        let (mut y, mut uv) = (vec![16u8; w * h], vec![128u8; w * h / 2]);
        for (t, shown) in [(500_000, 0), (1_500_000, 1), (2_500_000, 0)] {
            c.burn(&mut [Some((&mut y, w)), Some((&mut uv, w)), None], w, h, t, false);
            assert_eq!(c.shown.as_ref().map(|(i, _, _)| *i), Some(shown), "at {t}");
        }
    }

    #[test]
    fn blends_into_separate_u_and_v_planes() {
        // A 4×4 caption of full alpha at rows 2..4 of a 4×6 yuv420p frame.
        let (w, h) = (4, 6);
        let overlay = Overlay::new(2, w, &vec![[255, 255, 255, 255]; w * 2]);
        let mut y = vec![100u8; w * h];
        let (mut u, mut v) = (vec![60u8; w / 2 * h / 2], vec![200u8; w / 2 * h / 2]);
        overlay.blend(&mut [Some((&mut y, w)), Some((&mut u, w / 2)), Some((&mut v, w / 2))], &SDR);
        assert_eq!(y, [[100; 8], [235; 8], [100; 8]].concat(), "white in its rows only");
        assert_eq!(u, [60, 60, 128, 128, 60, 60], "the chroma row under it is neutral");
        assert_eq!(v, [200, 200, 128, 128, 200, 200]);
    }

    #[test]
    fn ten_bit_samples_sit_in_the_top_bits() {
        let mut row = vec![0u8; 8];
        for (i, v) in [10, 572, 64, 1000].into_iter().enumerate() {
            HDR.set(&mut row, i, v);
        }
        assert_eq!((0..4).map(|i| HDR.get(&row, i)).collect::<Vec<_>>(), [10, 572, 64, 1000]);
        assert_eq!(u16::from_le_bytes([row[2], row[3]]), 572 << 6);
        assert_eq!(SDR.get(&[7, 9], 1), 9);
    }

    #[test]
    fn half_transparent_captions_mix_with_the_picture() {
        // A 4×4 caption of half alpha (dark grey, premultiplied) at rows 2..6 of a 4×6 frame.
        let (w, h) = (4, 6);
        let overlay = Overlay::new(2, w, &vec![[64, 64, 64, 128]; w * 4]);
        let mut y = vec![100u8; w * h];
        let (mut u, mut v) = (vec![60u8; w / 2 * h / 2], vec![200u8; w / 2 * h / 2]);
        overlay.blend(&mut [Some((&mut y, w)), Some((&mut u, w / 2)), Some((&mut v, w / 2))], &SDR);
        // (100 × 127 + 16 × 128 + 64 × 219) / 255, and (60 × 127 + 128 × 128) / 255.
        assert_eq!(y, [&[100; 8][..], &[112; 16]].concat());
        assert_eq!(u, [60, 60, 94, 94, 94, 94], "both chroma rows under it");
        assert_eq!(v, [200, 200, 163, 163, 163, 163]);

        // NV12 whose last chroma row is cut short: only the samples there are touched.
        let mut y = vec![100u8; w * h];
        let mut uv = vec![60u8; w * 2 + 3];
        overlay.blend(&mut [Some((&mut y, w)), Some((&mut uv, w)), None], &SDR);
        assert_eq!(uv, [&[60; 4][..], &[94; 4], &[94; 3]].concat());
        // The same at 10 bits.
        let mut y = vec![0u8; w * h * 2];
        let mut uv = vec![0u8; w * 2 * 2 + 6];
        overlay.blend(&mut [Some((&mut y, w * 2)), Some((&mut uv, w * 2)), None], &HDR);
        let samples: Vec<_> = uv.chunks(2).map(|s| u16::from_le_bytes([s[0], s[1]]) >> 6).collect();
        assert_eq!(samples, [&[0; 4][..], &[257; 4], &[257; 3]].concat());
    }

    #[test]
    fn the_outline_rings_the_text_and_the_text_is_centred() {
        let (w, h) = (594, 1056);
        let painter = Painter::new(w, h, Place::Bottom, Look::classic()).unwrap();
        let o = painter.draw("Hey, gg", None).unwrap();
        let rows = o.px.len() / w;
        // Bounding box (left, right, top, bottom) of the pixels `keep` picks.
        let bbox = |keep: &dyn Fn([u8; 2]) -> bool| {
            let hits: Vec<_> = (0..rows * w).filter(|&i| keep(o.px[i])).map(|i| (i % w, i / w)).collect();
            let (xs, ys) = (hits.iter().map(|p| p.0), hits.iter().map(|p| p.1));
            (xs.clone().min().unwrap(), xs.max().unwrap(), ys.clone().min().unwrap(), ys.max().unwrap())
        };
        let ink = bbox(&|p| p[1] > 0);
        let white = bbox(&|p| p[0] > 200);
        assert_eq!((ink.2, ink.3), (0, rows - 1), "only rows with text are kept");
        // Clipped at the band's bottom, the outline there would be thinner.
        let margins = [white.0 - ink.0, ink.1 - white.1, white.2 - ink.2, ink.3 - white.3];
        assert!(margins.iter().all(|m| (2..=5).contains(m)), "about size / 10 on every side: {margins:?}");
        assert!(ink.0.abs_diff(w - 1 - ink.1) <= 2, "centred: {ink:?}");
        let bottom = o.top + rows - painter.top;
        assert!(bottom > painter.height * 3 / 4, "at the band's bottom: row {bottom} of {}", painter.height);
    }
}
