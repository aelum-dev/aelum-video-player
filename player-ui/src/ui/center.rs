//! The big center play/pause row and its viewport-proportional sizing.
//!
//! A fixed 92 px disc reads huge in a small window and tiny on a fullscreen
//! display; the human eye compares it to the video area, not to the screen's
//! physical pixels. Scale the row with the video's shorter side: a base size
//! plus a slope (so the default window lands around 92 px while every resize
//! still changes the button), with clamps at both ends so a tiny window stays
//! usable and fullscreen does not become a billboard.
//!
//! The sizes are written straight onto the widgets (`set_size_request` +
//! `GtkImage::set_pixel_size`), not through a reloaded CSS provider: reloading
//! styles while the window animates into fullscreen restyled the whole row
//! each frame and read as a flicker.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::i18n;

use super::controls::Controls;

/// The play disc scales as `base + share * min(video_w, video_h)`: the default
/// window (short side ~466 logical px) lands near 92 px, and a fullscreen
/// 1440p@1.25 video (short side ~1152) lands near 133 px. Clamps keep tiny
/// windows usable and cap huge displays.
const PLAY_BASE_PX: f64 = 64.0;
const PLAY_SHARE: f64 = 0.06;
const MIN_PLAY_PX: i32 = 76;
const MAX_PLAY_PX: i32 = 140;
/// Initial metrics, matching the fallback before the first allocation.
const FALLBACK: CenterMetrics = CenterMetrics {
    play: 92,
    play_icon: 44,
    skip: 56,
    skip_icon: 28,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CenterMetrics {
    pub(super) play: i32,
    pub(super) play_icon: i32,
    pub(super) skip: i32,
    pub(super) skip_icon: i32,
}

impl CenterMetrics {
    fn from_play(play: i32) -> Self {
        let scaled = |share: f64| (play as f64 * share).round() as i32;
        Self {
            play,
            play_icon: scaled(0.48),
            skip: scaled(0.61),
            skip_icon: scaled(0.30),
        }
    }
}

/// Metrics for a video area of `width`×`height` logical pixels.
fn metrics_for(width: i32, height: i32) -> CenterMetrics {
    if width <= 0 || height <= 0 {
        return FALLBACK;
    }
    let short = width.min(height) as f64;
    let play = (PLAY_BASE_PX + short * PLAY_SHARE)
        .round()
        .clamp(MIN_PLAY_PX as f64, MAX_PLAY_PX as f64) as i32;
    CenterMetrics::from_play(play)
}

/// Applies the center row's metrics to its buttons and icons.
#[derive(Clone)]
pub(super) struct CenterScale {
    play: gtk::Button,
    play_icon: gtk::Image,
    prev: gtk::Button,
    prev_icon: gtk::Image,
    next: gtk::Button,
    next_icon: gtk::Image,
    applied: Rc<Cell<CenterMetrics>>,
}

impl CenterScale {
    pub(super) fn new(row: &CenterRow) -> Self {
        let scale = Self {
            play: row.play.clone(),
            play_icon: row.play_image.clone(),
            prev: row.prev_chapter.clone(),
            prev_icon: row.prev_image.clone(),
            next: row.next_chapter.clone(),
            next_icon: row.next_image.clone(),
            applied: Rc::new(Cell::new(FALLBACK)),
        };
        scale.write(FALLBACK);
        scale
    }

    /// Recompute from the current video allocation; widget writes happen only
    /// when a metric actually changed.
    pub(super) fn fit(&self, width: i32, height: i32) {
        let next = metrics_for(width, height);
        if self.applied.get() == next {
            return;
        }
        self.applied.set(next);
        self.write(next);
    }

    fn write(&self, metrics: CenterMetrics) {
        self.play.set_size_request(metrics.play, metrics.play);
        self.play_icon.set_pixel_size(metrics.play_icon);
        self.prev.set_size_request(metrics.skip, metrics.skip);
        self.prev_icon.set_pixel_size(metrics.skip_icon);
        self.next.set_size_request(metrics.skip, metrics.skip);
        self.next_icon.set_pixel_size(metrics.skip_icon);
    }
}

/// The big play/pause button in the middle of the video, with the chapter
/// jumps flanking it. Every button is an `.osd .circular` one — libadwaita's
/// own over-content control (dark disc, white ink, its own hover/press states)
/// — and the row rides with the interface: faded whenever that is, and the
/// play button the only control left standing when nothing is loaded (the
/// idle-hide never hides that state — see `Controls::idle_tick`).
///
/// The chapter buttons start hidden and `Controls::set_chapters` shows them:
/// a title without at least two markers has nowhere to jump, and a button
/// that cannot do anything is not drawn.
pub(super) struct CenterRow {
    pub(super) revealer: gtk::Revealer,
    pub(super) play: gtk::Button,
    pub(super) play_image: gtk::Image,
    pub(super) prev_chapter: gtk::Button,
    pub(super) next_chapter: gtk::Button,
    pub(super) prev_image: gtk::Image,
    pub(super) next_image: gtk::Image,
}

pub(super) fn build_center() -> CenterRow {
    let play_image = gtk::Image::from_icon_name(Controls::play_icon(true));
    let play = gtk::Button::builder()
        .child(&play_image)
        .action_name("app.play-pause")
        .build();
    play.add_css_class("osd");
    play.add_css_class("circular");
    play.add_css_class("center-play");

    // Previous/next **chapter**, beside the play button: these are the
    // reach-for-them-while-watching controls, and the row is where the eyes
    // already are. They carry `app.chapter-prev/next` (Ctrl+←/→), and their
    // icons are the *seek* pair rather than the bar's *skip* pair — inside
    // the title versus to another file is the difference being drawn.
    //
    // `valign: center` is not decoration: the row grows with the play
    // button, and a box stretches its children to fill vertically — the
    // chapter buttons' press box would be an ellipse, not a circle.
    let prev_image = gtk::Image::from_icon_name("media-seek-backward-symbolic");
    let prev_chapter = gtk::Button::builder()
        .child(&prev_image)
        .action_name("app.chapter-prev")
        .tooltip_text(i18n::t("center.prevChapter"))
        .build();
    prev_chapter.add_css_class("osd");
    prev_chapter.add_css_class("circular");
    prev_chapter.add_css_class("center-skip");
    prev_chapter.set_valign(gtk::Align::Center);
    prev_chapter.set_visible(false);
    let next_image = gtk::Image::from_icon_name("media-seek-forward-symbolic");
    let next_chapter = gtk::Button::builder()
        .child(&next_image)
        .action_name("app.chapter-next")
        .tooltip_text(i18n::t("center.nextChapter"))
        .build();
    next_chapter.add_css_class("osd");
    next_chapter.add_css_class("circular");
    next_chapter.add_css_class("center-skip");
    next_chapter.set_valign(gtk::Align::Center);
    next_chapter.set_visible(false);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&prev_chapter);
    row.append(&play);
    row.append(&next_chapter);

    let revealer = gtk::Revealer::new();
    revealer.set_child(Some(&row));
    revealer.set_transition_type(gtk::RevealerTransitionType::Crossfade);
    revealer.set_transition_duration(250);
    revealer.set_halign(gtk::Align::Center);
    revealer.set_valign(gtk::Align::Center);
    // Start revealed to match the controls' initial state (the player opens
    // paused with nothing loaded); `refresh` owns its visibility from then on.
    revealer.set_reveal_child(true);
    CenterRow {
        revealer,
        play,
        play_image,
        prev_chapter,
        next_chapter,
        prev_image,
        next_image,
    }
}

#[cfg(test)]
mod tests {
    use super::metrics_for;

    #[test]
    fn sizes_follow_the_video_short_side() {
        let windowed = metrics_for(1024, 466);
        assert_eq!(windowed.play, 92);
        assert_eq!(windowed.play_icon, 44);
        assert_eq!(windowed.skip, 56);
        assert_eq!(windowed.skip_icon, 28);

        let fullscreen = metrics_for(2048, 1152);
        assert_eq!(fullscreen.play, 133);
        assert_eq!(fullscreen.play_icon, 64);
        assert_eq!(fullscreen.skip, 81);
        assert_eq!(fullscreen.skip_icon, 40);

        // Resizing a normal window changes the button continuously, not only
        // after a clamp threshold.
        let resized = metrics_for(1600, 900);
        assert_eq!(resized.play, 118);
        assert!(windowed.play < resized.play && resized.play < fullscreen.play);

        // Wide vs tall areas with the same short side get the same size.
        assert_eq!(metrics_for(1024, 466), metrics_for(466, 1024));
    }

    #[test]
    fn sizes_are_clamped_at_both_ends() {
        let tiny = metrics_for(300, 200);
        assert_eq!(tiny.play, 76);
        assert_eq!(tiny.play_icon, 36);
        assert_eq!(tiny.skip, 46);
        assert_eq!(tiny.skip_icon, 23);

        let huge = metrics_for(4000, 3000);
        assert_eq!(huge.play, 140);
        assert_eq!(huge.play_icon, 67);
        assert_eq!(huge.skip, 85);
        assert_eq!(huge.skip_icon, 42);
    }

    #[test]
    fn an_unallocated_video_keeps_the_fallback_size() {
        let fallback = metrics_for(0, 0);
        assert_eq!(fallback.play, 92);
        assert_eq!(metrics_for(0, 1080).play, 92);
        assert_eq!(metrics_for(1920, 0).play, 92);
    }
}
