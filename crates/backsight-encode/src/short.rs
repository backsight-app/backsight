//! Shorts (ADR 0019): a part of any video, cropped to a phone shape at full phone size, at most
//! 60 fps, H.264 and AAC stereo in a plain MP4 every site takes. The crop follows the action and a
//! webcam box stacks a tall short ([`crate::framing`], ADR 0021). Part of the FFmpeg edge; runs in
//! its own background process (`backsight.exe --make-short`), never in the capture path.

use crate::{
    burn::Captions,
    catalog::{Catalog, ShortProfile, VideoEncoder, resolve},
    ffmpeg::{error_text, open_with_options},
    framing::{self, Facecam, Follow, Hud, Layout, Luma, Mode, Motion, Rect, STEP_US},
    media::{open_input, pq_linear, resample, sdr_linear, srgb_encode},
    mux::{Muxer, needs_global_header},
    session::{AudioSession, Result, StreamParams, VideoSession, rescale, to_us},
    vertical::{Aspect, NOPTS, Output, vertical_crop, whole_fps},
};
use backsight_config::EncoderOptions;
use rsmpeg::{
    avcodec::{AVCodec, AVCodecContext},
    avformat::AVFormatContextInput,
    avutil::{AVChannelLayout, AVFrame},
    ffi,
    swresample::SwrContext,
    swscale::SwsContext,
};
use std::path::{Path, PathBuf};

/// The longest short: three minutes, the most YouTube Shorts takes.
pub const LONGEST_MS: u64 = 180_000;
/// Shorts are always this wide (1080×1920, 1080×1350 or 1080×1080), enlarged when the crop is smaller.
const WIDTH: u32 = 1080;
/// Faster sources are put in 60 fps slots; slower ones keep their own rate.
const MAX_FPS: u32 = 60;
const RATE: i32 = 48_000;
const CHANNELS: usize = 2;
/// 10 ms fade in and out, so the cut doesn't click.
const FADE: usize = RATE as usize / 100;
/// PQ codes are looked up at 10 bits (HDR video's own depth), linear light back to sRGB at 12.
const PQ_STEPS: usize = 1024;
const CODE_STEPS: usize = 4096;
/// The share of a short's progress the first pass takes when the crop follows the action.
const FIRST_PASS: u8 = 10;
/// The first pass decodes only this much after each keyframe (two motion readings 100 ms apart),
/// then skips to the next keyframe: a frame can only be decoded from its keyframe on.
const BURST_US: i64 = 250_000;
/// Bursts start at least this far apart: with keyframes every second, every other group is
/// skipped whole (keyframes are the costliest frames to decode).
const BURST_GAP_US: i64 = 1_500_000;
/// A skipped group's keyframe is decoded to see a new shot, at most this often (in an intra-only
/// video every frame is a keyframe).
const PEEK_GAP_US: i64 = 500_000;
/// How far a packet's time can run ahead of frames still to come (B-frames are shown out of order).
const REORDER_US: i64 = 1_000_000;
/// Faces are looked for at most this often: once per burst (each look costs the detector a while).
const FACE_GAP_US: i64 = 1_000_000;

pub const CANT_READ: &str = "Backsight can't read this video.";
pub const TURNED: &str = "This video is stored turned, which Backsight can't crop yet.";

/// How a short is framed: its shape, whether the crop follows the action and how (the kind of
/// video's [`Mode`]), and the webcam's box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Framing {
    pub shape: Aspect,
    pub follow: bool,
    pub facecam: Option<Facecam>,
    pub mode: Mode,
    /// The game's still overlay from earlier shorts (ADR 0022), left out from the first second.
    pub hud: Option<Hud>,
}

impl From<Aspect> for Framing {
    /// Centred, no webcam.
    fn from(shape: Aspect) -> Self {
        Framing { shape, follow: false, facecam: None, mode: Mode::Action, hud: None }
    }
}

/// A short's size for `shape`: always 1080 wide.
pub fn phone_size(shape: Aspect) -> (u32, u32) {
    (WIDTH, WIDTH / shape.w * shape.h)
}

/// The H.264 encoder of `encoder_id`'s hardware family (NVENC, Quick Sync, AMF); x264 for any other.
pub fn h264_for(encoder_id: &str) -> &'static VideoEncoder {
    let c = Catalog::get();
    let family = c.video_encoder(encoder_id).filter(|e| e.hardware).map(|e| e.family.as_str());
    c.video_encoders
        .iter()
        .find(|e| e.codec == "h264" && Some(e.family.as_str()) == family)
        .or_else(|| c.video_encoder("x264"))
        .expect("content/encoders.json has x264")
}

/// Refuses, in plain words, a file Backsight can't make a short from, before any work starts.
pub fn check(src: &Path) -> Result<()> {
    let input = open_input(src).map_err(|e| {
        tracing::warn!("short: {e}");
        CANT_READ.to_owned()
    })?;
    let (vi, _) = input.find_best_stream(ffi::AVMEDIA_TYPE_VIDEO).ok().flatten().ok_or(CANT_READ)?;
    let par = input.streams()[vi].codecpar();
    // Errors that trying again (or with x264) can't fix, said plainly before any encoding.
    if par.color_trc == ffi::AVCOL_TRC_ARIB_STD_B67 {
        return Err("This video is HDR (HLG, as phones record it), which Backsight can't make shorts from yet.".into());
    }
    let size = |v: i32| u32::try_from(v).unwrap_or(0);
    if vertical_crop(size(par.width), size(par.height), Aspect::TALL).is_none() {
        return Err("This video is too small to make a short from.".into());
    }
    if input.streams()[vi].guess_framerate().and_then(whole_fps).is_none() {
        return Err("Backsight can't tell this video's frame rate, so it can't make a short from it.".into());
    }
    // SAFETY: FFmpeg keeps `nb_coded_side_data` entries at `coded_side_data` while `input` is open.
    let matrix = unsafe {
        ffi::av_packet_side_data_get(par.coded_side_data, par.nb_coded_side_data, ffi::AV_PKT_DATA_DISPLAYMATRIX)
    };
    // SAFETY: a non-null entry of that list; a display matrix is nine i32 (36 bytes).
    let degrees = unsafe {
        (!matrix.is_null() && (*matrix).size >= 36).then(|| ffi::av_display_rotation_get((*matrix).data.cast::<i32>()))
    };
    if degrees.is_some_and(|d| !d.is_nan() && (d.round() as i64).rem_euclid(360) != 0) {
        return Err(TURNED.into());
    }
    if let Some(s) = input.streams().iter().find(|s| s.codecpar().codec_type == ffi::AVMEDIA_TYPE_AUDIO) {
        let id = s.codecpar().codec_id;
        if let Some(refusal) = sound_refusal(id, AVCodec::find_decoder(id).is_some()) {
            return Err(refusal.into());
        }
    }
    Ok(())
}

/// Why a short can't be made from sound in codec `id`, if it can't.
fn sound_refusal(id: ffi::AVCodecID, decodable: bool) -> Option<&'static str> {
    match id {
        ffi::AV_CODEC_ID_MP3 => Some("This file's sound is MP3, which Backsight can't read yet."),
        ffi::AV_CODEC_ID_AC3 | ffi::AV_CODEC_ID_EAC3 => {
            Some("This file's sound is AC-3, which Backsight can't read yet.")
        }
        _ if !decodable => Some("This file's sound is in a format Backsight can't read yet."),
        _ => None,
    }
}

/// A short just made.
#[derive(Debug, Clone, PartialEq)]
pub struct Made {
    /// The file written.
    pub path: PathBuf,
    /// The hardware encoder failed and x264 made it instead (the user is told).
    pub x264_instead: bool,
    /// The game's still overlay learned while following the action, to remember for its next shorts.
    pub hud: Option<Hud>,
    /// The game's map from earlier shorts ([`Framing::hud`]) fitted and was used.
    pub knew_hud: bool,
}

/// Makes the short of `start_ms..end_ms` of `src` at `dst` (through `<dst>.part`, renamed when
/// done; ` (2)` if `dst` is taken) and says which file it wrote. `progress` hears the percent of
/// the range done. `framing` is a shape (centred) or a [`Framing`]. `captions` (times from
/// `start_ms`) are burned into the picture. A hardware encoder that fails is tried once more as
/// x264. Never touches `src`.
// shortcut: any failure of a hardware encoder is retried with x264, also a read error that will
// fail again; tell encoder errors apart if retries on broken files cost users time.
pub fn make_short(
    src: &Path,
    dst: &Path,
    encoder: &VideoEncoder,
    (start_ms, end_ms): (u64, u64),
    framing: impl Into<Framing>,
    mut captions: Option<&mut Captions>,
    progress: &mut dyn FnMut(u8),
) -> Result<Made> {
    let framing = framing.into();
    if end_ms <= start_ms || end_ms - start_ms > LONGEST_MS {
        return Err(format!("a short is up to {} s long, not {start_ms}..{end_ms} ms", LONGEST_MS / 1000));
    }
    // The crop's path, measured once: the x264 retry reuses it.
    let mut path = None;
    match encode(src, dst, encoder, (start_ms, end_ms), (framing, &mut path), captions.as_deref_mut(), progress) {
        Err(e) if encoder.id != "x264" => {
            tracing::warn!("short: {} failed ({e}); trying once more with x264", encoder.id);
            let x264 = Catalog::get().video_encoder("x264").ok_or("no x264 in the catalog")?;
            let made = encode(src, dst, x264, (start_ms, end_ms), (framing, &mut path), captions, progress)?;
            let (hud, knew_hud) = path.map_or((None, false), |p| (p.hud, p.knew_hud));
            Ok(Made { path: made, x264_instead: true, hud, knew_hud })
        }
        made => made.map(|made| {
            let (hud, knew_hud) = path.map_or((None, false), |p| (p.hud, p.knew_hud));
            Made { path: made, x264_instead: false, hud, knew_hud }
        }),
    }
}

/// Where a frame at `t_us` goes in a range of `len_us` from `from_us`, at `fps`.
#[derive(Debug, PartialEq)]
enum Slot {
    Before,
    At(i64),
    After,
}

fn slot(t_us: i64, from_us: i64, len_us: i64, fps: u32) -> Slot {
    match t_us - from_us {
        rel if rel < 0 => Slot::Before,
        rel if rel >= len_us => Slot::After,
        rel => Slot::At(rescale(rel, i64::from(fps), 1_000_000, 1, 1)),
    }
}

/// The first audio track's decoder and its resampler to 48 kHz stereo floats.
struct SoundIn {
    stream: usize,
    tb: ffi::AVRational,
    dec: AVCodecContext,
    swr: SwrContext,
    /// The channel count and sample format `swr` reads.
    shape: (i32, i32),
}

fn open_sound(input: &rsmpeg::avformat::AVFormatContextInput) -> Result<Option<SoundIn>> {
    let Some(stream) = input.streams().iter().position(|s| s.codecpar().codec_type == ffi::AVMEDIA_TYPE_AUDIO) else {
        return Ok(None);
    };
    let s = &input.streams()[stream];
    let codec = AVCodec::find_decoder(s.codecpar().codec_id).ok_or("FFmpeg can't decode this sound track")?;
    let mut dec = AVCodecContext::new(&codec);
    dec.apply_codecpar(&s.codecpar()).map_err(|e| e.to_string())?;
    dec.set_pkt_timebase(s.time_base);
    dec.open(None).map_err(|e| format!("can't open the sound decoder: {e}"))?;
    // Downmixes 5.1 (and spreads mono) to stereo.
    let stereo = AVChannelLayout::from_nb_channels(CHANNELS as i32);
    let mut swr =
        SwrContext::new(&stereo, ffi::AV_SAMPLE_FMT_FLT, RATE, &dec.ch_layout, dec.sample_fmt, dec.sample_rate)
            .map_err(|e| format!("can't resample this sound track: {e}"))?;
    swr.init().map_err(|e| format!("can't resample this sound track: {e}"))?;
    let shape = (dec.ch_layout.nb_channels, dec.sample_fmt);
    Ok(Some(SoundIn { stream, tb: s.time_base, dec, swr, shape }))
}

/// How many sample frames of a chunk covering `at..at + n` to skip (before the range or already
/// written), how much silence to write first (a gap after `written`), and how many to keep, so the
/// sound fills `0..total` exactly once.
fn keep(at: i64, n: usize, written: usize, total: usize) -> (usize, usize, usize) {
    let written_i = written as i64;
    let skip = (written_i - at).clamp(0, n as i64) as usize;
    let gap = ((at - written_i).max(0) as usize).min(total - written);
    let take = (n - skip).min(total - written - gap);
    (skip, gap, take)
}

/// How loud sample frame `i` of `total` plays: a [`FADE`] ramp at each end.
fn gain(i: usize, total: usize) -> f32 {
    let edge = (i + 1).min(total.saturating_sub(i)).min(FADE);
    edge as f32 / FADE as f32
}

/// How long the sound waits (sample frames) for a picture `delay` late with `priming` samples of
/// AAC priming: the priming plays first when kept, but the file drops its packet when the picture's
/// first packet decodes later than it (a delay under the priming), and then the sound waits it all.
fn lead(delay: i64, priming: i64) -> i64 {
    if delay >= priming { delay - priming } else { delay.max(0) }
}

/// The short's sound: sample frames from the range's start, faded at both ends, encoded as AAC.
struct Sound {
    session: AudioSession,
    written: usize,
    total: usize,
    /// The AAC encoder's priming, in sample frames.
    priming: i64,
    /// How long the sound waits (sample frames): known once the first video packet is written.
    lead: Option<i64>,
    /// Chunks decoded before then, with where they start.
    waiting: Vec<(i64, Vec<f32>)>,
}

impl Sound {
    fn silence(&mut self, mut n: usize, out: &mut Output) -> Result<()> {
        const ZEROS: [f32; 1024] = [0.0; 1024];
        while n > 0 {
            let k = n.min(ZEROS.len() / CHANNELS);
            self.session.push(&ZEROS[..k * CHANNELS], &mut |p| out.audio(0, &p))?;
            (n, self.written) = (n - k, self.written + k);
        }
        Ok(())
    }

    /// `chunk` (interleaved stereo) starts `at` sample frames after the range's start. Without an
    /// edit list each track starts at 0, so the picture shows the video encoder's reorder delay (the
    /// first packet's pts - dts) late and the sound plays the AAC priming first: the sound waits
    /// out the difference. Encoders don't all report that delay, so it is read off the first packet.
    fn push(&mut self, at: i64, chunk: &mut [f32], out: &mut Output) -> Result<()> {
        if self.lead.is_none() {
            let Some(delay_us) = out.first_delay_us() else {
                self.waiting.push((at, chunk.to_vec()));
                return Ok(());
            };
            self.start(delay_us, out)?;
        }
        self.place(at, chunk, out)
    }

    /// Sets the lead for a picture `delay_us` late and places the chunks waiting for it.
    fn start(&mut self, delay_us: i64, out: &mut Output) -> Result<()> {
        self.lead = Some(lead(rescale(delay_us, i64::from(RATE), 1_000_000, 1, 1), self.priming));
        for (at, mut chunk) in std::mem::take(&mut self.waiting) {
            self.place(at, &mut chunk, out)?;
        }
        Ok(())
    }

    fn place(&mut self, at: i64, chunk: &mut [f32], out: &mut Output) -> Result<()> {
        let at = at + self.lead.unwrap_or(0);
        let (skip, gap, take) = keep(at, chunk.len() / CHANNELS, self.written, self.total);
        self.silence(gap, out)?;
        let part = &mut chunk[skip * CHANNELS..(skip + take) * CHANNELS];
        for (k, frame) in part.as_chunks_mut::<CHANNELS>().0.iter_mut().enumerate() {
            let g = gain(self.written + k, self.total);
            frame.iter_mut().for_each(|v| *v *= g);
        }
        self.session.push(part, &mut |p| out.audio(0, &p))?;
        self.written += take;
        Ok(())
    }

    fn done(&self) -> bool {
        self.written >= self.total
    }

    /// Silence to the end of the range if the track ended early, then the encoder's last packets.
    fn finish(&mut self, out: &mut Output) -> Result<()> {
        if self.lead.is_none() {
            self.start(out.first_delay_us().unwrap_or(0), out)?;
        }
        self.silence(self.total - self.written, out)?;
        self.session.finish(&mut |p| out.audio(0, &p))
    }
}

/// PQ (HDR10) to SDR through lookup tables: [`pq_linear`] per channel, then [`sdr_linear`] per
/// pixel, then [`srgb_encode`] per channel. The slim FFmpeg has no tone-map filter.
struct ToneMap {
    pq: Vec<f32>,
    code: Vec<u16>,
}

impl ToneMap {
    fn new() -> Self {
        let step = |i: usize, steps: usize| i as f32 / (steps - 1) as f32;
        ToneMap {
            pq: (0..PQ_STEPS).map(|i| pq_linear(step(i, PQ_STEPS))).collect(),
            code: (0..CODE_STEPS).map(|i| (srgb_encode(step(i, CODE_STEPS)) * 65535.0).round() as u16).collect(),
        }
    }

    /// One RGB48 pixel, PQ-coded BT.2020 in, sRGB-coded BT.709 out.
    fn pixel(&self, px: [u16; 3]) -> [u16; 3] {
        let lin = px.map(|v| self.pq[usize::from(v >> 6)]);
        sdr_linear(lin).map(|v| self.code[(v * (CODE_STEPS - 1) as f32 + 0.5) as usize])
    }

    fn frame(&self, rgb: &mut AVFrame) {
        let (w, h) = (rgb.width as usize, rgb.height as usize);
        for y in 0..h {
            // SAFETY: `rgb` owns `h` rows of `linesize[0]` bytes at `data[0]`, 2-byte aligned
            // (av_frame_get_buffer), each holding `w` RGB48 pixels; no one else references it.
            let row = unsafe {
                std::slice::from_raw_parts_mut(rgb.data[0].add(y * rgb.linesize[0] as usize).cast::<u16>(), w * 3)
            };
            for px in row.as_chunks_mut::<3>().0 {
                *px = self.pixel(*px);
            }
        }
    }
}

/// An HDR short's in-between RGB frame, its way back to YUV and the tone map.
struct Hdr {
    rgb: AVFrame,
    back: SwsContext,
    map: ToneMap,
}

/// One part of the source frame scaled into one part of the short, with the scaler for the source
/// frames' format and range.
struct Region {
    from: Rect,
    to: Rect,
    /// The game's part, which moves sideways with the action.
    follows: bool,
    sws: Option<(SwsContext, (i32, i32))>,
}

/// Source frames to the encoder's frames at phone size (each part enlarged or shrunk into its
/// place), HDR tone-mapped.
struct Picture {
    regions: Vec<Region>,
    size: (i32, i32),
    hdr: Option<Hdr>,
}

fn scaler((sw, sh, sf): (i32, i32, i32), (dw, dh, df): (i32, i32, i32)) -> Result<SwsContext> {
    SwsContext::get_context(sw, sh, sf, dw, dh, df, ffi::SWS_BICUBIC, None, None, None)
        .ok_or_else(|| "can't scale this video's frames".into())
}

/// Sets swscale's YUV matrix (`SWS_CS_*`) and both sides' ranges (1 full, 0 limited).
fn colours(ctx: &mut SwsContext, matrix: u32, src_full: i32, dst_full: i32) -> Result<()> {
    // SAFETY: `ctx` is a live context; sws_getCoefficients returns a static table for any id.
    let ret = unsafe {
        let t = ffi::sws_getCoefficients(matrix as i32);
        ffi::sws_setColorspaceDetails(ctx.as_mut_ptr(), t, src_full, t, dst_full, 0, 1 << 16, 1 << 16)
    };
    if ret < 0 { Err("can't read this HDR video's colours".into()) } else { Ok(()) }
}

/// `frame`'s plane pointers moved to pixel (`x`, `y`) as av_frame_apply_cropping moves them
/// (libavutil/frame.c): chroma planes (1 and 2) count rows and columns at their own size, and a
/// column is the plane's first component's step. `x` and `y` are even.
fn planes_at(frame: &AVFrame, x: u32, y: u32) -> Result<[*mut u8; 4]> {
    // SAFETY: av_pix_fmt_desc_get returns a static descriptor, or null for an unknown format.
    let desc = unsafe { ffi::av_pix_fmt_desc_get(frame.format).as_ref() }.ok_or("an unknown picture format")?;
    let mut at = [std::ptr::null_mut(); 4];
    for (i, plane) in at.iter_mut().enumerate().take_while(|(i, _)| !frame.data[*i].is_null()) {
        // A paletted picture's plane 1 is its palette, which doesn't move (calc_cropping_offsets).
        if i == 1 && desc.flags & u64::from(ffi::AV_PIX_FMT_FLAG_PAL) != 0 {
            *plane = frame.data[1];
            break;
        }
        let comps = &desc.comp[..usize::from(desc.nb_components).min(4)];
        let comp = comps.iter().find(|c| c.plane == i as i32).ok_or("an unknown picture format")?;
        let (sx, sy) = if i == 1 || i == 2 { (desc.log2_chroma_w, desc.log2_chroma_h) } else { (0, 0) };
        let offset = (y >> sy) as isize * frame.linesize[i] as isize + (x >> sx) as isize * comp.step as isize;
        // SAFETY: (x, y) lies inside the frame ([`framing::layout`] keeps every part inside it), so
        // the offset stays inside plane `i`.
        *plane = unsafe { frame.data[i].offset(offset) };
    }
    Ok(at)
}

impl Picture {
    fn new(hdr: bool, target: &AVFrame, layout: &Layout, (width, height): (u32, u32)) -> Result<Self> {
        let hdr = hdr
            .then(|| -> Result<Hdr> {
                let mut rgb = AVFrame::new();
                rgb.set_format(ffi::AV_PIX_FMT_RGB48LE);
                rgb.set_width(target.width);
                rgb.set_height(target.height);
                rgb.alloc_buffer().map_err(|e| e.to_string())?;
                let size = (target.width, target.height);
                let mut back = scaler((size.0, size.1, rgb.format), (size.0, size.1, target.format))?;
                colours(&mut back, ffi::SWS_CS_ITU709, 1, 0)?;
                Ok(Hdr { rgb, back, map: ToneMap::new() })
            })
            .transpose()?;
        let mut regions = vec![Region { from: layout.game, to: layout.game_to, follows: true, sws: None }];
        if let Some((from, to)) = layout.cam {
            regions.push(Region { from, to, follows: false, sws: None });
        }
        let size = (i32::try_from(width).unwrap_or(0), i32::try_from(height).unwrap_or(0));
        Ok(Picture { regions, size, hdr })
    }

    /// `frame` into `target`, the game's part with its left edge at `game_x`.
    fn convert(&mut self, frame: &AVFrame, target: &mut AVFrame, game_x: u32) -> Result<()> {
        if (frame.width, frame.height) != self.size {
            return Err("the video changes size partway".into());
        }
        let key = (frame.format, frame.color_range);
        let hdr = self.hdr.is_some();
        let dst = match &mut self.hdr {
            Some(h) => &mut h.rgb,
            None => &mut *target,
        };
        for r in &mut self.regions {
            let from = if r.follows { Rect { x: game_x, ..r.from } } else { r.from };
            if r.sws.as_ref().is_none_or(|(_, k)| *k != key) {
                let size = |v: u32| i32::try_from(v).unwrap_or(0);
                let (src, to) = ((size(from.w), size(from.h), frame.format), (size(r.to.w), size(r.to.h), dst.format));
                let mut ctx = scaler(src, to)?;
                if hdr {
                    colours(&mut ctx, ffi::SWS_CS_BT2020, i32::from(frame.color_range == ffi::AVCOL_RANGE_JPEG), 1)?;
                }
                r.sws = Some((ctx, key));
            }
            let (ctx, _) = r.sws.as_mut().expect("set above");
            let (src, out) = (planes_at(frame, from.x, from.y)?, planes_at(dst, r.to.x, r.to.y)?);
            // SAFETY: `ctx` scales `from`'s size in `frame`'s format to `r.to`'s size in `dst`'s; both
            // pointer sets start inside their frames with that much room (layout), and the strides
            // are the frames' own.
            let ret = unsafe {
                ffi::sws_scale(
                    ctx.as_mut_ptr(),
                    src.as_ptr().cast(),
                    frame.linesize.as_ptr(),
                    0,
                    from.h as i32,
                    out.as_ptr(),
                    dst.linesize.as_ptr(),
                )
            };
            if ret < 0 {
                return Err(format!("scaling failed: {}", error_text(ret)));
            }
        }
        if let Some(h) = &mut self.hdr {
            h.map.frame(&mut h.rgb);
            h.back.scale_frame(&h.rgb, 0, h.rgb.height, target).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// Plane 0 of a decoded frame as luma samples: the bytes, the stride, bytes per sample and the
/// shift down to 8 bits. `None` for a picture that isn't YUV in memory.
fn luma(frame: &AVFrame) -> Option<(&[u8], usize, Luma)> {
    // SAFETY: av_pix_fmt_desc_get returns a static descriptor, or null for an unknown format.
    let desc = unsafe { ffi::av_pix_fmt_desc_get(frame.format).as_ref() }?;
    let not_yuv = u64::from(ffi::AV_PIX_FMT_FLAG_RGB | ffi::AV_PIX_FMT_FLAG_HWACCEL | ffi::AV_PIX_FMT_FLAG_PAL);
    let c = desc.comp[0];
    let wide = c.depth > 8;
    if desc.flags & not_yuv != 0 || c.plane != 0 || !(1..=8).contains(&c.step) || frame.linesize[0] <= 0 {
        return None;
    }
    if c.offset < 0 || c.offset + if wide { 2 } else { 1 } > c.step {
        return None;
    }
    let (stride, rows) = (frame.linesize[0] as usize, usize::try_from(frame.height).ok()?);
    // SAFETY: plane 0 of a decoded software frame holds `height` rows of `linesize[0]` bytes, kept
    // while `frame` is borrowed.
    let data = unsafe { std::slice::from_raw_parts(frame.data[0], stride * rows) };
    let at =
        Luma { step: c.step as usize, offset: c.offset as usize, wide, shift: (c.shift + c.depth - 8).max(0) as u32 };
    Some((data, stride, at))
}

/// When the shot changes in the whole of `src` (its frames' times, µs), for learning a short video's
/// style: every frame is decoded and compared with the one before, so it suits videos of a few
/// minutes. A cut is one frame where much of the picture changed and the frames either side
/// changed little: a fast turn in a shooter changes as much, but over several frames (measured on
/// real Valorant shorts against FFmpeg's scene score). Stops early, with what it found, once `stop`
/// is set.
pub fn shot_changes(src: &Path, stop: &std::sync::atomic::AtomicBool) -> Result<Vec<i64>> {
    let mut input = open_input(src)?;
    let (vi, codec) =
        input.find_best_stream(ffi::AVMEDIA_TYPE_VIDEO).map_err(|e| e.to_string())?.ok_or("no video track")?;
    let vtb = input.streams()[vi].time_base;
    let mut dec = AVCodecContext::new(&codec);
    dec.apply_codecpar(&input.streams()[vi].codecpar()).map_err(|e| e.to_string())?;
    let (width, height) = (u32::try_from(dec.width).unwrap_or(0), u32::try_from(dec.height).unwrap_or(0));
    if width == 0 || height == 0 {
        return Err("the video has no size".into());
    }
    dec.set_pkt_timebase(vtb);
    open_with_options(&mut dec, &vec![("threads".into(), "1".into())])?;
    let mut motion = Motion::new(width, height, width, None);
    // The last two frames: their time and the share of the picture that changed.
    let (mut frame, mut cuts, mut before, mut last) = (AVFrame::new(), Vec::new(), 0f32, (0i64, 0f32));
    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let packet = input.read_packet().map_err(|e| format!("reading the video failed: {e}"))?;
        if packet.as_ref().is_some_and(|p| p.stream_index as usize != vi) {
            continue;
        }
        dec.send_packet(packet.as_ref()).map_err(|e| format!("decoding failed: {e}"))?;
        while next_frame(&mut dec, &mut frame)? {
            if frame.best_effort_timestamp == NOPTS {
                continue;
            }
            let at_us = to_us(frame.best_effort_timestamp, vtb);
            let Some((y, stride, at)) = luma(&frame) else { return Err("the picture's format can't be read".into()) };
            motion.sample(y, stride, at);
            let now = motion.share();
            if is_cut(before, last.1, now) {
                cuts.push(last.0);
            }
            (before, last) = (last.1, (at_us, now));
        }
        if packet.is_none() {
            break;
        }
    }
    if is_cut(before, last.1, 0.0) {
        cuts.push(last.0);
    }
    Ok(cuts)
}

/// Whether a frame whose picture changed by `share` (since the one before) starts a new shot, with
/// `before` and `after` the change of the frames either side of it.
fn is_cut(before: f32, share: f32, after: f32) -> bool {
    const CUT_SHARE: f32 = 0.4;
    share > CUT_SHARE && share > 2.0 * before.max(after)
}

/// Seeks to the keyframe before `from_us` (a part `start_ms` into the file) on stream `vi`.
fn seek_before(
    input: &mut AVFormatContextInput,
    vi: usize,
    vtb: ffi::AVRational,
    from_us: i64,
    start_ms: u64,
) -> Result<()> {
    let file_start = if input.start_time == NOPTS { 0 } else { input.start_time };
    // MPEG-TS and FLV have no keyframe index, so a seek can land past the last keyframe before the
    // start (the picture would then begin late): go back the longest keyframe gap, 10 s, and read
    // from the file's start when that is before it (a seek there can also land past the first one).
    let unindexed = ["mpegts", "flv"].iter().any(|n| input.iformat().name().to_bytes().starts_with(n.as_bytes()));
    let seek_us = from_us - if unindexed { 10_000_000 } else { 0 };
    if start_ms > 0 && seek_us > file_start {
        let ts = rescale(seek_us, 1, 1_000_000, vtb.num.into(), vtb.den.into());
        input.seek(vi as i32, ts, ffi::AVSEEK_FLAG_BACKWARD as i32).map_err(|e| format!("can't seek: {e}"))?;
    }
    Ok(())
}

/// The first pass of a short that follows the action: decodes [`BURST_US`] after a keyframe at
/// least every [`BURST_GAP_US`] (skipping the packets between, which nothing decoded needs) and
/// measures where the picture changes ([`Motion`]), leaving out the webcam box `cam`, into the
/// crop's path: one left edge per [`STEP_US`]. Empty (centred) for a picture it can't measure.
/// About a fifth to a third of the cost of decoding the whole part (ADR 0021). Also says how
/// many frames it decoded. `mode` says what is followed: the action, the action without a game's
/// still overlay, near a shooter's crosshair, or the main face.
#[allow(clippy::too_many_arguments)]
pub(crate) fn follow_path(
    src: &Path,
    (from_us, len_us): (i64, i64),
    start_ms: u64,
    (width, height): (u32, u32),
    layout: &Layout,
    cam: Option<Rect>,
    (mode, known): (Mode, Option<Hud>),
    progress: &mut dyn FnMut(u8),
) -> Result<(Follow, usize)> {
    let crop_w = layout.game.w;
    let mut input = open_input(src)?;
    let (vi, codec) =
        input.find_best_stream(ffi::AVMEDIA_TYPE_VIDEO).map_err(|e| e.to_string())?.ok_or("no video track")?;
    let vtb = input.streams()[vi].time_base;
    let mut dec = AVCodecContext::new(&codec);
    dec.apply_codecpar(&input.streams()[vi].codecpar()).map_err(|e| e.to_string())?;
    dec.set_pkt_timebase(vtb);
    open_with_options(&mut dec, &vec![("threads".into(), "1".into())])?;
    seek_before(&mut input, vi, vtb, from_us, start_ms)?;
    let mut motion = Motion::new(width, height, crop_w, cam);
    let knew_hud = known.filter(|_| mode.hud()).is_some_and(|hud| motion.know_hud(hud));
    let steps = (len_us / STEP_US + 2) as usize;
    let mut targets = Vec::with_capacity(steps);
    let mut cuts = Vec::new();
    if mode.hud() {
        motion.record(steps);
    }
    // Faces: where the main face puts the crop at each step looked at (`None`: no face there), and
    // the face followed.
    let mut finder = (mode == Mode::Faces).then(crate::faces::Finder::new).flatten();
    let mut faces = Vec::new();
    let (mut looks, mut face, mut looked) = (Vec::new(), None, None::<i64>);
    let mut frame = AVFrame::new();
    let mut shown = None;
    // Where the burst being read started (and the last one), and whether packets are skipped.
    let (mut burst_from, mut skipping, mut last_burst) = (None, false, None);
    let mut decoded = 0;
    let mut peeked: Option<i64> = None;
    'read: loop {
        let packet = input.read_packet().map_err(|e| format!("reading the video failed: {e}"))?;
        if let Some(p) = packet.as_ref() {
            if p.stream_index as usize != vi {
                continue;
            }
            let ts = if p.pts == NOPTS { p.dts } else { p.pts };
            let at = (ts != NOPTS).then(|| to_us(ts, vtb) - from_us);
            // A new burst can start at a keyframe once the last one is over (in an intra-only video
            // every frame is a keyframe; a burst still runs its whole length).
            if p.flags & ffi::AV_PKT_FLAG_KEY as i32 != 0 && (skipping || burst_from.is_none()) {
                if std::mem::take(&mut skipping) {
                    // SAFETY: a live, open decoder; flushing drops the frames it still holds.
                    unsafe { ffi::avcodec_flush_buffers(dec.as_mut_ptr()) };
                    motion.restart();
                }
                burst_from = None;
                // Closer than BURST_GAP_US to the last burst: this whole group is skipped.
                skipping = at.zip(last_burst).is_some_and(|(at, last)| at >= 0 && at - last < BURST_GAP_US);
                // Its keyframe alone is still decoded, to see a new shot when it starts (encoders put
                // a keyframe at a cut): drained on its own, then the decoder is reset.
                let peek = at.filter(|&at| at < len_us && peeked.is_none_or(|p| at - p >= PEEK_GAP_US));
                if skipping && let Some(at) = peek {
                    peeked = Some(at);
                    dec.send_packet(Some(p)).map_err(|e| format!("decoding failed: {e}"))?;
                    dec.send_packet(None).map_err(|e| format!("decoding failed: {e}"))?;
                    while next_frame(&mut dec, &mut frame)? {
                        decoded += 1;
                        let rel = to_us(frame.best_effort_timestamp, vtb) - from_us;
                        if frame.best_effort_timestamp == NOPTS || !(0..len_us).contains(&rel) {
                            continue;
                        }
                        let Some((y, stride, at)) = luma(&frame) else { continue };
                        motion.sample(y, stride, at);
                        if motion.cut() {
                            cuts.push(rel);
                        }
                    }
                    // SAFETY: a live, open decoder; after draining it must be flushed to take more.
                    unsafe { ffi::avcodec_flush_buffers(dec.as_mut_ptr()) };
                    motion.restart();
                }
            }
            if skipping {
                // Past the end, with room for frames shown in another order: nothing more to measure.
                if at.is_some_and(|at| at >= len_us + REORDER_US) {
                    break;
                }
                continue;
            }
        }
        dec.send_packet(packet.as_ref()).map_err(|e| format!("decoding failed: {e}"))?;
        while next_frame(&mut dec, &mut frame)? {
            decoded += 1;
            if frame.best_effort_timestamp == NOPTS {
                continue;
            }
            let rel = to_us(frame.best_effort_timestamp, vtb) - from_us;
            if rel >= len_us {
                break 'read;
            }
            if rel < 0 {
                continue;
            }
            let from = *burst_from.get_or_insert_with(|| *last_burst.insert(rel));
            if rel - from >= BURST_US {
                skipping = true;
                continue;
            }
            if ((rel / STEP_US) as usize) < targets.len() {
                continue;
            }
            let Some((y, stride, at)) = luma(&frame) else { return Ok((Follow::default(), decoded)) };
            targets.resize((rel / STEP_US) as usize, None);
            targets.push(motion.sample(y, stride, at));
            motion.keep(targets.len() - 1);
            if motion.cut() {
                cuts.push(rel);
                face = None;
                looks.push((targets.len() - 1, None));
            }
            // Looked for on a frame compared with the one just before, so how much a face moves is
            // real (a burst's first frame follows a gap).
            if let Some(f) = finder.as_mut()
                && motion.measured()
                && looked.is_none_or(|l| rel - l >= FACE_GAP_US)
            {
                looked = Some(rel);
                match f.find(y, stride, at, (width, height), &mut faces) {
                    Ok(()) => {
                        // A stacked short shows the webcam on top already; the crop is for the rest.
                        if let Some((c, _)) = layout.cam {
                            faces.retain(|f| !c.contains_centre(*f));
                        }
                        face = framing::pick_face(&faces, |r| motion.moving(r), face);
                        looks.push((targets.len() - 1, face.map(|fc| framing::face_target(fc, width, crop_w))));
                    }
                    Err(e) => {
                        tracing::warn!("short: looking for faces failed ({e}); following the action");
                        finder = None;
                    }
                }
            }
            let percent = (rel * 100 / len_us) as u8;
            if shown != Some(percent) {
                shown = Some(percent);
                progress(percent);
            }
        }
        if packet.is_none() {
            break;
        }
    }
    tracing::info!(
        "short: following the action, {} steps measured, {} new shots at {cuts:?} µs",
        targets.len(),
        cuts.len()
    );
    if mode.hud() {
        let left_out = motion.without_hud(&mut targets);
        tracing::info!("short: {left_out} samples of the game's still overlay left out");
    }
    if mode == Mode::Faces {
        let found = looks.iter().filter(|(_, f)| f.is_some()).count();
        tracing::info!("short: a face to follow at {found} of {} looks", looks.len());
        targets = framing::with_faces(&targets, &looks);
    }
    let range = match mode {
        Mode::Crosshair => framing::crosshair(layout.x_range, layout.game.x, crop_w),
        _ => layout.x_range,
    };
    cuts.sort_unstable();
    let steps: Vec<usize> = cuts.iter().map(|&c| (c / STEP_US) as usize).collect();
    let xs = framing::path(&targets, &steps, width, crop_w, range, layout.game.x);
    let hud = if mode.hud() { motion.learned_hud() } else { None };
    Ok((Follow { xs, cuts_us: cuts, hud, knew_hud }, decoded))
}

/// The decoder's next frame into `frame` (reused, no allocation); false when it wants more input
/// or has given everything.
fn next_frame(dec: &mut AVCodecContext, frame: &mut AVFrame) -> Result<bool> {
    // SAFETY: both come from live rsmpeg wrappers; avcodec_receive_frame unrefs `frame` first.
    match unsafe { ffi::avcodec_receive_frame(dec.as_mut_ptr(), frame.as_mut_ptr()) } {
        0 => Ok(true),
        e if e == ffi::AVERROR(ffi::EAGAIN) || e == ffi::AVERROR_EOF => Ok(false),
        e => Err(format!("decoding failed: {}", error_text(e))),
    }
}

/// The pieces one picture goes through on its way into the short.
struct Frames<'a> {
    shape: Aspect,
    picture: Picture,
    /// The game part's left edge per [`STEP_US`] (empty: `centre_x` throughout).
    path: Follow,
    centre_x: u32,
    enc: VideoSession,
    captions: Option<&'a mut Captions>,
}

impl Frames<'_> {
    /// Crops, converts and captions `frame` (`rel_us` into the part) and encodes it at slot `pts`.
    fn put(&mut self, frame: &AVFrame, pts: i64, rel_us: i64, out: &mut Output) -> Result<()> {
        let x = framing::x_at(&self.path, rel_us).unwrap_or(self.centre_x);
        self.picture.convert(frame, self.enc.frame_mut()?, x)?;
        if let Some(c) = self.captions.as_deref_mut() {
            let (w, h) = phone_size(self.shape);
            c.burn(&mut self.enc.planes_mut()?, w as usize, h as usize, rel_us, false);
        }
        self.enc.send(pts, &mut |p| out.video(&p))
    }
}

/// The short profile's option values and FFmpeg options for a short `len_ms` long with
/// `audio_kbps` of sound. A long short's bitrate and its cap are both lowered to what keeps the file
/// under the profile's size cap with a sixth to spare: the cap (`maxrate`, with the profile's
/// buffer) bounds how far the encoder can run over, so the size holds whatever the picture.
fn short_settings(profile: &ShortProfile, len_ms: u64, audio_kbps: i64) -> (EncoderOptions, Vec<(String, String)>) {
    let mut values = profile.values.clone();
    let mut ffmpeg: Vec<(String, String)> = profile.ffmpeg.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    // Bits per millisecond are kbps.
    let budget = ((profile.max_megabytes * 8_000_000 * 5 / 6 / len_ms) as i64 - audio_kbps).max(1_000);
    if values.get("bitrate").and_then(toml::Value::as_integer).is_some_and(|kbps| budget < kbps) {
        for id in ["bitrate", "max_bitrate"] {
            values.insert(id.into(), toml::Value::Integer(budget));
        }
        for (k, v) in &mut ffmpeg {
            if k == "maxrate" {
                *v = (budget * 1000).to_string();
            }
        }
    }
    (values, ffmpeg)
}

fn encode(
    src: &Path,
    dst: &Path,
    encoder: &VideoEncoder,
    (start_ms, end_ms): (u64, u64),
    (framing, path): (Framing, &mut Option<Follow>),
    captions: Option<&mut Captions>,
    progress: &mut dyn FnMut(u8),
) -> Result<PathBuf> {
    let shape = framing.shape;
    let c = Catalog::get();
    let mut input = open_input(src)?;
    let file_start = if input.start_time == NOPTS { 0 } else { input.start_time };
    // A range past the end stops at the end.
    let end_ms = if input.duration > 0 { end_ms.min(input.duration as u64 / 1000) } else { end_ms };
    if end_ms <= start_ms {
        return Err("the part picked starts after the video ends".into());
    }
    let from_us = file_start + start_ms as i64 * 1000;
    let len_us = (end_ms - start_ms) as i64 * 1000;

    let (vi, codec) =
        input.find_best_stream(ffi::AVMEDIA_TYPE_VIDEO).map_err(|e| e.to_string())?.ok_or("no video track")?;
    let size = |v: i32| u32::try_from(v).unwrap_or(0);
    let mut vdec = AVCodecContext::new(&codec);
    let (vtb, frame_size, fps, hdr) = {
        let s = &input.streams()[vi];
        let par = s.codecpar();
        let fps = s.guess_framerate().and_then(whole_fps).ok_or("the video has no frame rate")?;
        vdec.apply_codecpar(&par).map_err(|e| e.to_string())?;
        let hdr = par.color_trc == ffi::AVCOL_TRC_SMPTE2084;
        (s.time_base, (size(par.width), size(par.height)), fps.min(MAX_FPS), hdr)
    };
    let cam = framing.facecam.and_then(|f| f.pixels(frame_size.0, frame_size.1));
    let layout = framing::layout(frame_size.0, frame_size.1, phone_size(shape), shape, cam)
        .ok_or("the video is too small to crop")?;
    vdec.set_pkt_timebase(vtb);
    // One thread: the job's process runs in background mode, FFmpeg's own threads would compete.
    open_with_options(&mut vdec, &vec![("threads".into(), "1".into())])?;
    let mut sound_in = open_sound(&input)?;
    // Nothing to follow when the game's part can't move (an upright video, a webcam leaving no room).
    // A talking or IRL video follows faces also with "Follow the action" off: that is what its kind
    // is chosen for. A shooter's crop with it off stays centred, near where it would lean anyway.
    let measure =
        (framing.follow || framing.mode == Mode::Faces) && path.is_none() && layout.x_range.0 < layout.x_range.1;
    let first = if measure { FIRST_PASS } else { 0 };
    if measure {
        let mut told = None;
        let mut first_progress = |p: u8| {
            let p = (u16::from(p) * u16::from(FIRST_PASS) / 100) as u8;
            if told.replace(p) != Some(p) {
                progress(p);
            }
        };
        let range = (from_us, len_us);
        let measured = follow_path(
            src,
            range,
            start_ms,
            frame_size,
            &layout,
            cam,
            (framing.mode, framing.hud),
            &mut first_progress,
        );
        *path = Some(measured.map(|(p, _)| p).unwrap_or_else(|e| {
            tracing::warn!("short: can't follow the action ({e}); centred");
            Follow::default()
        }));
    }
    let path = path.clone().unwrap_or_default();

    let mut container = c.container("mp4").ok_or("no MP4 in the catalog")?.clone();
    container.muxer_options = c.short_profile.muxer_options.clone();
    let global = needs_global_header(&container);
    let aac = c.audio_encoder("aac").ok_or("no AAC in the catalog")?;
    let aac_values = resolve(&aac.options, None);
    let audio_kbps = aac_values.get("bitrate").and_then(toml::Value::as_integer).unwrap_or(320);
    let (profile, extra) = short_settings(&c.short_profile, (end_ms - start_ms).max(1), audio_kbps);
    let values = resolve(&c.video_options(encoder), Some(&profile));
    let mut enc = VideoSession::open_with_extra(encoder, &values, &extra, phone_size(shape), fps, global)?;
    let mut sound = match sound_in {
        Some(_) => {
            let session = AudioSession::open(aac, &aac_values, RATE as u32, CHANNELS as u8, global)?;
            let total = rescale(len_us, i64::from(RATE), 1_000_000, 1, 1) as usize;
            let priming = i64::from(session.params().codecpar.initial_padding);
            Some(Sound { session, written: 0, total, priming, lead: None, waiting: Vec::new() })
        }
        None => None,
    };
    let audio: Vec<StreamParams> = sound.iter().map(|s| s.session.params()).collect();
    let mux = Muxer::create(dst, &container, &enc.params(), &audio.iter().collect::<Vec<_>>())?;
    let mut out = Output::new(mux);
    let picture = Picture::new(hdr, enc.frame_mut()?, &layout, frame_size)?;
    seek_before(&mut input, vi, vtb, from_us, start_ms)?;

    let mut frames = Frames { shape, picture, path, centre_x: layout.game.x, enc, captions };
    let mut frame = AVFrame::new();
    // The last frame before the part: still on screen at its start when the next comes later.
    let (mut before, mut has_before) = (AVFrame::new(), false);
    let mut samples = Vec::new();
    let (mut last_pts, mut shown, mut next_at, mut origin) = (None, None, None, None);
    let (mut video_done, mut audio_done) = (false, sound.is_none());
    loop {
        // shortcut: rsmpeg allocates each read packet (a small struct; the data is FFmpeg's pool),
        // read into one reused packet with av_read_frame if a profile shows it.
        let packet = input.read_packet().map_err(|e| format!("reading the video failed: {e}"))?;
        let index = packet.as_ref().map(|p| p.stream_index as usize);
        if !video_done && index.is_none_or(|i| i == vi) {
            vdec.send_packet(packet.as_ref()).map_err(|e| format!("decoding failed: {e}"))?;
            while next_frame(&mut vdec, &mut frame)? {
                if frame.best_effort_timestamp == NOPTS {
                    continue;
                }
                let t = to_us(frame.best_effort_timestamp, vtb);
                match slot(t, from_us, len_us, fps) {
                    Slot::Before => {
                        std::mem::swap(&mut frame, &mut before);
                        has_before = true;
                    }
                    Slot::After => {
                        video_done = true;
                        break;
                    }
                    // Two frames in one slot (a faster source): keep the first.
                    Slot::At(pts) if last_pts.is_some_and(|last| pts <= last) => {}
                    Slot::At(pts) => {
                        last_pts = Some(pts);
                        // The picture starts at 0, so it is late by exactly the reorder delay that
                        // [`Sound::push`] makes the sound wait: from the first frame's slot when that
                        // is 0 or 1, else (a still screen the recording skipped) the frame before the
                        // part fills the start.
                        // Every slot up to it, as the screen showed it: a gap at the start would make the
                        // encoder start its timing late.
                        if origin.is_none() && pts > 1 && has_before {
                            for p in 0..pts {
                                frames.put(&before, p, rescale(p, 1_000_000, i64::from(fps), 1, 1), &mut out)?;
                            }
                            origin = Some(0);
                        }
                        let pts = pts - *origin.get_or_insert(pts.min(1));
                        frames.put(&frame, pts, t - from_us, &mut out)?;
                        let percent = first + ((t - from_us) * i64::from(100 - first) / len_us) as u8;
                        if shown != Some(percent) {
                            shown = Some(percent);
                            progress(percent);
                        }
                    }
                }
            }
            video_done |= packet.is_none();
        }
        if let (Some(a), Some(s)) = (sound_in.as_mut(), sound.as_mut())
            && !audio_done
            && index.is_none_or(|i| i == a.stream)
        {
            a.dec.send_packet(packet.as_ref()).map_err(|e| format!("decoding the sound failed: {e}"))?;
            while next_frame(&mut a.dec, &mut frame)? {
                // The first frame places the sound; the rest follow on without gaps.
                let at = match next_at {
                    Some(at) => at,
                    None if frame.best_effort_timestamp == NOPTS => continue,
                    None => {
                        rescale(to_us(frame.best_effort_timestamp, a.tb) - from_us, i64::from(RATE), 1_000_000, 1, 1)
                    }
                };
                samples.clear();
                let n = resample(&mut a.swr, Some(&frame), a.shape, CHANNELS, &mut samples)?;
                s.push(at, &mut samples, &mut out)?;
                next_at = Some(at + n as i64);
                if s.done() {
                    audio_done = true;
                    break;
                }
            }
            audio_done |= packet.is_none();
        }
        if let Some(e) = out.take_failed() {
            return Err(e);
        }
        if packet.is_none() || (video_done && audio_done) {
            break;
        }
    }
    frames.enc.finish(&mut |p| out.video(&p))?;
    if let Some(s) = sound.as_mut() {
        s.finish(&mut out)?;
    }
    let made = out.finish()?;
    progress(100);
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_is_one_sudden_change_not_a_fast_turn() {
        assert!(is_cut(0.0, 0.54, 0.0), "a cut in a real short");
        assert!(!is_cut(0.3, 0.52, 0.4), "a fast turn: changes over several frames");
        assert!(!is_cut(0.0, 0.3, 0.0), "too little changed");
        assert!(!is_cut(0.0, 0.5, 0.26), "the next frame changed a lot too");
    }

    /// 6 s of a dark 640×360 picture at 30 fps, a keyframe every 2 s (x264's default here), with
    /// a bright block moving right along the right side.
    fn moving_block_clip(path: &Path) -> PathBuf {
        let c = Catalog::get();
        let container = Catalog::clip_container(c.container("mp4").unwrap());
        let x264 = c.video_encoder("x264").unwrap();
        let mut video = VideoSession::open(x264, &resolve(&c.video_options(x264), None), 640, 360, 30, true).unwrap();
        let mut mux = Muxer::create(path, &container, &video.params(), &[]).unwrap();
        for i in 0..180usize {
            let bx = 420 + i;
            for (n, (data, stride)) in video.planes_mut().unwrap().into_iter().flatten().enumerate() {
                for (row, line) in data.chunks_mut(stride).enumerate() {
                    for (x, p) in line.iter_mut().enumerate() {
                        let block = n == 0 && (160..200).contains(&row) && (bx..bx + 40).contains(&x);
                        *p = if n > 0 {
                            128
                        } else if block {
                            235
                        } else {
                            16
                        };
                    }
                }
            }
            video.send(i as i64, &mut |p| mux.write(crate::mux::Track::Video, &p).unwrap()).unwrap();
        }
        video.finish(&mut |p| mux.write(crate::mux::Track::Video, &p).unwrap()).unwrap();
        mux.finish().unwrap()
    }

    #[test]
    fn the_first_pass_decodes_only_bursts_and_still_follows() {
        let d = std::env::temp_dir().join(format!("backsight-first-pass-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let src = moving_block_clip(&d.join("block.mp4"));
        let layout = framing::layout(640, 360, phone_size(Aspect::TALL), Aspect::TALL, None).unwrap();
        let (path, decoded) =
            follow_path(&src, (0, 6_000_000), 0, (640, 360), &layout, None, (Mode::Action, None), &mut |_| {}).unwrap();
        assert!(decoded <= 180 / 4, "bursts only: {decoded} of 180 frames decoded");
        assert!(decoded >= 3 * 7, "each of the 3 keyframe groups gets its burst: {decoded}");
        for s in [0.5f32, 2.2, 4.2] {
            let (x, block) = (framing::x_at(&path, (s * 1e6) as i64).unwrap() as f32, 420.0 + s * 30.0);
            assert!(x <= block && block + 40.0 <= x + layout.game.w as f32, "{s} s: block at {block}, crop at {x}");
        }
        // Every frame a keyframe (as in MJPEG or ProRes): a burst still runs its whole length.
        let intra = d.join("intra.mp4");
        let ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/ffmpeg/bin/ffmpeg.exe");
        let made = std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(&src)
            .args(["-c:v", "libx264", "-g", "1"])
            .arg(&intra)
            .status()
            .unwrap();
        assert!(made.success());
        let (path, decoded) =
            follow_path(&intra, (0, 6_000_000), 0, (640, 360), &layout, None, (Mode::Action, None), &mut |_| {})
                .unwrap();
        assert!((3 * 7..=180 / 3).contains(&decoded), "bursts of several frames: {decoded}");
        assert!(framing::x_at(&path, 500_000).unwrap() > layout.game.x + 100, "followed, not centred");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn shorts_are_full_phone_size() {
        assert_eq!(phone_size(Aspect::from_setting("9:16")), (1080, 1920));
        assert_eq!(phone_size(Aspect::from_setting("4:5")), (1080, 1350));
        assert_eq!(phone_size(Aspect::from_setting("1:1")), (1080, 1080));
    }

    #[test]
    fn the_h264_encoder_of_the_users_family_or_x264() {
        assert_eq!(h264_for("nvenc-hevc").id, "nvenc-h264");
        assert_eq!(h264_for("nvenc-av1").id, "nvenc-h264");
        assert_eq!(h264_for("qsv-av1").id, "qsv-h264");
        assert_eq!(h264_for("amf-hevc").id, "amf-h264");
        assert_eq!(h264_for("x265").id, "x264");
        assert_eq!(h264_for("svt-av1").id, "x264");
        assert_eq!(h264_for("gone").id, "x264");
    }

    #[test]
    fn frames_land_in_slots_from_the_range_start() {
        // A 2 s range from 10 s at 60 fps.
        let s = |t_us| slot(t_us, 10_000_000, 2_000_000, 60);
        assert_eq!(s(9_999_999), Slot::Before);
        assert_eq!(s(10_000_000), Slot::At(0));
        assert_eq!(s(10_016_667), Slot::At(1));
        assert_eq!(s(11_983_333), Slot::At(119));
        assert_eq!(s(12_000_000), Slot::After);
        // 144 fps into 60 fps slots: about 2 of every 5 frames share a slot and are left out.
        let slots: Vec<_> = (0..144)
            .filter_map(|i| match slot(i * 1_000_000 / 144, 0, 1_000_000, 60) {
                Slot::At(p) => Some(p),
                _ => None,
            })
            .collect();
        let mut kept = slots.clone();
        kept.dedup();
        // Rounded to the nearest slot, so the last frames round up to slot 60.
        assert_eq!(kept, (0..=60).collect::<Vec<_>>(), "every slot once, none skipped");
        assert!(slots.len() > kept.len() * 2, "doubles are left out");
    }

    #[test]
    fn sound_fills_the_range_once() {
        // Starts before the range: the first 100 are cut.
        assert_eq!(keep(-100, 1024, 0, 48_000), (100, 0, 924));
        // Follows on exactly.
        assert_eq!(keep(924, 1024, 924, 48_000), (0, 0, 1024));
        // Starts late: silence first.
        assert_eq!(keep(500, 1024, 0, 48_000), (0, 500, 1024));
        // The last chunk is cut at the end.
        assert_eq!(keep(47_500, 1024, 47_500, 48_000), (0, 0, 500));
        assert_eq!(keep(48_000, 1024, 48_000, 48_000), (0, 0, 0));
        // A gap past the end is only silence up to it.
        assert_eq!(keep(60_000, 1024, 47_000, 48_000), (0, 1000, 0));
    }

    #[test]
    fn the_sound_waits_for_the_picture() {
        assert_eq!(lead(3_200, 1_024), 2_176, "2 B-frames at 30 fps: the priming plays first");
        assert_eq!(lead(800, 1_024), 800, "1 frame at 60 fps: the priming packet is dropped");
        assert_eq!(lead(1_024, 1_024), 0);
        assert_eq!(lead(0, 1_024), 0, "no B-frames");
    }

    #[test]
    fn sound_fades_in_and_out_over_10_ms() {
        let total = 48_000;
        assert!(gain(0, total) > 0.0 && gain(0, total) < 0.01, "starts near silent");
        assert!(gain(FADE / 2, total) > 0.4 && gain(FADE / 2, total) < 0.6, "halfway at 5 ms");
        assert_eq!(gain(FADE - 1, total), 1.0, "full after 10 ms");
        assert_eq!(gain(total / 2, total), 1.0);
        assert_eq!(gain(total - FADE, total), 1.0);
        assert!(gain(total - 1, total) < 0.01, "ends near silent");
        let ramp: Vec<f32> = (0..FADE).map(|i| gain(i, total)).collect();
        assert!(ramp.windows(2).all(|w| w[0] < w[1]), "rises smoothly");
        assert_eq!(gain(0, 1), 1.0 / FADE as f32, "a tiny range doesn't panic");
    }

    #[test]
    fn the_tone_map_table_matches_the_formula() {
        let map = ToneMap::new();
        for px in [[0u16, 0, 0], [32_768, 32_768, 32_768], [65_535, 0, 0], [40_000, 30_000, 20_000], [65_535; 3]] {
            let exact = sdr_linear(px.map(|v| pq_linear(f32::from(v >> 6) / 1023.0))).map(srgb_encode);
            let table = map.pixel(px).map(|v| f32::from(v) / 65535.0);
            for (a, b) in exact.iter().zip(table) {
                assert!((a - b).abs() < 1.0 / 255.0, "{px:?}: {exact:?} vs {table:?}");
            }
        }
        assert_eq!(map.pixel([0; 3]), [0; 3], "black stays black");
    }

    #[test]
    fn mp3_and_ac3_sound_are_refused_plainly() {
        assert_eq!(
            sound_refusal(ffi::AV_CODEC_ID_MP3, true),
            Some("This file's sound is MP3, which Backsight can't read yet.")
        );
        assert!(sound_refusal(ffi::AV_CODEC_ID_AC3, false).unwrap().contains("AC-3"));
        assert!(sound_refusal(ffi::AV_CODEC_ID_EAC3, true).unwrap().contains("AC-3"));
        assert!(sound_refusal(ffi::AV_CODEC_ID_PCM_ALAW, false).is_some(), "anything else it can't decode");
        assert_eq!(sound_refusal(ffi::AV_CODEC_ID_AAC, true), None);
        assert_eq!(sound_refusal(ffi::AV_CODEC_ID_OPUS, true), None);
    }

    #[test]
    fn the_short_profile_caps_the_rate_for_every_h264_encoder() {
        let c = Catalog::get();
        for id in ["nvenc-h264", "qsv-h264", "amf-h264", "x264"] {
            let e = c.video_encoder(id).unwrap();
            let values = resolve(&c.video_options(e), Some(&c.short_profile.values));
            let opts = crate::options::video_options(e, &values, 60);
            assert!(opts.contains(&("b".into(), "12000000".into())), "{id}: about 12 Mbps: {opts:?}");
        }
        assert_eq!(c.short_profile.ffmpeg.get("maxrate").map(String::as_str), Some("25000000"));
        assert_eq!(c.short_profile.muxer_options.get("use_editlist").map(String::as_str), Some("0"));
    }

    #[test]
    fn a_long_short_gets_a_lower_bitrate_so_it_stays_under_300_mb() {
        let p = &Catalog::get().short_profile;
        assert_eq!(p.max_megabytes, 300);
        let kbps = |len_ms| short_settings(p, len_ms, 192).0["bitrate"].as_integer().unwrap();
        assert_eq!(kbps(30_000), 12_000, "a usual short keeps the profile's rate");
        assert_eq!(kbps(120_000), 12_000);
        let long = kbps(180_000);
        assert!(long < 12_000, "3 minutes: lowered, {long}");
        // Video and sound at their average for 3 minutes, with a sixth of the cap still spare.
        let bytes = (long + 192) as u64 * 1000 / 8 * 180;
        assert!(bytes <= 250_000_000, "{bytes} bytes");
        assert!(bytes > 240_000_000, "but not lowered more than needed: {bytes}");
        // The cap comes down too, so a busy picture can't run past the size.
        let (values, ffmpeg) = short_settings(p, 180_000, 192);
        assert_eq!(values["max_bitrate"].as_integer(), Some(long));
        assert!(ffmpeg.contains(&("maxrate".into(), (long * 1000).to_string())), "{ffmpeg:?}");
        assert!(ffmpeg.contains(&("bufsize".into(), "25000000".into())), "the buffer stays");
        let (values, ffmpeg) = short_settings(p, 30_000, 192);
        assert_eq!((values, ffmpeg.contains(&("maxrate".into(), "25000000".into()))), (p.values.clone(), true));
        // The lowered rate reaches the encoder.
        let x264 = Catalog::get().video_encoder("x264").unwrap();
        let opts = crate::options::video_options(
            x264,
            &resolve(&Catalog::get().video_options(x264), Some(&short_settings(p, 180_000, 192).0)),
            60,
        );
        assert!(opts.contains(&("b".into(), format!("{}", long * 1000))), "{opts:?}");
    }
}
