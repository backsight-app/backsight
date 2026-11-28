//! Finding faces in a frame with Windows' own face detector (`Windows.Media.FaceAnalysis`, built
//! into Windows 10 and 11, nothing to download). Only the Windows calls live here; which face to
//! follow is [`crate::framing::pick_face`].

use crate::framing::{self, Luma, Rect};
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::FaceAnalysis::FaceDetector,
    Storage::Streams::DataWriter,
};

/// Faces are looked for in the frame scaled down to at most this many rows: the detector works on
/// small pictures (Microsoft's sample scales to about 1280 wide) and it is much quicker there.
const MOST_ROWS: u32 = 720;

/// The detector and the gray picture it reads (made once, reused for every frame).
pub struct Finder {
    detector: FaceDetector,
    gray: Vec<u8>,
}

impl Finder {
    /// `None` when this Windows has no face detector or it can't read gray pictures (Windows N
    /// editions without the media features, a server without them): framing then follows the action.
    pub fn new() -> Option<Finder> {
        let made = || -> windows::core::Result<Option<FaceDetector>> {
            if !FaceDetector::IsSupported()? || !FaceDetector::IsBitmapPixelFormatSupported(BitmapPixelFormat::Gray8)? {
                return Ok(None);
            }
            // The detector is agile: any thread may use it. `join` waits here, on the first pass's own
            // thread (never a window's).
            Ok(Some(FaceDetector::CreateAsync()?.join()?))
        };
        match made() {
            Ok(Some(detector)) => Some(Finder { detector, gray: Vec::new() }),
            Ok(None) => {
                tracing::info!("short: this Windows has no face detector; following the action");
                None
            }
            Err(e) => {
                tracing::warn!("short: the face detector didn't start ({e}); following the action");
                None
            }
        }
    }

    /// The faces in a `size` frame's luma (rows of `stride` bytes laid out as `at` says), in frame
    /// pixels, into `out` (cleared first).
    pub fn find(
        &mut self,
        luma: &[u8],
        stride: usize,
        at: Luma,
        size: (u32, u32),
        out: &mut Vec<Rect>,
    ) -> windows::core::Result<()> {
        out.clear();
        let (w, h, n) = framing::gray(luma, stride, at, size, MOST_ROWS, &mut self.gray);
        if w < 16 || h < 16 {
            return Ok(());
        }
        let writer = DataWriter::new()?;
        writer.WriteBytes(&self.gray)?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &writer.DetachBuffer()?,
            BitmapPixelFormat::Gray8,
            w as i32,
            h as i32,
        )?;
        for face in &self.detector.DetectFacesAsync(&bitmap)?.join()? {
            let b = face.FaceBox()?;
            out.extend(framing::face_in_frame((b.X, b.Y, b.Width, b.Height), n, size));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_detector_finds_no_face_in_an_empty_picture() {
        // Windows Server (CI) may have no detector: then there is nothing to check.
        let Some(mut f) = Finder::new() else {
            eprintln!("no face detector on this Windows");
            return;
        };
        let mut out = vec![Rect { x: 1, y: 1, w: 1, h: 1 }];
        let frame = vec![128u8; 1920 * 1080];
        f.find(&frame, 1920, Luma::PLAIN, (1920, 1080), &mut out).unwrap();
        assert!(out.is_empty(), "{out:?}");
        // Too small to look in: nothing, no error.
        f.find(&[0; 64], 8, Luma::PLAIN, (8, 8), &mut out).unwrap();
        assert!(out.is_empty());
        eprintln!("face detector ran");
    }

    /// `BACKSIGHT_FACE_FRAME` is a gray frame with people in it, `BACKSIGHT_FACE_SIZE` its size
    /// (default `1920x1080`; `1366x768` is looked at 683 wide, an odd row length):
    /// `ffmpeg -ss 60 -i <video> -frames:v 1 -pix_fmt gray -f rawvideo frame.gray`. Prints the faces.
    #[test]
    #[ignore = "needs a frame with faces; run by hand"]
    fn faces_are_found_in_a_real_frame() {
        let path = std::env::var("BACKSIGHT_FACE_FRAME").expect("BACKSIGHT_FACE_FRAME");
        let size = std::env::var("BACKSIGHT_FACE_SIZE").unwrap_or_else(|_| "1920x1080".into());
        let n: Vec<u32> = size.split('x').map(|v| v.parse().unwrap()).collect();
        let (w, h, stride) = (n[0], n[1], *n.get(2).unwrap_or(&n[0]));
        let frame = std::fs::read(path).unwrap();
        let mut f = Finder::new().expect("a face detector");
        let mut out = Vec::new();
        f.find(&frame, stride as usize, Luma::PLAIN, (w, h), &mut out).unwrap();
        eprintln!("faces: {out:?}");
        assert!(!out.is_empty());
        assert!(out.iter().all(|r| r.x + r.w <= w && r.y + r.h <= h));
    }
}
