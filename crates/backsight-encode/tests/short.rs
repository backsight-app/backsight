//! Shorts (testing.md, tier 1): parts of synthetic clips become shorts every site takes, checked
//! with FFmpeg's own reader and the file's boxes ([`assert_format`]: H.264 8-bit 4:2:0 with BT.709
//! tags and closed GOPs, AAC-LC 48 kHz stereo, the index before the data, no edit list) and with
//! `ffprobe`: 1080 wide in each shape, at most 60 fps, starting at zero, as long as the part
//! picked, and the source unchanged.

use backsight_encode::{
    Catalog,
    catalog::resolve,
    framing::Mode,
    mux::{Muxer, Track, needs_global_header},
    session::{AudioSession, VideoSession},
    short::{self, Framing, TURNED, check},
    vertical::Aspect,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// [`short::make_short`], the file it wrote.
fn make_short(
    src: &Path,
    dst: &Path,
    encoder: &backsight_encode::catalog::VideoEncoder,
    range: (u64, u64),
    framing: impl Into<Framing>,
    captions: Option<&mut backsight_encode::burn::Captions>,
    progress: &mut dyn FnMut(u8),
) -> Result<PathBuf, String> {
    short::make_short(src, dst, encoder, range, framing, captions, progress).map(|m| m.path)
}

fn tool(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../third_party/ffmpeg/bin").join(name)
}

fn ffprobe(path: &Path) -> Value {
    let out = Command::new(tool("ffprobe.exe"))
        .args(["-v", "error", "-of", "json", "-show_streams", "-show_format"])
        .arg(path)
        .output()
        .expect("run ffprobe");
    assert!(out.status.success(), "ffprobe failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("backsight-short-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// `secs` of a moving gradient and a tone at `fps`, saved as a clip is: x264 and AAC through [`Muxer`].
fn make_clip(path: &Path, (w, h): (u32, u32), fps: u32, secs: usize) -> PathBuf {
    const RATE: u32 = 48_000;
    let c = Catalog::get();
    let container = Catalog::clip_container(c.container("mp4").unwrap());
    let gh = needs_global_header(&container);
    let venc = c.video_encoder("x264").unwrap();
    let mut video = VideoSession::open(venc, &resolve(&c.video_options(venc), None), w, h, fps, gh).unwrap();
    let aenc = c.audio_encoder("aac").unwrap();
    let mut audio = AudioSession::open(aenc, &resolve(&aenc.options, None), RATE, 2, gh).unwrap();
    let mut mux = Muxer::create(path, &container, &video.params(), &[&audio.params()]).unwrap();
    let tone = vec![0.25f32; (RATE / fps * 2) as usize];
    for i in 0..secs * fps as usize {
        for (n, (data, stride)) in video.planes_mut().unwrap().into_iter().flatten().enumerate() {
            for (row, line) in data.chunks_mut(stride).enumerate() {
                line.iter_mut().enumerate().for_each(|(x, p)| *p = if n == 0 { (x + row + i * 4) as u8 } else { 128 });
            }
        }
        video.send(i as i64, &mut |p| mux.write(Track::Video, &p).unwrap()).unwrap();
        audio.push(&tone, &mut |p| mux.write(Track::Audio(0), &p).unwrap()).unwrap();
    }
    video.finish(&mut |p| mux.write(Track::Video, &p).unwrap()).unwrap();
    audio.finish(&mut |p| mux.write(Track::Audio(0), &p).unwrap()).unwrap();
    mux.finish().unwrap()
}

fn stream<'a>(v: &'a Value, kind: &str) -> &'a Value {
    v["streams"].as_array().unwrap().iter().find(|s| s["codec_type"] == kind).unwrap_or_else(|| panic!("no {kind}"))
}

fn secs(v: &Value) -> f64 {
    v.as_str().unwrap().parse().unwrap()
}

fn fps(s: &Value) -> f64 {
    let (n, d) = s["avg_frame_rate"].as_str().unwrap().split_once('/').unwrap();
    n.parse::<f64>().unwrap() / d.parse::<f64>().unwrap()
}

/// Every site's rules (ADR 0019), for a short `want_secs` long and `height` tall.
fn assert_site_ready(short: &Path, height: u64, want_secs: f64) {
    let keys = assert_format(short);
    // A keyframe every 2 s: a short longer than that has more than one (else the gap check says nothing).
    assert!(want_secs <= 2.05 || keys >= 2, "{}: {keys} keyframe(s) in {want_secs} s", short.display());
    let v = ffprobe(short);
    let video = stream(&v, "video");
    assert_eq!((video["width"].as_u64(), video["height"].as_u64()), (Some(1080), Some(height)));
    assert!(fps(video) <= 60.5, "at most 60 fps, got {}", fps(video));
    let start = secs(&v["format"]["start_time"]);
    assert!(start.abs() < 0.05, "starts at zero, got {start}");
    let length = secs(&v["format"]["duration"]);
    assert!((length - want_secs).abs() <= 0.2, "{want_secs} s long, got {length}");
}

/// The boxes at the top of `data` (an MP4 file or a box's contents): type and contents.
fn boxes(mut data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    while data.len() >= 8 {
        let size = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = data[4..8].try_into().unwrap();
        let (head, size) = match size {
            0 => (8, data.len()),
            1 => (16, u64::from_be_bytes(data[8..16].try_into().unwrap()) as usize),
            n => (8, n),
        };
        assert!(size >= head && size <= data.len(), "a box runs past its parent");
        out.push((kind, &data[head..size]));
        data = &data[size..];
    }
    out
}

/// The NAL unit types in an H.264 packet stored as MP4 keeps it (each unit after its length).
fn nal_types(mut data: &[u8], length_size: usize) -> Vec<u8> {
    let mut types = Vec::new();
    while data.len() > length_size {
        let len = data[..length_size].iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
        types.push(data[length_size] & 0x1f);
        data = &data[(length_size + len).min(data.len())..];
    }
    types
}

/// What every site needs of a short (ADR 0019), read with FFmpeg's own reader and the file's boxes,
/// no ffprobe: H.264 8-bit 4:2:0 with BT.709 colour tags; AAC-LC, 48 kHz, stereo; the index before
/// the data (faststart) and no edit list; closed GOPs: the first picture a keyframe, every keyframe
/// an IDR picture (an open-GOP I-frame isn't one), at most 2 s apart, and no picture after a
/// keyframe in decode order shown before it (which would lean on the GOP before). Returns how many
/// keyframes there are.
fn assert_format(short: &Path) -> usize {
    use rsmpeg::{avformat::AVFormatContextInput, ffi};
    let c = std::ffi::CString::new(short.to_str().unwrap()).unwrap();
    let mut input = AVFormatContextInput::open(&c).unwrap();
    let what = short.display();
    let kind = |t| input.streams().iter().position(|s| s.codecpar().codec_type == t);
    let (vi, ai) = (kind(ffi::AVMEDIA_TYPE_VIDEO).expect("a picture"), kind(ffi::AVMEDIA_TYPE_AUDIO).expect("sound"));
    let (tb, length_size) = {
        let s = &input.streams()[vi];
        let v = s.codecpar();
        assert_eq!(v.codec_id, ffi::AV_CODEC_ID_H264, "{what}: H.264");
        assert_eq!(v.format, ffi::AV_PIX_FMT_YUV420P, "{what}: 8-bit 4:2:0");
        assert_eq!(
            (v.color_primaries, v.color_trc, v.color_space),
            (ffi::AVCOL_PRI_BT709, ffi::AVCOL_TRC_BT709, ffi::AVCOL_SPC_BT709),
            "{what}: BT.709 colour tags"
        );
        // SAFETY: the stream's codec parameters own `extradata_size` bytes at `extradata`.
        let avcc = unsafe { std::slice::from_raw_parts(v.extradata, v.extradata_size as usize) };
        assert!(avcc.len() > 4 && avcc[0] == 1, "{what}: H.264 stored as MP4 keeps it (avcC)");
        let a = input.streams()[ai].codecpar();
        assert_eq!(a.codec_id, ffi::AV_CODEC_ID_AAC, "{what}: AAC");
        assert_eq!(a.profile, ffi::AV_PROFILE_AAC_LOW as i32, "{what}: AAC-LC");
        assert_eq!((a.sample_rate, a.ch_layout.nb_channels), (48_000, 2), "{what}: 48 kHz stereo");
        (s.time_base, usize::from(avcc[4] & 3) + 1)
    };
    let mut keys = Vec::new();
    while let Some(p) = input.read_packet().unwrap() {
        if p.stream_index as usize != vi {
            continue;
        }
        // SAFETY: a read packet owns `size` bytes at `data`.
        let data = unsafe { std::slice::from_raw_parts(p.data, p.size as usize) };
        if p.flags & ffi::AV_PKT_FLAG_KEY as i32 != 0 {
            assert!(nal_types(data, length_size).contains(&5), "{what}: keyframe at {} isn't an IDR picture", p.pts);
            keys.push(p.pts);
        } else {
            let key = *keys.last().unwrap_or_else(|| panic!("{what}: the first picture isn't a keyframe"));
            assert!(p.pts > key, "{what}: the picture at {} is shown before its keyframe (open GOP)", p.pts);
        }
    }
    let longest = keys.windows(2).map(|w| (w[1] - w[0]) as f64 * f64::from(tb.num) / f64::from(tb.den));
    assert!(longest.clone().all(|gap| gap <= 2.05), "{what}: keyframes at most 2 s apart: {keys:?}");
    let bytes = fs::read(short).unwrap();
    let top = boxes(&bytes);
    let at = |kind: &[u8; 4]| top.iter().position(|(k, _)| k == kind).unwrap_or_else(|| panic!("{what}: no {kind:?}"));
    assert!(at(b"moov") < at(b"mdat"), "{what}: the index is at the front (faststart)");
    for (_, trak) in boxes(top[at(b"moov")].1).into_iter().filter(|(k, _)| k == b"trak") {
        assert!(boxes(trak).iter().all(|(k, _)| k != b"edts"), "{what}: no edit list");
    }
    keys.len()
}

#[test]
fn a_short_has_closed_gops_a_keyframe_every_two_seconds() {
    let d = dir("gop");
    let src = make_clip(&d.join("clip.mp4"), (1280, 720), 30, 6);
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    let made = make_short(&src, &d.join("gop (short).mp4"), x264, (0, 5_000), Aspect::TALL, None, &mut |_| {}).unwrap();
    assert_eq!(assert_format(&made), 3, "keyframes at 0, 2 and 4 s");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_144_fps_hdr_hevc_mkv_becomes_a_60_fps_sdr_short() {
    let d = dir("hevc");
    let sound = make_clip(&d.join("sound.mp4"), (640, 360), 30, 2);
    let src = d.join("hdr.mkv");
    let out = Command::new(tool("ffmpeg.exe"))
        // A grey patch filling the picture: its colour after the tone map is known.
        .args(["-v", "error", "-f", "lavfi", "-i", "color=c=gray:size=640x360:rate=144:duration=2", "-i"])
        .arg(&sound)
        .args(["-map", "0:v", "-map", "1:a", "-c:a", "copy", "-vf", "format=yuv420p10le", "-c:v", "libx265"])
        .args(["-x265-params", "log-level=error:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc"])
        .arg(&src)
        .output()
        .expect("run ffmpeg");
    assert!(out.status.success(), "ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr));
    let v = stream(&ffprobe(&src), "video").clone();
    assert_eq!((v["codec_name"].as_str(), v["pix_fmt"].as_str()), (Some("hevc"), Some("yuv420p10le")));
    assert_eq!((v["color_transfer"].as_str(), v["r_frame_rate"].as_str()), (Some("smpte2084"), Some("144/1")));
    check(&src).unwrap();
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    // A short range: the tone map is slow in a debug build.
    let made = make_short(&src, &d.join("hdr (short).mp4"), x264, (600, 900), Aspect::TALL, None, &mut |_| {}).unwrap();
    assert_site_ready(&made, 1920, 0.3);
    let video = stream(&ffprobe(&made), "video").clone();
    assert!((fps(&video) - 60.0).abs() < 1.0, "144 fps becomes 60, got {}", fps(&video));
    // The grey's PQ code as light, mapped to SDR and coded again (`mean_luma` reads full range).
    let code = (mean_y10(&src) - 64.0) / 876.0;
    use backsight_encode::media::{pq_linear, sdr_linear, srgb_encode};
    let want = 255.0 * f64::from(srgb_encode(sdr_linear([pq_linear(code as f32); 3])[0]));
    let got = mean_luma(&made, "0.15");
    assert!(
        (got - want).abs() < 6.0,
        "tone-mapped grey: want {want:.0}, got {got:.0} (read as SDR: {:.0})",
        code * 219.0 + 16.0
    );
    assert!((want - code * 255.0).abs() > 20.0, "the check tells a tone map from none");
    let _ = fs::remove_dir_all(&d);
}

/// The mean of the 10-bit luma codes of `video`'s first frame.
fn mean_y10(video: &Path) -> f64 {
    use rsmpeg::{avcodec::AVCodecContext, avformat::AVFormatContextInput, ffi};
    let c = std::ffi::CString::new(video.to_str().unwrap()).unwrap();
    let mut input = AVFormatContextInput::open(&c).unwrap();
    let (vi, codec) = input.find_best_stream(ffi::AVMEDIA_TYPE_VIDEO).unwrap().unwrap();
    let mut dec = AVCodecContext::new(&codec);
    dec.apply_codecpar(&input.streams()[vi].codecpar()).unwrap();
    dec.open(None).unwrap();
    while let Some(p) = input.read_packet().unwrap() {
        if p.stream_index as usize != vi {
            continue;
        }
        dec.send_packet(Some(&p)).unwrap();
        if let Ok(f) = dec.receive_frame() {
            assert_eq!(f.format, ffi::AV_PIX_FMT_YUV420P10LE);
            let (w, h, stride) = (f.width as usize, f.height as usize, f.linesize[0] as usize);
            // SAFETY: plane 0 of a decoded 10-bit frame holds `h` rows of `linesize` bytes, 2 per sample.
            let y = unsafe { std::slice::from_raw_parts(f.data[0], stride * h) };
            let sum: f64 = (0..h)
                .flat_map(|r| {
                    y[r * stride..r * stride + 2 * w].chunks(2).map(|b| f64::from(u16::from_le_bytes([b[0], b[1]])))
                })
                .sum();
            return sum / (w * h) as f64;
        }
    }
    panic!("no frame");
}

/// `video`'s picture with MP3 sound in an MKV at `out`: hand-made silent MPEG-1 Layer III frames
/// (128 kbps, 44.1 kHz, stereo), as the slim FFmpeg can't encode MP3.
fn with_mp3_sound(video: &Path, out: &Path) {
    use rsmpeg::{
        avcodec::{AVCodecParameters, AVPacket},
        avformat::{AVFormatContextInput, AVFormatContextOutput},
        ffi,
    };
    const FRAME: usize = 417; // 144 * 128000 / 44100
    let path = |p: &Path| std::ffi::CString::new(p.to_str().unwrap()).unwrap();
    let mut input = AVFormatContextInput::open(&path(video)).unwrap();
    let vi = input.streams().iter().position(|s| s.codecpar().codec_type == ffi::AVMEDIA_TYPE_VIDEO).unwrap();
    let mut output = AVFormatContextOutput::builder().format_name(c"matroska").filename(&path(out)).build().unwrap();
    let vtb = input.streams()[vi].time_base;
    let mut vpar = AVCodecParameters::new();
    vpar.copy(&input.streams()[vi].codecpar());
    // SAFETY: our own copy; 0 lets the muxer pick its own tag.
    unsafe { (*vpar.as_mut_ptr()).codec_tag = 0 };
    output.new_stream().set_codecpar(vpar);
    let mut apar = AVCodecParameters::new();
    // SAFETY: plain fields of our own parameters; the default layout for 2 channels is stereo.
    unsafe {
        let a = &mut *apar.as_mut_ptr();
        a.codec_type = ffi::AVMEDIA_TYPE_AUDIO;
        a.codec_id = ffi::AV_CODEC_ID_MP3;
        a.sample_rate = 44_100;
        a.frame_size = 1152;
        a.bit_rate = 128_000;
        ffi::av_channel_layout_default(&mut a.ch_layout, 2);
    }
    let mut a = output.new_stream();
    a.set_codecpar(apar);
    a.set_time_base(ffi::AVRational { num: 1, den: 44_100 });
    drop(a);
    output.write_header(&mut None).unwrap();
    let tbs: Vec<_> = output.streams().iter().map(|s| s.time_base).collect();
    while let Some(mut p) = input.read_packet().unwrap() {
        if p.stream_index as usize == vi {
            p.rescale_ts(vtb, tbs[0]);
            p.set_stream_index(0);
            p.set_pos(-1);
            output.interleaved_write_frame(&mut p).unwrap();
        }
    }
    for n in 0..40i64 {
        let mut p = AVPacket::new();
        // SAFETY: av_new_packet gives the packet FRAME bytes of its own (zeroed padding after them).
        unsafe {
            assert_eq!(ffi::av_new_packet(p.as_mut_ptr(), FRAME as i32), 0);
            let data = std::slice::from_raw_parts_mut(p.data, FRAME);
            data.fill(0);
            data[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        }
        p.set_pts(n * 1152);
        p.set_dts(n * 1152);
        p.set_duration(1152);
        p.set_flags(ffi::AV_PKT_FLAG_KEY as i32);
        p.rescale_ts(ffi::AVRational { num: 1, den: 44_100 }, tbs[1]);
        p.set_stream_index(1);
        output.interleaved_write_frame(&mut p).unwrap();
    }
    output.write_trailer().unwrap();
}

#[test]
fn a_real_mp3_file_is_refused_plainly() {
    let d = dir("mp3");
    let clip = make_clip(&d.join("clip.mp4"), (640, 360), 30, 1);
    let mp3 = d.join("mp3 sound.mkv");
    with_mp3_sound(&clip, &mp3);
    assert_eq!(stream(&ffprobe(&mp3), "audio")["codec_name"], "mp3", "the file really holds MP3 sound");
    assert_eq!(check(&mp3), Err("This file's sound is MP3, which Backsight can't read yet.".to_owned()));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_part_of_a_wide_clip_becomes_a_short_in_each_shape() {
    let d = dir("wide");
    let src = make_clip(&d.join("clip.mp4"), (1920, 1080), 30, 4);
    let before = fs::read(&src).unwrap();
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    check(&src).unwrap();
    for (shape, height) in [("9:16", 1920), ("4:5", 1350), ("1:1", 1080)] {
        let dst = d.join(format!("{} (short).mp4", shape.replace(':', "x")));
        let mut seen = Vec::new();
        let made =
            make_short(&src, &dst, x264, (1_000, 3_000), Aspect::from_setting(shape), None, &mut |p| seen.push(p))
                .unwrap();
        assert_eq!(made, dst);
        assert!(!d.join(format!("{} (short).mp4.part", shape.replace(':', "x"))).exists(), "the .part is renamed");
        assert_site_ready(&made, height, 2.0);
        assert_eq!(seen.last(), Some(&100), "{shape}: progress ends at 100");
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "{shape}: progress only rises: {seen:?}");
    }
    // A taken name gets " (2)".
    let dst = d.join("9x16 (short).mp4");
    let again = make_short(&src, &dst, x264, (0, 1_500), Aspect::TALL, None, &mut |_| {}).unwrap();
    assert_eq!(again, d.join("9x16 (short) (2).mp4"));
    assert_site_ready(&again, 1920, 1.5);
    assert_eq!(fs::read(&src).unwrap(), before, "the source is never changed");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_fast_small_clip_is_enlarged_and_capped_at_60_fps() {
    let d = dir("fast");
    let src = make_clip(&d.join("fast.mp4"), (640, 360), 120, 2);
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    let made =
        make_short(&src, &d.join("fast (short).mp4"), x264, (500, 1_500), Aspect::TALL, None, &mut |_| {}).unwrap();
    assert_site_ready(&made, 1920, 1.0);
    let video = stream(&ffprobe(&made), "video").clone();
    assert!((fps(&video) - 60.0).abs() < 1.0, "120 fps becomes 60, got {}", fps(&video));
    // Too long, or backwards: refused before anything is written.
    assert!(make_short(&src, &d.join("long.mp4"), x264, (0, 180_001), Aspect::TALL, None, &mut |_| {}).is_err());
    assert!(make_short(&src, &d.join("back.mp4"), x264, (1_000, 1_000), Aspect::TALL, None, &mut |_| {}).is_err());
    assert!(!d.join("long.mp4.part").exists() && !d.join("back.mp4.part").exists());
    let _ = fs::remove_dir_all(&d);
}

/// The mean of the luma of the frame at `secs` of `clip`, as `ffmpeg` decodes it.
fn mean_luma(clip: &Path, secs: &str) -> f64 {
    let out = Command::new(tool("ffmpeg.exe"))
        .args(["-v", "error", "-ss", secs, "-i"])
        .arg(clip)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .output()
        .expect("run ffmpeg");
    assert!(out.status.success(), "ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout.iter().map(|&v| f64::from(v)).sum::<f64>() / out.stdout.len() as f64
}

#[test]
fn an_hdr_video_is_tone_mapped_to_sdr() {
    let d = dir("hdr");
    let sdr = make_clip(&d.join("sdr.mp4"), (1280, 720), 30, 2);
    // The same picture, labelled HDR10 (BT.2020, PQ): its values now mean other colours.
    let hdr = d.join("hdr.mp4");
    let out = Command::new(tool("ffmpeg.exe"))
        .args(["-v", "error", "-i"])
        .arg(&sdr)
        .args([
            "-c",
            "copy",
            "-bsf:v",
            "h264_metadata=colour_primaries=9:transfer_characteristics=16:matrix_coefficients=9",
        ])
        .args(["-color_trc", "smpte2084", "-color_primaries", "bt2020", "-colorspace", "bt2020nc"])
        .arg(&hdr)
        .output()
        .expect("run ffmpeg");
    assert!(out.status.success(), "ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(stream(&ffprobe(&hdr), "video")["color_transfer"], "smpte2084");
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    let plain = make_short(&sdr, &d.join("sdr (short).mp4"), x264, (0, 400), Aspect::TALL, None, &mut |_| {}).unwrap();
    // A short range: the tone map is slow in a debug build.
    let mapped = make_short(&hdr, &d.join("hdr (short).mp4"), x264, (0, 400), Aspect::TALL, None, &mut |_| {}).unwrap();
    assert_site_ready(&mapped, 1920, 0.4);
    let (a, b) = (mean_luma(&plain, "0.2"), mean_luma(&mapped, "0.2"));
    // PQ codes above about 58 % are brighter than SDR white: the mapped picture is brighter overall,
    // but still a picture (not black, not all white).
    assert!(b > a + 10.0 && b < 235.0, "tone-mapped, not read as plain video: {a} vs {b}");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_turned_video_and_an_unreadable_file_are_refused_plainly() {
    let d = dir("turned");
    let src = make_clip(&d.join("flat.mp4"), (640, 360), 30, 1);
    let turned = d.join("turned.mp4");
    let out = Command::new(tool("ffmpeg.exe"))
        .args(["-v", "error", "-display_rotation", "90", "-i"])
        .arg(&src)
        .args(["-c", "copy"])
        .arg(&turned)
        .output()
        .expect("run ffmpeg");
    assert!(out.status.success(), "ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(check(&turned), Err(TURNED.to_owned()));
    assert_eq!(check(&src), Ok(()));
    let junk = d.join("junk.mp4");
    fs::write(&junk, b"not a video").unwrap();
    assert_eq!(check(&junk), Err("Backsight can't read this video.".to_owned()));
    let _ = fs::remove_dir_all(&d);
}

/// `secs` of a dark, silent picture that turns bright with a tone at `step_secs`, as a clip is saved.
fn make_step_clip(path: &Path, fps: u32, secs: usize, step_secs: usize) -> PathBuf {
    make_step_clip_with_gap(path, fps, secs, step_secs, 0..0)
}

/// [`make_step_clip`] without the frames in `still` (as a recording skips a still screen).
fn make_step_clip_with_gap(
    path: &Path,
    fps: u32,
    secs: usize,
    step_secs: usize,
    still: std::ops::Range<usize>,
) -> PathBuf {
    const RATE: u32 = 48_000;
    let c = Catalog::get();
    let container = Catalog::clip_container(c.container("mp4").unwrap());
    let gh = needs_global_header(&container);
    let venc = c.video_encoder("x264").unwrap();
    let mut video = VideoSession::open(venc, &resolve(&c.video_options(venc), None), 1280, 720, fps, gh).unwrap();
    let aenc = c.audio_encoder("aac").unwrap();
    let mut audio = AudioSession::open(aenc, &resolve(&aenc.options, None), RATE, 2, gh).unwrap();
    let mut mux = Muxer::create(path, &container, &video.params(), &[&audio.params()]).unwrap();
    let per_frame = (RATE / fps * 2) as usize;
    for i in 0..secs * fps as usize {
        let on = i >= step_secs * fps as usize;
        for (n, (data, _)) in video.planes_mut().unwrap().into_iter().flatten().enumerate() {
            data.fill(if n > 0 {
                128
            } else if on {
                235
            } else {
                16
            });
        }
        if !still.contains(&i) {
            video.send(i as i64, &mut |p| mux.write(Track::Video, &p).unwrap()).unwrap();
        }
        let tone: Vec<f32> =
            (0..per_frame).map(|k| if on { 0.25 * ((k / 2) as f32 * 0.06).sin() } else { 0.0 }).collect();
        audio.push(&tone, &mut |p| mux.write(Track::Audio(0), &p).unwrap()).unwrap();
    }
    video.finish(&mut |p| mux.write(Track::Video, &p).unwrap()).unwrap();
    audio.finish(&mut |p| mux.write(Track::Audio(0), &p).unwrap()).unwrap();
    mux.finish().unwrap()
}

/// When `video`'s picture first turns bright, in seconds from the file's start.
fn first_bright_secs(video: &Path) -> f64 {
    use rsmpeg::{avcodec::AVCodecContext, avformat::AVFormatContextInput, ffi};
    let c = std::ffi::CString::new(video.to_str().unwrap()).unwrap();
    let mut input = AVFormatContextInput::open(&c).unwrap();
    let (vi, codec) = input.find_best_stream(ffi::AVMEDIA_TYPE_VIDEO).unwrap().unwrap();
    let tb = input.streams()[vi].time_base;
    let start = if input.start_time == ffi::AV_NOPTS_VALUE { 0.0 } else { input.start_time as f64 / 1e6 };
    let mut dec = AVCodecContext::new(&codec);
    dec.apply_codecpar(&input.streams()[vi].codecpar()).unwrap();
    dec.open(None).unwrap();
    while let Some(p) = input.read_packet().unwrap() {
        if p.stream_index as usize != vi {
            continue;
        }
        dec.send_packet(Some(&p)).unwrap();
        while let Ok(f) = dec.receive_frame() {
            // SAFETY: plane 0 of a decoded 8-bit frame holds `linesize` bytes per row.
            let row = unsafe { std::slice::from_raw_parts(f.data[0], f.width as usize) };
            if row.iter().map(|&p| u32::from(p)).sum::<u32>() / f.width as u32 > 128 {
                return f.best_effort_timestamp as f64 * f64::from(tb.num) / f64::from(tb.den) - start;
            }
        }
    }
    panic!("never bright");
}

/// When `video`'s sound first gets loud, in seconds from its start.
fn first_loud_secs(video: &Path) -> f64 {
    use backsight_encode::media::{SPEECH_RATE, read_speech};
    let s = read_speech(video, Some(0)).unwrap();
    s.iter().position(|x| x.abs() > 0.05).expect("never loud") as f64 / f64::from(SPEECH_RATE)
}

#[test]
fn sound_and_picture_stay_together_at_the_edges() {
    let d = dir("sync");
    let mp4 = make_step_clip(&d.join("step.mp4"), 30, 5, 2);
    // The same clip in MPEG-TS, which has no keyframe index to seek by.
    let ts = d.join("step.ts");
    let ok = Command::new(tool("ffmpeg.exe"))
        .args(["-v", "error", "-i"])
        .arg(&mp4)
        .args(["-c", "copy", "-f", "mpegts"])
        .arg(&ts)
        .status()
        .unwrap();
    assert!(ok.success());
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    for (src, from) in [(&mp4, 1_000), (&mp4, 1_700), (&ts, 1_000), (&ts, 1_700)] {
        let name = format!("{}-{from} (short).mp4", src.extension().unwrap().to_string_lossy());
        let short =
            make_short(src, &d.join(name), x264, (from, from + 2_000), Aspect::TALL, None, &mut |_| {}).unwrap();
        // x264 holds the picture back 2 frames (67 ms): the sound waits as long.
        let sound = first_loud_secs(&short) - (first_loud_secs(src) - from as f64 / 1000.0);
        assert!((sound - 0.067).abs() < 0.01, "{}: sound waits {sound} s", short.display());
        assert_in_step(src, &short, from);
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_still_screen_at_the_start_is_kept() {
    let d = dir("still");
    // No frames from 0.5 s to 1.9 s: the screen didn't change.
    let src = make_step_clip_with_gap(&d.join("still.mp4"), 30, 4, 2, 15..57);
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    let short =
        make_short(&src, &d.join("still (short).mp4"), x264, (1_000, 3_000), Aspect::TALL, None, &mut |_| {}).unwrap();
    let v = ffprobe(&short);
    let length = secs(&v["format"]["duration"]);
    assert!((length - 2.0).abs() <= 0.15, "the whole 2 s, also the still start: {length}");
    assert_in_step(&src, &short, 1_000);
    let _ = fs::remove_dir_all(&d);
}

/// Each H.264 hardware encoder on this PC: they don't all report their reorder delay, nor all make
/// closed GOPs and the format every site takes without being told ([`assert_format`]).
#[test]
#[ignore = "needs a graphics card's encoder; run by hardware-check.ps1"]
fn hardware_shorts_keep_sound_and_picture_together() {
    let d = dir("sync-hw");
    let mp4 = make_step_clip(&d.join("step.mp4"), 30, 7, 2);
    let c = Catalog::get();
    let mut tried = 0;
    for id in ["nvenc-h264", "qsv-h264", "amf-h264"] {
        let enc = c.video_encoder(id).unwrap();
        // make_short falls back to x264, so first check the encoder is there.
        if VideoSession::open(enc, &resolve(&c.video_options(enc), None), 1080, 1920, 30, true).is_err() {
            eprintln!("{id}: not on this PC");
            continue;
        }
        tried += 1;
        let made = short::make_short(
            &mp4,
            &d.join(format!("{id} (short).mp4")),
            enc,
            (1_000, 6_000),
            Aspect::TALL,
            None,
            &mut |_| {},
        )
        .unwrap();
        assert!(!made.x264_instead, "{id} made it, not x264");
        assert_in_step(&mp4, &made.path, 1_000);
        assert!(assert_format(&made.path) >= 3, "{id}: a keyframe every 2 s");
        eprintln!("{id}: in step, closed GOPs, site-ready");
    }
    assert!(tried > 0, "no hardware encoder found");
    let _ = fs::remove_dir_all(&d);
}

/// `short`, cut from `from` ms of `src`, turns bright and loud together as `src` does: the
/// picture at most a frame (33 ms) early or half a frame late (rounded into slots), and the file
/// starting at zero.
fn assert_in_step(src: &Path, short: &Path, from: u64) {
    let what = short.display();
    let was = first_bright_secs(src) - first_loud_secs(src);
    let now = first_bright_secs(short) - first_loud_secs(short);
    assert!((-0.035..0.02).contains(&(now - was)), "{what}: picture minus sound was {was}, now {now}");
    let sound = first_loud_secs(short) - (first_loud_secs(src) - from as f64 / 1000.0);
    assert!((-0.005..0.3).contains(&sound), "{what}: the sound is never early, waits {sound} s");
    assert!(secs(&ffprobe(short)["format"]["start_time"]).abs() < 0.05, "{what}: starts at zero");
}

/// The brightest luma value in the bottom third of `video`'s first frame.
fn brightest_low(video: &Path) -> u8 {
    use rsmpeg::{avcodec::AVCodecContext, avformat::AVFormatContextInput, ffi};
    let c = std::ffi::CString::new(video.to_str().unwrap()).unwrap();
    let mut input = AVFormatContextInput::open(&c).unwrap();
    let (vi, codec) = input.find_best_stream(ffi::AVMEDIA_TYPE_VIDEO).unwrap().unwrap();
    let mut dec = AVCodecContext::new(&codec);
    dec.apply_codecpar(&input.streams()[vi].codecpar()).unwrap();
    dec.open(None).unwrap();
    while let Some(p) = input.read_packet().unwrap() {
        if p.stream_index as usize != vi {
            continue;
        }
        dec.send_packet(Some(&p)).unwrap();
        if let Ok(f) = dec.receive_frame() {
            let (w, h, stride) = (f.width as usize, f.height as usize, f.linesize[0] as usize);
            // SAFETY: plane 0 of a decoded 8-bit frame holds `h` rows of `linesize` bytes.
            let y = unsafe { std::slice::from_raw_parts(f.data[0], stride * h) };
            return (h * 2 / 3..h).flat_map(|r| y[r * stride..r * stride + w].iter().copied()).max().unwrap();
        }
    }
    panic!("no frame");
}

/// `secs` of a dark 1280×720 picture at 30 fps with a bright 80×80 block at `block_x(frame)`
/// (y 320), and with `cam` a mid-grey "webcam" in the top-right quarter's corner (960..1280, 0..180).
fn make_scene_clip(path: &Path, secs: usize, block_x: impl Fn(usize) -> usize, cam: bool) -> PathBuf {
    let c = Catalog::get();
    let container = Catalog::clip_container(c.container("mp4").unwrap());
    let gh = needs_global_header(&container);
    let venc = c.video_encoder("x264").unwrap();
    let mut video = VideoSession::open(venc, &resolve(&c.video_options(venc), None), 1280, 720, 30, gh).unwrap();
    let aenc = c.audio_encoder("aac").unwrap();
    let mut audio = AudioSession::open(aenc, &resolve(&aenc.options, None), 48_000, 2, gh).unwrap();
    let mut mux = Muxer::create(path, &container, &video.params(), &[&audio.params()]).unwrap();
    let quiet = vec![0f32; 48_000 / 30 * 2];
    for i in 0..secs * 30 {
        audio.push(&quiet, &mut |p| mux.write(Track::Audio(0), &p).unwrap()).unwrap();
        let bx = block_x(i);
        for (n, (data, stride)) in video.planes_mut().unwrap().into_iter().flatten().enumerate() {
            for (row, line) in data.chunks_mut(stride).enumerate() {
                for (x, p) in line.iter_mut().enumerate() {
                    *p = match n {
                        0 if (320..400).contains(&row) && (bx..bx + 80).contains(&x) => 235,
                        0 if cam && row < 180 && (960..1280).contains(&x) => 150,
                        0 => 16,
                        _ => 128,
                    };
                }
            }
        }
        video.send(i as i64, &mut |p| mux.write(Track::Video, &p).unwrap()).unwrap();
    }
    video.finish(&mut |p| mux.write(Track::Video, &p).unwrap()).unwrap();
    audio.finish(&mut |p| mux.write(Track::Audio(0), &p).unwrap()).unwrap();
    mux.finish().unwrap()
}

/// The luma of the frame at `secs` of `clip` (`ffmpeg`'s decode), with its width.
fn gray_frame(clip: &Path, secs: &str) -> (Vec<u8>, usize) {
    let out = Command::new(tool("ffmpeg.exe"))
        .args(["-v", "error", "-ss", secs, "-i"])
        .arg(clip)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .output()
        .expect("run ffmpeg");
    assert!(out.status.success(), "ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr));
    let width = stream(&ffprobe(clip), "video")["width"].as_u64().unwrap() as usize;
    (out.stdout, width)
}

#[test]
fn the_crop_follows_an_off_centre_fight() {
    let d = dir("follow");
    // Far right of the centred crop (442..838): a block drifting from x 1000 to 1100.
    let src = make_scene_clip(&d.join("fight.mp4"), 3, |i| 1000 + i * 100 / 90, false);
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    let follow = Framing { shape: Aspect::TALL, follow: true, facecam: None, mode: Mode::Action, hud: None };
    let mut seen = Vec::new();
    let followed =
        make_short(&src, &d.join("followed (short).mp4"), x264, (0, 3_000), follow, None, &mut |p| seen.push(p))
            .unwrap();
    let centred =
        make_short(&src, &d.join("centred (short).mp4"), x264, (0, 3_000), Aspect::TALL, None, &mut |_| {}).unwrap();
    assert_site_ready(&followed, 1920, 3.0);
    assert!(seen.windows(2).all(|w| w[0] < w[1]) && seen.last() == Some(&100), "progress rises to 100: {seen:?}");
    let brightest = |clip: &Path, at: &str| gray_frame(clip, at).0.into_iter().max().unwrap();
    for at in ["0.1", "1.5", "2.8"] {
        assert!(brightest(&followed, at) > 200, "{at} s: the block is in the followed short");
        assert!(brightest(&centred, at) < 60, "{at} s: and not in the centred one");
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_shooter_stays_near_the_crosshair_and_faces_fall_back_to_the_action() {
    let d = dir("modes");
    // The same off-centre fight: a shooter's crop only leans a little, so the block stays out.
    let src = make_scene_clip(&d.join("fight.mp4"), 3, |i| 1000 + i * 100 / 90, false);
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    let framing = |mode, follow| Framing { shape: Aspect::TALL, follow, facecam: None, mode, hud: None };
    let make = |name: &str, f| make_short(&src, &d.join(name), x264, (0, 3_000), f, None, &mut |_| {}).unwrap();
    let shooter = make("fps (short).mp4", framing(Mode::Crosshair, true));
    let action = make("action (short).mp4", framing(Mode::Action, true));
    // No face in it: Windows' face detector finds none and the crop follows the action exactly as
    // the action short does, also with "Follow the action" off (a talking video still frames).
    let faces = make("faces (short).mp4", framing(Mode::Faces, false));
    let centred = make("centred (short).mp4", framing(Mode::Action, false));
    assert_site_ready(&shooter, 1920, 3.0);
    // Where the block is across the short (the middle of its bright columns), if it shows.
    let block = |clip: &Path, at: &str| {
        let (y, w) = gray_frame(clip, at);
        let cols: Vec<usize> = (0..w).filter(|&c| y.chunks(w).any(|row| row[c] > 200)).collect();
        (!cols.is_empty()).then(|| (cols[0] + cols[cols.len() - 1]) / 2)
    };
    for at in ["0.1", "1.5", "2.8"] {
        assert_eq!(block(&shooter, at), None, "{at} s: the shooter's crop stays near the middle");
        assert_eq!(block(&centred, at), None, "{at} s: off and \"other\": centred");
        let (a, f) = (block(&action, at).unwrap(), block(&faces, at));
        assert!(f.is_some_and(|f| f.abs_diff(a) <= 4), "{at} s: faces {f:?} where the action is {a}");
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_webcam_box_puts_the_webcam_on_top_of_a_tall_short() {
    use backsight_encode::framing::Facecam;
    let d = dir("facecam");
    let src = make_scene_clip(&d.join("cam.mp4"), 2, |i| 100 + i, true);
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    let facecam = Some(Facecam { x: 0.75, y: 0.0, w: 0.25, h: 0.25 });
    let tall = Framing { shape: Aspect::TALL, follow: true, facecam, mode: Mode::Action, hud: None };
    let made = make_short(&src, &d.join("cam (short).mp4"), x264, (0, 2_000), tall, None, &mut |_| {}).unwrap();
    assert_site_ready(&made, 1920, 2.0);
    let (y, w) = gray_frame(&made, "1.0");
    let mean = |rows: std::ops::Range<usize>| {
        let part: Vec<u8> = rows.flat_map(|r| y[r * w..(r + 1) * w].iter().copied()).collect();
        part.iter().map(|&v| f64::from(v)).sum::<f64>() / part.len() as f64
    };
    // The 320×180 webcam fills the top 1080×606 whole, the game below follows the block.
    assert!((mean(4..600) - 150.0).abs() < 12.0, "the webcam on top: {}", mean(4..600));
    assert!(y[612 * w..].iter().any(|&v| v > 200), "the block is in the game below");
    assert!(mean(612..1920) < 60.0, "the game part is the dark game, not the webcam: {}", mean(612..1920));
    // Square: one crop that follows the block; the webcam doesn't count as action.
    let square = Framing { shape: Aspect::from_setting("1:1"), follow: true, facecam, mode: Mode::Action, hud: None };
    let made = make_short(&src, &d.join("square (short).mp4"), x264, (0, 2_000), square, None, &mut |_| {}).unwrap();
    assert_site_ready(&made, 1080, 2.0);
    assert!(gray_frame(&made, "1.0").0.into_iter().max().unwrap() > 200, "the block is shown");
    let _ = fs::remove_dir_all(&d);
}

/// A 3-minute short of full-screen noise (the hardest picture to squeeze) stays under 300 MB.
/// `BACKSIGHT_SHORT_ENCODER` picks the encoder (default `nvenc-h264`); prints the size.
#[test]
#[ignore = "makes a 3-minute short; run by hand on a PC with a graphics card"]
fn a_three_minute_busy_short_stays_under_300_mb() {
    let d = dir("busy");
    let src = d.join("noise.mkv");
    let out = Command::new(tool("ffmpeg.exe"))
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=60:duration=182,noise=alls=80:allf=t+u",
        ])
        .args(["-map", "0:v", "-c:v", "libx264", "-preset", "ultrafast", "-qp", "20"])
        .arg(&src)
        .output()
        .expect("run ffmpeg");
    assert!(out.status.success(), "ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr));
    let id = std::env::var("BACKSIGHT_SHORT_ENCODER").unwrap_or_else(|_| "nvenc-h264".into());
    let enc = Catalog::get().video_encoder(&id).expect("an encoder id from content/encoders.json");
    let made = short::make_short(&src, &d.join("busy (short).mp4"), enc, (0, 180_000), Aspect::TALL, None, &mut |_| {})
        .unwrap();
    let bytes = fs::metadata(&made.path).unwrap().len();
    eprintln!("{id} (x264 instead: {}): {:.1} MB", made.x264_instead, bytes as f64 / 1e6);
    assert!(bytes <= 300_000_000, "{bytes} bytes");
    let _ = fs::remove_dir_all(&d);
}

/// What the first pass costs on a real video: `BACKSIGHT_FOLLOW_SRC=<a 1080p video, 60 s or more>`.
/// Prints the times; the shorts go to a temporary folder that is deleted (`BACKSIGHT_FOLLOW_KEEP=<folder>`
/// keeps a copy to look at).
#[test]
#[ignore = "needs a real video; measures the cost of following the action"]
fn following_the_action_costs_little() {
    use backsight_encode::framing::Facecam;
    let Ok(src) = std::env::var("BACKSIGHT_FOLLOW_SRC") else { return eprintln!("BACKSIGHT_FOLLOW_SRC not set") };
    let d = dir("cost");
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    let encoder = std::env::var("BACKSIGHT_FOLLOW_ENCODER").ok();
    let enc = encoder.as_deref().and_then(|id| Catalog::get().video_encoder(id)).unwrap_or(x264);
    let mut times = Vec::new();
    // Centred, following, and following with a box in the top-right corner (stacked).
    let corner = Some(Facecam { x: 0.75, y: 0.0, w: 0.25, h: 0.25 });
    for (name, follow, facecam) in [("centred", false, None), ("follow", true, None), ("stacked", true, corner)] {
        let framing = Framing { shape: Aspect::TALL, follow, facecam, mode: Mode::Action, hud: None };
        let started = std::time::Instant::now();
        let dst = d.join(format!("{name} (short).mp4"));
        let made = make_short(Path::new(&src), &dst, enc, (0, 60_000), framing, None, &mut |_| {}).unwrap();
        times.push(started.elapsed().as_secs_f64());
        if let Ok(keep) = std::env::var("BACKSIGHT_FOLLOW_KEEP") {
            fs::copy(&made, Path::new(&keep).join(made.file_name().unwrap())).unwrap();
        }
    }
    let [centred, follow, stacked] = times[..] else { unreachable!() };
    eprintln!(
        "{}: centred {centred:.1} s, following {follow:.1} s (+{:.1} s), stacked {stacked:.1} s",
        enc.id,
        follow - centred
    );
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn captions_are_burned_into_a_short() {
    use backsight_encode::burn::{Captions, Cue};
    let d = dir("captions");
    let src = make_step_clip(&d.join("dark.mp4"), 30, 2, 2);
    let x264 = Catalog::get().video_encoder("x264").unwrap();
    let plain =
        make_short(&src, &d.join("plain (short).mp4"), x264, (0, 1_000), Aspect::TALL, None, &mut |_| {}).unwrap();
    let mut words =
        Captions::new(vec![Cue { start_us: 0, end_us: 1_000_000, text: "HELLO THERE".into(), ..Cue::default() }])
            .unwrap();
    let with =
        make_short(&src, &d.join("words (short).mp4"), x264, (0, 1_000), Aspect::TALL, Some(&mut words), &mut |_| {})
            .unwrap();
    assert!(brightest_low(&plain) < 40, "dark without captions");
    assert!(brightest_low(&with) > 180, "white words near the bottom");
    assert!(words.burned());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn the_shot_changes_of_a_video_are_found() {
    let d = dir("shots");
    let src = d.join("shots.mp4");
    // Three shots of 1.5 s each: dark, a test pattern, light.
    let graph = "color=c=0x202020:s=320x180:r=30:d=1.5[a];testsrc2=s=320x180:r=30:d=1.5[b];\
                 color=c=0xE0E0E0:s=320x180:r=30:d=1.5[c];[a][b][c]concat=n=3:v=1:a=0,format=yuv420p";
    let out = Command::new(tool("ffmpeg.exe"))
        .args(["-v", "error", "-filter_complex", graph, "-c:v", "libx264"])
        .arg(&src)
        .output()
        .expect("run ffmpeg");
    assert!(out.status.success(), "ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr));
    let stop = std::sync::atomic::AtomicBool::new(false);
    let cuts = short::shot_changes(&src, &stop).unwrap();
    assert_eq!(cuts.len(), 2, "{cuts:?}");
    assert!(cuts[0].abs_diff(1_500_000) <= 200_000 && cuts[1].abs_diff(3_000_000) <= 200_000, "{cuts:?}");
    // One moving picture, no cuts.
    let one = make_clip(&d.join("one.mp4"), (320, 180), 30, 3);
    assert!(short::shot_changes(&one, &stop).unwrap().is_empty());
}
