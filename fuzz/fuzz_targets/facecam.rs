#![no_main]
//! A webcam box (from the window or the jobs and facecams files: any numbers) placed in a frame of
//! any size and every short shape, as making a short does. The first 4 bytes are the frame size,
//! then the box as JSON.
use backsight_encode::{
    framing::{self, Facecam, Motion, Rect},
    short::phone_size,
    vertical::Aspect,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((size, rest)) = data.split_first_chunk::<4>() else { return };
    // Frames up to 8K.
    let width = u32::from(u16::from_le_bytes([size[0], size[1]])) % 7681;
    let height = u32::from(u16::from_le_bytes([size[2], size[3]])) % 4321;
    let Ok(cam) = serde_json::from_slice::<Facecam>(rest) else { return };
    let Some(r) = cam.pixels(width, height) else { return };
    assert!(r.x % 2 == 0 && r.y % 2 == 0 && r.w % 2 == 0 && r.h % 2 == 0 && r.w >= 16 && r.h >= 16, "{r:?}");
    assert!(r.x + r.w <= width && r.y + r.h <= height, "{r:?} in {width}x{height}");
    let inside = |p: Rect, w: u32, h: u32| p.x + p.w <= w && p.y + p.h <= h && p.w > 0 && p.h > 0;
    for shape in ["9:16", "4:5", "1:1"].map(Aspect::from_setting) {
        let out = phone_size(shape);
        let Some(l) = framing::layout(width, height, out, shape, Some(r)) else { continue };
        assert!(inside(l.game, width, height) && inside(l.game_to, out.0, out.1), "{l:?}");
        assert!(l.x_range.0 <= l.x_range.1 && l.x_range.1 + l.game.w <= width, "{l:?}");
        if let Some((from, to)) = l.cam {
            assert!(inside(from, width, height) && inside(to, out.0, out.1), "{l:?}");
        }
        let _ = Motion::new(width, height, l.game.w, Some(r));
        let targets = [Some(0.0), None, Some(width as f32)];
        for x in framing::path(&targets, &[1], width, l.game.w, l.x_range, l.game.x) {
            assert!(x >= l.x_range.0 as f32 && x <= l.x_range.1 as f32, "{x} {l:?}");
        }
    }
});
