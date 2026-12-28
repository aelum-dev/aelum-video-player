//! The widgets the event pump keeps in sync, plus the idle-hide state machine
//! that fades the floating HUD while the pointer is idle — in windowed and
//! fullscreen mode alike.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use player_core::{Chapter, PlaybackState};

use crate::format;
use crate::i18n;

use super::now_ms;
use super::volume::VolumeOsd;

/// Hide the HUD this long after the last pointer motion. mpv's default is
/// ~1 s; a little more so reaching for a button does not hide it.
const IDLE_HIDE_MS: i64 = 2500;
/// How often the idle check runs (cheap: a few `Cell` reads).
pub(super) const IDLE_TICK_MS: u64 = 500;

/// The widgets the event pump has to keep in sync, plus the idle-hide state.
#[derive(Clone)]
pub struct Controls {
    /// The floating top cluster: open + title on the start edge, menu + close
    /// on the end edge. Slides/fades with the bottom dock.
    pub(super) top_revealer: gtk::Revealer,
    /// The floating bottom dock: seek row + transport/volume/speed cluster.
    pub(super) bottom_revealer: gtk::Revealer,
    /// The media title in the top-left pill (falls back to the app name).
    pub(super) title_label: gtk::Label,
    /// The play/pause glyph. The button changes its image rather than its
    /// child so the icon keeps the HUD's fixed pixel size.
    pub(super) play_image: gtk::Image,
    pub(super) seek: gtk::Scale,
    pub(super) time_label: gtk::Label,
    pub(super) duration_label: gtk::Label,
    pub(super) volume_button: gtk::MenuButton,
    pub(super) volume_image: gtk::Image,
    pub(super) volume_scale: gtk::Scale,
    /// The slider's `value-changed` handler, blocked while `refresh`
    /// syncs the slider — a sync is not an edit and must not re-enter
    /// the engine (and the volume can pass 100 while the slider stops
    /// there, so the sync value is deliberately not the state value).
    /// `Rc`: `Controls` is `Clone`, `SignalHandlerId` is not.
    pub(super) volume_scale_changed: Rc<gtk::glib::SignalHandlerId>,
    pub(super) mute_button: gtk::ToggleButton,
    pub(super) mute_toggled: Rc<gtk::glib::SignalHandlerId>,
    pub(super) speed_button: gtk::MenuButton,
    pub(super) speed_scale: gtk::Scale,
    /// The primary menu button: its open popover keeps the HUD up.
    pub(super) menu_button: gtk::MenuButton,
    /// The pin control. Its checked state is the app's mirror of the Aelum
    /// compositor's window state, pushed by `set_pin` — not GTK's own action
    /// binding, which refuses a boolean-stateful action on a plain button and
    /// leaves it insensitive (see the `app.pin` action in main.rs).
    pub(super) pin_button: gtk::ToggleButton,
    /// The fullscreen glyph: swaps between enter and restore with the window
    /// state (the button itself only carries the action).
    pub(super) fullscreen_image: gtk::Image,
    /// Right-edge volume OSD: change sites tell it through `show_volume`,
    /// and `refresh` backstops the changes that started elsewhere (mpv).
    pub(super) volume_osd: VolumeOsd,
    /// True while the user owns the seek slider (drag or arrows): the pump must
    /// not fight them for it.
    pub(super) seeking: Rc<Cell<bool>>,
    /// Monotonic-ms deadline until which the pump must keep its hands off the
    /// seek knob *after* a seek is committed. mpv's seek is async, so without
    /// this the pump would snap the knob back to the stale position for a frame
    /// or two before the seek lands.
    pub(super) seek_settle: Rc<Cell<i64>>,
    /// Number of HUD clusters the pointer is over (or a popover is open):
    /// entering/leaving nested widgets moves the count, never a bool that a
    /// leave could clear while still over the neighbour.
    pub(super) hover: Rc<Cell<u32>>,
    /// A file drag is over the window. While set, the HUD stays hidden so
    /// the drop hint has the video to itself (see `set_drag_active`).
    pub(super) dragging: Rc<Cell<bool>>,
    pub(super) revealed: Rc<Cell<bool>>,
    pub(super) last_motion: Rc<Cell<i64>>,
    /// Last pointer position. Wayland re-sends the (unchanged) pointer
    /// position as a motion event after every surface commit — with a
    /// constantly repainting GLArea that is several times a second. Only a
    /// *changed* position is real user activity; otherwise the idle timer
    /// would never expire while the pointer is inside the window.
    pub(super) last_pos: Rc<Cell<(f64, f64)>>,
}

impl Controls {
    /// Icon for the play/pause button: the action the click performs —
    /// pause bars while playing, play triangle while paused.
    pub(super) fn play_icon(paused: bool) -> &'static str {
        if paused {
            "media-playback-start-symbolic"
        } else {
            "media-playback-pause-symbolic"
        }
    }

    /// Push the current reveal state onto the two floating clusters.
    fn apply_revealed(&self) {
        let on = self.revealed.get() && !self.dragging.get();
        self.top_revealer.set_reveal_child(on);
        self.bottom_revealer.set_reveal_child(on);
    }

    /// Show or fade the floating HUD. The same transition runs in windowed
    /// and fullscreen mode: nothing is docked to window chrome.
    pub(super) fn set_revealed(&self, on: bool) {
        // While a file drag is over the window the controls are forced down:
        // the drop hint owns the screen. `set_drag_active(false)` brings them
        // back, so any `poke` from the hover/motion controllers during the drag
        // is ignored here rather than fighting the hide.
        let on = on && !self.dragging.get();
        if self.revealed.get() == on {
            return;
        }
        self.revealed.set(on);
        self.apply_revealed();
    }

    /// A file drag entered (`on`) or left (`off`) the window. Hide the controls
    /// for the duration so the drop hint is the only thing over the video, and
    /// bring them back the moment the drag is over.
    pub(super) fn set_drag_active(&self, on: bool) {
        if self.dragging.get() == on {
            return;
        }
        self.dragging.set(on);
        if on {
            self.set_revealed(false);
        } else {
            self.poke();
        }
    }

    /// Pointer activity: show the HUD and restart the idle window.
    pub(super) fn poke(&self) {
        self.last_motion.set(now_ms());
        self.set_revealed(true);
    }

    fn busy(&self) -> bool {
        self.hover.get() > 0
            || self.volume_button.is_active()
            || self.speed_button.is_active()
            || self.menu_button.is_active()
    }

    /// Runs on the idle tick: fade the HUD out when the pointer has been still
    /// for a while and nothing is being interacted with. Playing or paused
    /// makes no difference; nothing loaded does — that is the state the player
    /// opens in, and the play button in the dock is the control there.
    pub(super) fn idle_tick(&self, state: &PlaybackState) {
        if !self.revealed.get() || self.busy() || state.source.is_none() {
            return;
        }
        if now_ms() - self.last_motion.get() < IDLE_HIDE_MS {
            return;
        }
        self.set_revealed(false);
    }

    /// Light the pin control to match the compositor's state. A `ToggleButton`
    /// because the theme draws the checked state for us; nothing here reads the
    /// button back — the state it shows comes from the Aelum compositor, never
    /// from the click.
    pub fn set_pin(&self, on: bool) {
        self.pin_button.set_active(on);
    }

    /// Draw chapter ticks on the seek slider.
    pub fn set_chapters(&self, chapters: &[Chapter]) {
        self.seek.clear_marks();
        for chapter in chapters {
            if chapter.time > 0.0 {
                // Ticks only: chapter titles as mark labels would clutter.
                self.seek
                    .add_mark(chapter.time, gtk::PositionType::Bottom, None);
            }
        }
    }

    /// Tell the volume OSD now, from the widget that just changed the
    /// volume. The pump's `refresh` backstops changes that started
    /// elsewhere, but waiting on its tick is what made a fast wheel burst
    /// show up late (see `ui::volume`).
    pub fn show_volume(&self, volume: f64, muted: bool) {
        self.volume_osd.show(volume, muted);
    }

    /// Sync every control from the folded playback state.
    pub fn refresh(&self, state: &PlaybackState) {
        self.play_image
            .set_icon_name(Some(Self::play_icon(state.paused)));
        let title = state
            .title()
            .unwrap_or_else(|| i18n::t("app.name").to_string());
        if self.title_label.text().as_str() != title.as_str() {
            self.title_label.set_text(&title);
            self.title_label.set_tooltip_text(Some(&title));
        }
        self.time_label.set_text(&format::clock(state.position));
        self.duration_label.set_text(&format::clock(state.duration));
        self.volume_image
            .set_icon_name(Some(volume_icon(state.volume, state.muted)));
        if self.mute_button.is_active() != state.muted {
            // Same rule as the volume slider: a sync is not a click.
            self.mute_button.block_signal(&self.mute_toggled);
            self.mute_button.set_active(state.muted);
            self.mute_button.unblock_signal(&self.mute_toggled);
        }
        // The right-edge OSD backstop: the pair's change detector makes this
        // free for changes that already pushed (wheel, keys, popover), and it
        // is the only path for changes from mpv — including mute alone, so
        // pressing `m` gets the same feedback as scrolling.
        self.volume_osd.show(state.volume, state.muted);
        self.speed_button.set_label(&format!("{:.2}×", state.speed));

        if !self.seeking.get() && now_ms() >= self.seek_settle.get() {
            let duration = state.duration.max(0.0);
            self.seek.set_range(0.0, duration);
            self.seek.set_value(state.position.clamp(0.0, duration));
        }
        // While a popover is open the user may be dragging its slider.
        if !self.volume_button.is_active() {
            let volume = state.volume.clamp(0.0, 100.0);
            if (self.volume_scale.value() - volume).abs() > f64::EPSILON {
                // Block the edit handler: this is a sync, not a user edit.
                // Unblocked, it would re-enter the engine — and above 100
                // the sync value (clamped to the slider's range) is not
                // the state value, so it would pull the volume back down.
                self.volume_scale.block_signal(&self.volume_scale_changed);
                self.volume_scale.set_value(volume);
                self.volume_scale.unblock_signal(&self.volume_scale_changed);
            }
        }
        if !self.speed_button.is_active() && (self.speed_scale.value() - state.speed).abs() > 0.001
        {
            self.speed_scale.set_value(state.speed);
        }
    }
}

/// Shared with the volume OSD (`ui::volume`): the icon the dock button and the
/// indicator show is the same one, by the same thresholds.
pub(super) fn volume_icon(volume: f64, muted: bool) -> &'static str {
    if muted || volume <= 0.0 {
        "audio-volume-muted-symbolic"
    } else if volume < 34.0 {
        "audio-volume-low-symbolic"
    } else if volume < 67.0 {
        "audio-volume-medium-symbolic"
    } else {
        "audio-volume-high-symbolic"
    }
}
