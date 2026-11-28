//! Vertical clips (9:16, 4:5 or 1:1) made from a saved clip: decode, crop the centre, encode, copy the audio
//! (ADR 0015). Part of the FFmpeg edge; runs after the save, never in the capture path.

use crate::{
    burn::Captions,
    catalog::{Container, VideoEncoder},
    ffmpeg::open_with_options,
    media::open_input,
    mux::{Muxer, Track, needs_global_header},
    session::{Encoded, Result, StreamParams, VideoSession, rescale, to_us},
};
use backsight_config::EncoderOptions;
use rsmpeg::{
    avcodec::{AVCodecContext, AVCodecParameters},
    avutil::AVFrame,
    error::RsmpegError,
    ffi,
    swscale::SwsContext,
};
use std::path::{Path, PathBuf};

/// Vertical clips are never wider than this; wider crops are scaled down to it.
const MAX_WIDTH: u32 = 1080;
/// `AV_NOPTS_VALUE` (a macro bindgen skips).
pub(crate) const NOPTS: i64 = i64::MIN;

/// The shape of a vertical clip, width to height: 9:16 (tall), 4:5 or 1:1 (square).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aspect {
    pub w: u32,
    pub h: u32,
}

impl Aspect {
    pub const TALL: Aspect = Aspect { w: 9, h: 16 };

    /// The `replay.tall_shape` setting (`"9:16"`, `"4:5"`, `"1:1"`). Anything else (a hand-edited
    /// file) is 9:16.
    pub fn from_setting(value: &str) -> Aspect {
        match value {
            "4:5" => Aspect { w: 4, h: 5 },
            "1:1" => Aspect { w: 1, h: 1 },
            _ => Aspect::TALL,
        }
    }
}

/// The part of a frame a vertical clip shows, and the size it is encoded at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerticalCrop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub out_width: u32,
    pub out_height: u32,
}

/// The centred crop of a `width`×`height` frame in exactly the `shape`: as big as fits, with even
/// sides (4:2:0 chroma). Kept at that size up to 1080 wide, scaled down to 1080 wide above that
/// (1080×1920, 1080×1350, 1080×1080); never enlarged. Offsets are even. `None` when the frame is
/// too small to be worth it.
pub fn vertical_crop(width: u32, height: u32, shape: Aspect) -> Option<VerticalCrop> {
    // `unit` even, so both sides are even whatever the shape.
    let unit = (width / shape.w).min(height / shape.h) & !1;
    let (wide, tall) = (unit * shape.w, unit * shape.h);
    if tall < 64 {
        return None;
    }
    let (out_width, out_height) =
        if wide > MAX_WIDTH { (MAX_WIDTH, MAX_WIDTH / shape.w * shape.h) } else { (wide, tall) };
    Some(VerticalCrop {
        x: ((width - wide) / 2) & !1,
        y: ((height - tall) / 2) & !1,
        width: wide,
        height: tall,
        out_width,
        out_height,
    })
}

/// Cuts a decoded frame down to `c` (from [`vertical_crop`] of this frame's size) without copying.
pub(crate) fn crop_frame(frame: &mut AVFrame, c: &VerticalCrop) -> Result<()> {
    // SAFETY: a software frame we own; the crop lies inside it (vertical_crop), so
    // av_frame_apply_cropping only moves the plane pointers and shrinks width and height.
    let ret = unsafe {
        let f = frame.as_mut_ptr();
        (*f).crop_left = c.x as usize;
        (*f).crop_top = c.y as usize;
        (*f).crop_right = (frame.width as u32 - c.x - c.width) as usize;
        (*f).crop_bottom = (frame.height as u32 - c.y - c.height) as usize;
        ffi::av_frame_apply_cropping(f, ffi::AV_FRAME_CROP_UNALIGNED)
    };
    if ret < 0 {
        return Err(format!("cropping failed ({ret})"));
    }
    Ok(())
}

/// A frame rate rounded to whole frames per second (at least 1); `None` when there is none.
pub(crate) fn whole_fps(r: ffi::AVRational) -> Option<u32> {
    (r.num > 0 && r.den > 0).then(|| {
        let fps = (i64::from(r.num) + i64::from(r.den) / 2) / i64::from(r.den);
        u32::try_from(fps).unwrap_or(0).max(1)
    })
}

/// An audio packet read before the first video packet was written (see [`Output::video`]).
struct Held {
    track: usize,
    data: Vec<u8>,
    pts_us: i64,
    dts_us: i64,
    duration_us: i64,
    keyframe: bool,
}

/// The file being written. Audio waits for the first video packet, because the muxer starts the
/// file's clock at the first packet it gets; audio from before that is dropped.
pub(crate) struct Output {
    mux: Muxer,
    held: Option<Vec<Held>>,
    failed: Option<String>,
    /// The first video packet's pts - dts: how late the picture starts without an edit list.
    first_delay_us: Option<i64>,
}

impl Output {
    pub(crate) fn new(mux: Muxer) -> Self {
        Output { mux, held: Some(Vec::new()), failed: None, first_delay_us: None }
    }

    /// The first write that failed since the last call.
    pub(crate) fn take_failed(&mut self) -> Option<String> {
        self.failed.take()
    }

    /// Finishes the file, unless a write failed or no video was written.
    pub(crate) fn finish(self) -> Result<PathBuf> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        if self.held.is_some() {
            return Err("the clip has no frames".into());
        }
        self.mux.finish()
    }

    /// The first video packet's pts - dts, once one is written.
    pub(crate) fn first_delay_us(&self) -> Option<i64> {
        self.first_delay_us
    }

    pub(crate) fn video(&mut self, p: &Encoded) {
        self.first_delay_us.get_or_insert(p.pts_us - p.dts_us);
        let held = self.held.take();
        let mut written = self.mux.write(Track::Video, p);
        for h in held.into_iter().flatten().filter(|h| h.dts_us >= p.dts_us) {
            let e = Encoded {
                data: &h.data,
                pts_us: h.pts_us,
                dts_us: h.dts_us,
                duration_us: h.duration_us,
                keyframe: h.keyframe,
            };
            written = written.and_then(|()| self.mux.write(Track::Audio(h.track), &e));
        }
        if let Err(e) = written {
            self.failed.get_or_insert(e);
        }
    }

    pub(crate) fn audio(&mut self, track: usize, p: &Encoded) {
        match &mut self.held {
            Some(held) => held.push(Held {
                track,
                data: p.data.to_vec(),
                pts_us: p.pts_us,
                dts_us: p.dts_us,
                duration_us: p.duration_us,
                keyframe: p.keyframe,
            }),
            None => {
                if let Err(e) = self.mux.write(Track::Audio(track), p) {
                    self.failed.get_or_insert(e);
                }
            }
        }
    }
}

/// Makes a vertical copy of the clip `src` at `dst` (through `<dst>.part`, renamed when done; ` (2)`
/// if `dst` is taken) and returns the file written. Video is decoded on this thread only, cropped
/// to `shape` with [`vertical_crop`] and encoded with `encoder` and `values`; HDR clips stay HDR. `captions`
/// are burned into the picture. Every audio track is copied unchanged.
pub fn make_vertical(
    src: &Path,
    dst: &Path,
    container: &Container,
    encoder: &VideoEncoder,
    values: &EncoderOptions,
    shape: Aspect,
    mut captions: Option<&mut Captions>,
) -> Result<PathBuf> {
    let mut input = open_input(src)?;
    // Caption times count from the file's start, as the captions process reads it.
    let start_us = if input.start_time == NOPTS { 0 } else { input.start_time };
    let (vi, codec) =
        input.find_best_stream(ffi::AVMEDIA_TYPE_VIDEO).map_err(|e| e.to_string())?.ok_or("no video track")?;
    let size = |v: i32| u32::try_from(v).unwrap_or(0);
    let mut dec = AVCodecContext::new(&codec);
    let (vtb, crop, fps, hdr) = {
        let s = &input.streams()[vi];
        let par = s.codecpar();
        let crop = vertical_crop(size(par.width), size(par.height), shape).ok_or("the clip is too small to crop")?;
        let fps = s.guess_framerate().and_then(whole_fps).ok_or("the clip has no frame rate")?;
        dec.apply_codecpar(&par).map_err(|e| e.to_string())?;
        let hdr = par.color_trc == ffi::AVCOL_TRC_SMPTE2084;
        (s.time_base, crop, fps, hdr)
    };
    dec.set_pkt_timebase(vtb);
    // One thread: the job's thread runs at background priority, FFmpeg's own threads would not.
    open_with_options(&mut dec, &vec![("threads".into(), "1".into())])?;

    // `tracks[i]` is the output audio track of input stream `i`, with the stream's time base.
    let mut audio = Vec::new();
    let tracks: Vec<Option<(usize, ffi::AVRational)>> = input
        .streams()
        .iter()
        .map(|s| {
            let p = s.codecpar();
            (p.codec_type == ffi::AVMEDIA_TYPE_AUDIO).then(|| {
                let mut copy = AVCodecParameters::new();
                copy.copy(&p);
                // SAFETY: `copy` is our own copy; codec_tag is a plain integer field. 0 lets the
                // muxer pick its own tag.
                unsafe { (*copy.as_mut_ptr()).codec_tag = 0 };
                audio.push(StreamParams { codecpar: copy, time_base: s.time_base });
                (audio.len() - 1, s.time_base)
            })
        })
        .collect();

    let (out_size, global) = ((crop.out_width, crop.out_height), needs_global_header(container));
    let mut enc = if hdr {
        VideoSession::open_hdr(encoder, values, out_size, fps, global, None)?
    } else {
        VideoSession::open(encoder, values, out_size.0, out_size.1, fps, global)?
    };
    let mux = Muxer::create(dst, container, &enc.params(), &audio.iter().collect::<Vec<_>>())?;
    let mut out = Output::new(mux);
    let mut sws: Option<(SwsContext, (i32, i32, i32))> = None;
    let mut last_pts = None;

    let mut encode = |frame: &mut AVFrame, enc: &mut VideoSession, out: &mut Output| -> Result<()> {
        if frame.best_effort_timestamp == NOPTS {
            return Ok(());
        }
        let t_us = to_us(frame.best_effort_timestamp, vtb);
        let pts = rescale(t_us, i64::from(fps), 1_000_000, 1, 1);
        if last_pts.is_some_and(|last| pts <= last) {
            return Ok(()); // two frames in one slot: keep the first
        }
        last_pts = Some(pts);
        let c = vertical_crop(size(frame.width), size(frame.height), shape).filter(|c| *c == crop);
        crop_frame(frame, &c.ok_or("the clip changes size partway")?)?;
        let target = enc.frame_mut()?;
        let src = (frame.width, frame.height, frame.format);
        if sws.as_ref().is_none_or(|(_, s)| *s != src) {
            let ctx = SwsContext::get_context(
                frame.width,
                frame.height,
                frame.format,
                target.width,
                target.height,
                target.format,
                ffi::SWS_BICUBIC,
                None,
                None,
                None,
            )
            .ok_or("can't scale this clip's frames")?;
            sws = Some((ctx, src));
        }
        let (ctx, _) = sws.as_mut().expect("set above");
        ctx.scale_frame(frame, 0, frame.height, target).map_err(|e| e.to_string())?;
        if let Some(c) = captions.as_deref_mut() {
            let size = (crop.out_width as usize, crop.out_height as usize);
            c.burn(&mut enc.planes_mut()?, size.0, size.1, t_us - start_us, hdr);
        }
        enc.send(pts, &mut |p| out.video(&p))
    };

    let mut flushed = false;
    while !flushed {
        match input.read_packet().map_err(|e| format!("reading the clip failed: {e}"))? {
            Some(p) if p.stream_index as usize == vi => {
                dec.send_packet(Some(&p)).map_err(|e| format!("decoding failed: {e}"))?
            }
            Some(p) => {
                if let Some(Some((track, tb))) = tracks.get(p.stream_index as usize) {
                    let dts = if p.dts == NOPTS { p.pts } else { p.dts };
                    let data = match p.size {
                        // SAFETY: a read packet owns `size` bytes at `data` while `p` lives.
                        n if n > 0 => unsafe { std::slice::from_raw_parts(p.data, n as usize) },
                        _ => &[],
                    };
                    let e = Encoded {
                        data,
                        pts_us: to_us(if p.pts == NOPTS { dts } else { p.pts }, *tb),
                        dts_us: to_us(dts, *tb),
                        duration_us: to_us(p.duration, *tb),
                        keyframe: p.flags & ffi::AV_PKT_FLAG_KEY as i32 != 0,
                    };
                    out.audio(*track, &e);
                }
                continue;
            }
            None => {
                flushed = true;
                dec.send_packet(None).map_err(|e| format!("decoding failed: {e}"))?;
            }
        }
        loop {
            match dec.receive_frame() {
                Ok(mut frame) => encode(&mut frame, &mut enc, &mut out)?,
                Err(RsmpegError::DecoderDrainError | RsmpegError::DecoderFlushedError) => break,
                Err(e) => return Err(format!("decoding failed: {e}")),
            }
        }
        if let Some(e) = out.take_failed() {
            return Err(e);
        }
    }
    enc.finish(&mut |p| out.video(&p))?;
    out.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_are_centred_9_16_and_never_enlarged() {
        let c =
            |w, h| vertical_crop(w, h, Aspect::TALL).map(|c| (c.x, c.y, c.width, c.height, c.out_width, c.out_height));
        // 1080p: 1080 rounds down to 1056, kept as it is.
        assert_eq!(c(1920, 1080), Some((662, 12, 594, 1056, 594, 1056)));
        assert_eq!(c(2560, 1440), Some((874, 0, 810, 1440, 810, 1440)));
        // Ultrawide: same height, more cut off at the sides.
        assert_eq!(c(3440, 1440), Some((1314, 0, 810, 1440, 810, 1440)));
        // 4K: taller than 1920, scaled down.
        assert_eq!(c(3840, 2160), Some((1316, 8, 1206, 2144, 1080, 1920)));
        // Already vertical: the whole picture.
        assert_eq!(c(1080, 1920), Some((0, 0, 1080, 1920, 1080, 1920)));
        // Narrower than 9:16: the full width, cut at top and bottom.
        assert_eq!(c(720, 1600), Some((0, 160, 720, 1280, 720, 1280)));
        assert_eq!(c(100, 50), None);
        // The smallest crop still made.
        assert_eq!(c(200, 64), Some((82, 0, 36, 64, 36, 64)));
        for (w, h) in [(1280, 720), (1366, 768), (1600, 900), (1920, 1200), (5120, 1440), (854, 480)] {
            let k = vertical_crop(w, h, Aspect::TALL).unwrap();
            assert_eq!(k.width * 16, k.height * 9, "{w}x{h} is 9:16");
            assert!([k.width, k.x, k.y].iter().all(|v| v.is_multiple_of(2)), "{w}x{h} even for 4:2:0");
            assert!(k.x + k.width <= w && k.y + k.height <= h, "{w}x{h} inside the frame");
            assert!(k.out_height <= k.height.min(1920), "{w}x{h} never enlarged");
        }
    }

    #[test]
    fn square_and_4_5_crops_are_exact_even_and_at_most_1080_wide() {
        let c = |w, h, s: &str| {
            vertical_crop(w, h, Aspect::from_setting(s))
                .map(|c| (c.x, c.y, c.width, c.height, c.out_width, c.out_height))
        };
        assert_eq!(c(1920, 1080, "1:1"), Some((420, 0, 1080, 1080, 1080, 1080)));
        assert_eq!(c(1920, 1080, "4:5"), Some((528, 0, 864, 1080, 864, 1080)));
        // 1440p: wider than 1080, scaled down to Instagram's sizes.
        assert_eq!(c(2560, 1440, "1:1"), Some((560, 0, 1440, 1440, 1080, 1080)));
        assert_eq!(c(2560, 1440, "4:5"), Some((704, 0, 1152, 1440, 1080, 1350)));
        // Unknown text is the tall shape.
        assert_eq!(c(1920, 1080, "5:4"), c(1920, 1080, "9:16"));
        for s in ["9:16", "4:5", "1:1"] {
            let a = Aspect::from_setting(s);
            for (w, h) in [
                (1280, 720),
                (1366, 768),
                (1600, 900),
                (1920, 1200),
                (3440, 1440),
                (3840, 2160),
                (854, 480),
                (1080, 1920),
            ] {
                let k = vertical_crop(w, h, a).unwrap();
                assert_eq!(k.width * a.h, k.height * a.w, "{w}x{h} is {s}");
                assert_eq!(k.out_width * a.h, k.out_height * a.w, "{w}x{h} output is {s}");
                let even = [k.width, k.height, k.x, k.y, k.out_width, k.out_height];
                assert!(even.iter().all(|v| v.is_multiple_of(2)), "{w}x{h} even for 4:2:0 ({s})");
                assert!(k.x + k.width <= w && k.y + k.height <= h, "{w}x{h} inside the frame ({s})");
                assert!(k.out_width <= k.width.min(MAX_WIDTH), "{w}x{h} never enlarged ({s})");
            }
        }
    }

    #[test]
    fn frame_rates_round_to_whole_frames() {
        let fps = |num, den| whole_fps(ffi::AVRational { num, den });
        assert_eq!((fps(30_000, 1001), fps(60_000, 1001), fps(60, 1)), (Some(30), Some(60), Some(60)));
        assert_eq!(fps(1, 3), Some(1), "never 0");
        assert_eq!((fps(0, 1), fps(30, 0)), (None, None));
    }
}
