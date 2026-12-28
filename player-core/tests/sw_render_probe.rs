//! Video pipeline smoke test: the software render path must produce
//! non-black frames. Isolates mpv's decode/scale pipeline from the GL
//! sink in `player-video` — no display or GPU required.
//!
//! Default fixture is a tiny generated RGB24 AVI (self-contained).
//! `MPV_TEST_VIDEO=/path/to/file` points the probe at another clip.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::Scratch;
use player_core::{MpvEngine, PlaybackEngine, PlayerEvent};

/// Minimal uncompressed AVI (BI_RGB, 64×64 RGB24, bright gradient).
fn write_colorful_avi(path: &Path, frames: usize) {
    let (w, h) = (64u32, 64u32);
    let frame_bytes = (w * h * 3) as usize;
    let fps = 10u32;

    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(tag);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
    }
    fn list(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(b"LIST");
        out.extend_from_slice(&((data.len() + 4) as u32).to_le_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
    }

    let mut frame_data = Vec::with_capacity(frame_bytes);
    for y in 0..h {
        for x in 0..w {
            frame_data.push((x * 4) as u8);
            frame_data.push((y * 4) as u8);
            frame_data.push(128);
        }
    }

    let mut avih = Vec::new();
    avih.extend_from_slice(&(1_000_000 / fps).to_le_bytes());
    avih.extend_from_slice(&0u32.to_le_bytes());
    avih.extend_from_slice(&0u32.to_le_bytes());
    avih.extend_from_slice(&0x10u32.to_le_bytes()); // AVIF_HASINDEX
    avih.extend_from_slice(&(frames as u32).to_le_bytes());
    avih.extend_from_slice(&0u32.to_le_bytes());
    avih.extend_from_slice(&1u32.to_le_bytes()); // one stream
    avih.extend_from_slice(&0u32.to_le_bytes());
    avih.extend_from_slice(&w.to_le_bytes());
    avih.extend_from_slice(&h.to_le_bytes());
    avih.extend_from_slice(&[0u8; 16]);

    let mut strh = Vec::new();
    strh.extend_from_slice(b"vids"); // fccType: video stream
    strh.extend_from_slice(&[0u8; 4]); // fccHandler: BI_RGB (uncompressed)
    strh.extend_from_slice(&0u32.to_le_bytes()); // dwFlags
    strh.extend_from_slice(&0u16.to_le_bytes()); // wPriority
    strh.extend_from_slice(&0u16.to_le_bytes()); // wLanguage
    strh.extend_from_slice(&0u32.to_le_bytes()); // dwInitialFrames
    strh.extend_from_slice(&1u32.to_le_bytes()); // scale
    strh.extend_from_slice(&fps.to_le_bytes()); // rate
    strh.extend_from_slice(&0u32.to_le_bytes());
    strh.extend_from_slice(&(frames as u32).to_le_bytes());
    strh.extend_from_slice(&(frame_bytes as u32).to_le_bytes());
    strh.extend_from_slice(&u32::MAX.to_le_bytes());
    strh.extend_from_slice(&0u32.to_le_bytes());
    strh.extend_from_slice(&[0u8; 16]); // rcFrame

    let mut strf = Vec::new();
    strf.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
    strf.extend_from_slice(&w.to_le_bytes());
    // Negative height = top-down DIB: the frame rows are stored top first,
    // and mpv's rawvideo path advances timestamps only for this layout.
    strf.extend_from_slice(&(-(h as i32)).to_le_bytes());
    strf.extend_from_slice(&1u16.to_le_bytes());
    strf.extend_from_slice(&24u16.to_le_bytes());
    strf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    strf.extend_from_slice(&(frame_bytes as u32).to_le_bytes());
    strf.extend_from_slice(&[0u8; 16]);

    let mut hdrl = Vec::new();
    chunk(&mut hdrl, b"avih", &avih);
    let mut strl = Vec::new();
    chunk(&mut strl, b"strh", &strh);
    chunk(&mut strl, b"strf", &strf);
    list(&mut hdrl, b"strl", &strl);

    let mut movi = Vec::new();
    let mut idx1 = Vec::new();
    // Index offsets are relative to the start of the 'movi' fourcc, so the
    // first frame sits at 4 (past that fourcc).
    let mut offset = 4u32;
    for _ in 0..frames {
        // `00dc` with AVIIF_KEYFRAME is the rawvideo AVI convention mpv's
        // demuxer expects (uncompressed `00db` frames stall frame-step).
        chunk(&mut movi, b"00dc", &frame_data);
        idx1.extend_from_slice(b"00dc");
        idx1.extend_from_slice(&0x10u32.to_le_bytes()); // AVIIF_KEYFRAME
        idx1.extend_from_slice(&offset.to_le_bytes());
        idx1.extend_from_slice(&(frame_bytes as u32).to_le_bytes());
        offset += (8 + frame_bytes) as u32;
    }

    let mut body = Vec::new();
    body.extend_from_slice(b"AVI ");
    list(&mut body, b"hdrl", &hdrl);
    list(&mut body, b"movi", &movi);
    chunk(&mut body, b"idx1", &idx1);

    let mut avi = Vec::new();
    avi.extend_from_slice(b"RIFF");
    avi.extend_from_slice(&(body.len() as u32).to_le_bytes());
    avi.extend_from_slice(&body);

    std::fs::write(path, avi).expect("write avi");
}

/// Frame stepping walks the video forward and backward through mpv's exact
/// previous-frame seek — the same two commands the J/K keys reach. Uses the
/// app's software-render path, so it runs with no display.
#[test]
fn frame_step_walks_forward_and_backward() {
    let scratch = Scratch::new("framestep");
    let path = scratch.join("frames.avi");
    write_colorful_avi(&path, 30);

    let engine = MpvEngine::video_isolated().expect("video engine init");
    engine
        .inner()
        .attach_sw_render(|| {})
        .expect("sw render attach");
    engine.open(path.to_str().unwrap(), false).expect("open");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut loaded = false;
    while Instant::now() < deadline && !loaded {
        for event in engine.pump_events() {
            match event {
                PlayerEvent::Loaded => loaded = true,
                PlayerEvent::Failed { message, .. } => panic!("playback failed: {message}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(loaded, "mpv never emitted Loaded");

    let mut buf = Vec::new();
    let mut wait_for = |want: &dyn Fn(f64) -> bool, what: &str| -> f64 {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            // The render API needs a frame consumed before playback advances.
            engine.inner().render_sw(64, 64, &mut buf).expect("render_sw");
            let pos = engine.position().unwrap_or(f64::NAN);
            if want(pos) {
                return pos;
            }
            if Instant::now() >= deadline {
                panic!("timed out waiting for {what}; position={pos}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let start = wait_for(&|p| (0.0..0.05).contains(&p), "the paused first frame");

    // Forward: one frame at 10 fps is 0.1 s. Repeat to prove each command
    // advances exactly one frame rather than toggling play state.
    engine.frame_step(1).expect("frame forward");
    let after_one = wait_for(&|p| p > start + 0.05, "first forward frame");
    assert!(after_one < start + 0.25, "one step moved {after_one}s");
    engine.frame_step(1).expect("frame forward");
    let after_two = wait_for(&|p| p > after_one + 0.05, "second forward frame");

    // Backward: mpv's precise seek lands on the previous frame again.
    engine.frame_step(-1).expect("frame backward");
    let back_one = wait_for(&|p| p < after_two - 0.05, "first backward frame");
    assert!(
        (back_one - after_one).abs() < 0.03,
        "backward step landed at {back_one}s, expected ~{after_one}s"
    );
    engine.frame_step(-1).expect("frame backward");
    let back_two = wait_for(&|p| p < back_one - 0.05, "second backward frame");
    assert!(
        (back_two - start).abs() < 0.03,
        "second backward step landed at {back_two}s, expected ~{start}s"
    );

    // Both directions leave playback paused after the step settles.
    let pause_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < pause_deadline && !engine.is_paused() {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(engine.is_paused(), "frame stepping must pause playback");

    // A zero step is a no-op.
    engine.frame_step(0).expect("zero step");
    assert!((engine.position().unwrap_or(f64::NAN) - back_two).abs() < 0.03);
}

#[test]
fn software_render_produces_video_frames() {
    let scratch = Scratch::new("swtest");
    let path: PathBuf = match std::env::var("MPV_TEST_VIDEO") {
        Ok(p) => PathBuf::from(p),
        Err(_) => {
            let p = scratch.join("color.avi");
            write_colorful_avi(&p, 30);
            p
        }
    };

    // Isolated deliberately: this asserts what OUR pipeline renders, so a line
    // in someone's ~/.config/mpv/mpv.conf must not be able to change it.
    let engine = MpvEngine::video_isolated().expect("video engine init");
    engine.inner().attach_sw_render(|| {}).expect("sw render attach");
    engine.open(path.to_str().unwrap(), true).expect("open");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut loaded = false;
    while Instant::now() < deadline && !loaded {
        for event in engine.pump_events() {
            match event {
                PlayerEvent::Loaded => loaded = true,
                PlayerEvent::Failed { message, .. } => panic!("playback failed: {message}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(loaded, "mpv never emitted Loaded");

    let mut buf = Vec::new();
    let mut lit_max = 0usize;
    for _ in 0..30 {
        engine.inner().render_sw(64, 64, &mut buf).expect("render_sw");
        lit_max = lit_max.max(
            buf.chunks(4)
                .filter(|px| px.iter().take(3).any(|&c| c > 16))
                .count(),
        );
        if lit_max > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        lit_max > 0,
        "software renderer produced only black frames"
    );
}
