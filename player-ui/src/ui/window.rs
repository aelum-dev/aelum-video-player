//! Window assembly: the video surface with a floating, translucent HUD over
//! it — a top cluster (open + media title, menu + close) and a bottom control
//! dock (seek row over transport/volume/speed/pin/fullscreen). There is no
//! window chrome: the video fills the whole window, and both HUD clusters fade
//! out together on idle in windowed and fullscreen mode alike.
//!
//! The top row is a `GtkWindowHandle`, so dragging the empty top strip moves
//! the borderless window. Every control acts through `player_core`'s engine
//! trait — never on mpv directly. Files dragged onto the window open too (a
//! `DropTarget` on the window; see [`dnd`]).
//!
//! The modules follow the pieces of the window, not the GTK class hierarchy:
//!
//! * [`window`]   — window assembly: floating top cluster, bottom dock,
//!   double-click fullscreen
//! * [`controls`] — the widget-sync struct the event pump refreshes and the
//!   idle-hide state machine
//! * [`seek`]     — the seek slider's ownership + commit machine
//! * [`dnd`]      — the drop target and its hint
//! * [`volume`]   — wheel → volume steps, and the right-edge volume OSD

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use player_core::PlaybackEngine;
use player_video::VideoArea;

use crate::Shared;
use crate::i18n;

use super::controls::{Controls, IDLE_TICK_MS};
use super::now_ms;
use super::{dnd, seek, volume};

/// Mark a widget and everything below it right-to-left (no-op in LTR locales).
///
/// GTK's widget direction is NOT inherited: `set_direction` on the window
/// leaves every child at LTR — settled by screen capture, a box whose own
/// direction is RTL mirrors its children, a box under an RTL window does not.
/// That is why this walks the subtree instead of setting the window.
fn apply_rtl(root: &impl IsA<gtk::Widget>) {
    if !i18n::is_rtl() {
        return;
    }
    let root = root.as_ref();
    root.set_direction(gtk::TextDirection::Rtl);
    let mut child = root.first_child();
    while let Some(widget) = child {
        apply_rtl(&widget);
        child = widget.next_sibling();
    }
}

/// A circular glass button: a symbolic icon at a fixed pixel size inside the
/// HUD's transparent button shell. Returns the button and its image so callers
/// that swap the glyph (play/pause, fullscreen) can keep the same sizing.
fn glass_button(icon: &str, action: Option<&str>, tip: &str) -> (gtk::Button, gtk::Image) {
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(18);
    let button = gtk::Button::builder()
        .child(&image)
        .tooltip_text(tip)
        .build();
    button.add_css_class("hud-button");
    if let Some(action) = action {
        button.set_action_name(Some(action));
    }
    (button, image)
}

fn glass_toggle(icon: &str, action: &str, tip: &str) -> (gtk::ToggleButton, gtk::Image) {
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(18);
    let button = gtk::ToggleButton::builder()
        .child(&image)
        .action_name(action)
        .tooltip_text(tip)
        .build();
    button.add_css_class("hud-button");
    (button, image)
}

fn icon_menu_button(icon: &str, tip: &str) -> (gtk::MenuButton, gtk::Image) {
    let image = gtk::Image::from_icon_name(icon);
    image.set_pixel_size(18);
    let button = gtk::MenuButton::new();
    button.set_child(Some(&image));
    button.set_tooltip_text(Some(tip));
    button.add_css_class("hud-button");
    (button, image)
}

/// The primary menu: open, fullscreen, about, quit. Built once for the top
/// cluster's menu button.
fn build_menu() -> gtk::gio::Menu {
    let menu_model = gtk::gio::Menu::new();
    menu_model.append(Some(&i18n::t("menu.open")), Some("app.open"));
    menu_model.append(Some(&i18n::t("menu.fullscreen")), Some("app.fullscreen"));
    let secondary = gtk::gio::Menu::new();
    secondary.append(Some(&i18n::t("about.label")), Some("app.about"));
    secondary.append(Some(&i18n::t("menu.quit")), Some("app.quit"));
    menu_model.append_section(None, &secondary);
    menu_model
}

/// The floating top cluster: a start pill with the open button and title, an
/// end pill with the menu and close buttons, and an empty middle strip that
/// drags the borderless window (`GtkWindowHandle`).
struct TopBar {
    handle: gtk::WindowHandle,
    title_label: gtk::Label,
    menu_button: gtk::MenuButton,
}

fn build_top() -> TopBar {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_hexpand(true);

    let left_pill = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    left_pill.add_css_class("hud-pill");
    let (open, _) = glass_button(
        "document-open-symbolic",
        Some("app.open"),
        &i18n::t("header.open"),
    );
    let title_label = gtk::Label::new(Some(&i18n::t("app.name")));
    title_label.add_css_class("hud-title");
    title_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title_label.set_max_width_chars(36);
    title_label.set_single_line_mode(true);
    title_label.set_xalign(0.0);
    left_pill.append(&open);
    left_pill.append(&title_label);

    let right_pill = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    right_pill.add_css_class("hud-pill");
    let (menu_button, _) = icon_menu_button("open-menu-symbolic", &i18n::t("menu.label"));
    menu_button.set_menu_model(Some(&build_menu()));
    if let Some(popover) = menu_button.popover() {
        popover.add_css_class("hud-popover");
        popover.set_has_arrow(false);
    }
    let (close, _) = glass_button(
        "window-close-symbolic",
        Some("app.quit"),
        &i18n::t("menu.quit"),
    );
    right_pill.append(&menu_button);
    right_pill.append(&close);

    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&left_pill);
    row.append(&spacer);
    row.append(&right_pill);

    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&row));
    handle.set_hexpand(true);
    handle.set_margin_top(14);
    handle.set_margin_start(16);
    handle.set_margin_end(16);

    TopBar {
        handle,
        title_label,
        menu_button,
    }
}

/// The floating bottom dock: a seek row (time / slider / duration) over a
/// control row — volume + speed on the start side, prev/play/next centered,
/// pin + fullscreen on the end side.
struct Dock {
    dock: gtk::Box,
    play_image: gtk::Image,
    seek: gtk::Scale,
    time_label: gtk::Label,
    duration_label: gtk::Label,
    volume_button: gtk::MenuButton,
    volume_image: gtk::Image,
    volume_scale: gtk::Scale,
    volume_scale_changed: gtk::glib::SignalHandlerId,
    mute_button: gtk::ToggleButton,
    mute_toggled: gtk::glib::SignalHandlerId,
    speed_button: gtk::MenuButton,
    speed_scale: gtk::Scale,
    pin_button: gtk::ToggleButton,
    fullscreen_image: gtk::Image,
}

fn build_dock(shared: &Shared) -> Dock {
    let dock = gtk::Box::new(gtk::Orientation::Vertical, 8);
    dock.add_css_class("hud-dock");
    dock.set_hexpand(true);

    // Seek row: current time, full-width slider, duration. GTK requires
    // min < max at construction; `refresh` sets the real range once a duration
    // is known. Page increment stays 0 so GTK's native trough click never
    // steps the value out from under our click-to-jump handler.
    let time_label = gtk::Label::new(Some("0:00"));
    time_label.add_css_class("time-label");
    time_label.set_width_chars(5);
    let duration_label = gtk::Label::new(Some("0:00"));
    duration_label.add_css_class("time-label");
    duration_label.set_width_chars(5);
    let seek = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
    seek.set_draw_value(false);
    seek.set_hexpand(true);
    seek.adjustment().set_page_increment(0.0);

    let seek_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    seek_row.append(&time_label);
    seek_row.append(&seek);
    seek_row.append(&duration_label);
    dock.append(&seek_row);

    // Transport row.
    let controls_row = gtk::CenterBox::new();

    let start_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);

    let (volume_button, volume_image) =
        icon_menu_button("audio-volume-high-symbolic", &i18n::t("bar.volume"));
    let volume_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    volume_scale.set_draw_value(false);
    volume_scale.set_size_request(140, -1);
    let volume_scale_changed = {
        let engine = shared.engine.clone();
        let state = shared.state.clone();
        let controls = shared.controls.clone();
        volume_scale.connect_value_changed(move |scale| {
            let value = scale.value();
            if let Err(err) = engine.set_volume(value) {
                tracing::warn!(%err, "set_volume failed");
            } else {
                // Same fold as the wheel step: a following relative step
                // builds on the dragged value, not on the observed one
                // still on its way back.
                let muted = {
                    let mut state = state.borrow_mut();
                    state.request_volume(value);
                    state.muted
                };
                // The change site tells the OSD (ui::volume).
                if let Some(controls) = controls.borrow().as_ref() {
                    controls.show_volume(value, muted);
                }
            }
        })
    };
    let mute = gtk::ToggleButton::builder()
        .icon_name("audio-volume-muted-symbolic")
        .tooltip_text(i18n::t("bar.mute"))
        .build();
    let mute_toggled = {
        let engine = shared.engine.clone();
        let state = shared.state.clone();
        let controls = shared.controls.clone();
        mute.connect_toggled(move |button| {
            let muted = button.is_active();
            if let Err(err) = engine.set_muted(muted) {
                tracing::warn!(%err, "set_muted failed");
            } else {
                let volume = {
                    let mut state = state.borrow_mut();
                    state.request_mute(muted);
                    state.volume
                };
                if let Some(controls) = controls.borrow().as_ref() {
                    controls.show_volume(volume, muted);
                }
            }
        })
    };
    let volume_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    volume_box.append(&mute);
    volume_box.append(&volume_scale);
    let volume_popover = gtk::Popover::builder().child(&volume_box).build();
    volume_popover.set_has_arrow(false);
    volume_popover.add_css_class("hud-popover");
    volume_button.set_popover(Some(&volume_popover));

    let speed_button = gtk::MenuButton::builder()
        .label("1.00×")
        .tooltip_text(i18n::t("bar.speed"))
        .build();
    speed_button.add_css_class("hud-button");
    speed_button.add_css_class("hud-text-button");
    let speed_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.25, 4.0, 0.05);
    speed_scale.set_draw_value(false);
    speed_scale.set_size_request(160, -1);
    speed_scale.set_value(1.0);
    {
        let engine = shared.engine.clone();
        let speed_button = speed_button.clone();
        speed_scale.connect_value_changed(move |scale| {
            let speed = scale.value();
            speed_button.set_label(&format!("{speed:.2}×"));
            if let Err(err) = engine.set_speed(speed) {
                tracing::warn!(%err, "set_speed failed");
            }
        });
    }
    // Quick jumps for the speeds people actually step through. They only
    // move the adjustment: the slider's value-changed handler stays the one
    // path that updates the button label and mpv, so the controls cannot
    // drift apart. ("Normal" was a second reset button; 1.0× in the row
    // does the same job in the same shape as the other presets.)
    let speed_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for (label, speed) in [
        ("1.0×", 1.0_f64),
        ("1.25×", 1.25),
        ("1.50×", 1.5),
        ("1.75×", 1.75),
        ("2.00×", 2.0),
    ] {
        let preset = gtk::Button::builder().label(label).build();
        let speed_scale = speed_scale.clone();
        preset.connect_clicked(move |_| speed_scale.set_value(speed));
        speed_row.append(&preset);
    }
    let speed_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    speed_box.append(&speed_scale);
    speed_box.append(&speed_row);
    let speed_popover = gtk::Popover::builder().child(&speed_box).build();
    speed_popover.set_has_arrow(false);
    speed_popover.add_css_class("hud-popover");
    speed_button.set_popover(Some(&speed_popover));

    start_box.append(&volume_button);
    start_box.append(&speed_button);

    let center_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let (prev, _) = glass_button(
        "media-skip-backward-symbolic",
        Some("app.skip-prev"),
        &i18n::t("bar.prevFile"),
    );
    // Start as a play triangle: the player opens with nothing loaded and
    // this is the control that starts something (the last title — see
    // `toggle_playback`).
    let (play, play_image) = glass_button(
        Controls::play_icon(true),
        Some("app.play-pause"),
        &i18n::t("bar.playPause"),
    );
    play_image.set_pixel_size(22);
    play.add_css_class("play-button");
    let (next, _) = glass_button(
        "media-skip-forward-symbolic",
        Some("app.skip-next"),
        &i18n::t("bar.nextFile"),
    );
    center_box.append(&prev);
    center_box.append(&play);
    center_box.append(&next);

    let end_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    // Pin the window on top (an Aelum compositor window state — see the
    // `compositor` module). It sits with fullscreen because both are
    // window-mode controls: the player as a picture-in-picture while another
    // window is the work. A ToggleButton because `app.pin` carries a boolean
    // state — GTK keeps the button's checked state in step with the action, and
    // `.aelum-pin` is the hook style.css gives the checked state its accent
    // on.
    let (pin, _) = glass_toggle("lock-symbolic", "app.pin", &i18n::t("bar.pin"));
    pin.add_css_class("aelum-pin");
    let (fullscreen, fullscreen_image) = glass_button(
        "view-fullscreen-symbolic",
        Some("app.fullscreen"),
        &i18n::t("bar.fullscreen"),
    );
    end_box.append(&pin);
    end_box.append(&fullscreen);

    controls_row.set_start_widget(Some(&start_box));
    controls_row.set_center_widget(Some(&center_box));
    controls_row.set_end_widget(Some(&end_box));
    dock.append(&controls_row);

    Dock {
        dock,
        play_image,
        seek,
        time_label,
        duration_label,
        volume_button,
        volume_image,
        volume_scale,
        volume_scale_changed,
        mute_button: mute,
        mute_toggled,
        speed_button,
        speed_scale,
        pin_button: pin,
        fullscreen_image,
    }
}

/// Double-click pair state machine: `last` is the previous press time
/// (0 = none). A press within `gap` of it completes a pair: report
/// `fired` and reset, so a third click starts over instead of chaining
/// (`GestureClick`'s failure mode: its counter climbs past 2 and the
/// binding sticks). Returns the new state.
fn click_pair(last: i64, now: i64, gap: i64) -> (i64, bool) {
    if last != 0 && now - last <= gap {
        (0, true)
    } else {
        (now, false)
    }
}

/// Build the window: video fills everything; the translucent HUD floats over
/// it and fades out on idle in both windowed and fullscreen mode.
pub fn build_window(app: &adw::Application, shared: &Shared) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::new(app);
    window.set_title(Some(i18n::t("app.name").as_str()));
    // 16:9 for the content area: the video fills it (the HUD floats over it),
    // so a 16:9 default shows typical content with no letterbox bars.
    window.set_default_size(1024, 576);
    // Borderless: the HUD is the entire interface, and a floating player
    // should not carry a second titlebar around the picture.
    window.set_decorated(false);
    window.add_css_class("player-window");

    let video = VideoArea::new(shared.engine.clone());

    let top = build_top();
    let dock = build_dock(shared);
    let seek_handle = seek::attach(&dock.seek, &shared.engine);

    let top_revealer = gtk::Revealer::new();
    top_revealer.set_child(Some(&top.handle));
    top_revealer.set_transition_type(gtk::RevealerTransitionType::Crossfade);
    top_revealer.set_transition_duration(180);
    top_revealer.set_halign(gtk::Align::Fill);
    top_revealer.set_valign(gtk::Align::Start);
    top_revealer.set_hexpand(true);
    top_revealer.set_reveal_child(true);

    let dock_clamp = adw::Clamp::new();
    dock_clamp.set_maximum_size(760);
    dock_clamp.set_tightening_threshold(640);
    dock_clamp.set_child(Some(&dock.dock));
    dock_clamp.set_margin_start(16);
    dock_clamp.set_margin_end(16);
    dock_clamp.set_margin_bottom(16);
    let bottom_revealer = gtk::Revealer::new();
    bottom_revealer.set_child(Some(&dock_clamp));
    bottom_revealer.set_transition_type(gtk::RevealerTransitionType::Crossfade);
    bottom_revealer.set_transition_duration(180);
    bottom_revealer.set_halign(gtk::Align::Fill);
    bottom_revealer.set_valign(gtk::Align::End);
    bottom_revealer.set_hexpand(true);
    bottom_revealer.set_reveal_child(true);

    let volume_osd = volume::build(shared);

    let controls = Controls {
        top_revealer,
        bottom_revealer,
        title_label: top.title_label,
        play_image: dock.play_image,
        seek: dock.seek,
        time_label: dock.time_label,
        duration_label: dock.duration_label,
        volume_button: dock.volume_button,
        volume_image: dock.volume_image,
        volume_scale: dock.volume_scale,
        volume_scale_changed: Rc::new(dock.volume_scale_changed),
        mute_button: dock.mute_button,
        mute_toggled: Rc::new(dock.mute_toggled),
        speed_button: dock.speed_button,
        speed_scale: dock.speed_scale,
        menu_button: top.menu_button,
        pin_button: dock.pin_button,
        fullscreen_image: dock.fullscreen_image,
        volume_osd: volume_osd.clone(),
        seeking: seek_handle.seeking,
        seek_settle: seek_handle.seek_settle,
        hover: Rc::new(Cell::new(0)),
        dragging: Rc::new(Cell::new(false)),
        revealed: Rc::new(Cell::new(true)),
        last_motion: Rc::new(Cell::new(now_ms())),
        last_pos: Rc::new(Cell::new((-1.0, -1.0))),
    };

    let overlay = gtk::Overlay::new();
    overlay.set_size_request(480, 270);
    overlay.set_child(Some(&video));
    overlay.add_overlay(&controls.top_revealer);
    overlay.add_overlay(&controls.bottom_revealer);
    // The volume OSD on the right edge: shown on any volume change, fading
    // again on its own, and draggable while up (see `ui::volume`).
    overlay.add_overlay(volume_osd.revealer());

    // Drop feedback: a dashed glass frame and a hint drawn *over* the video
    // (topmost overlay child), hidden until a file drag enters the window. A
    // window-level CSS outline would not do: the GLArea paints over it.
    let drop_hint = gtk::Label::builder()
        .label(i18n::t("drop.hint"))
        .xalign(0.5)
        .yalign(0.5)
        .build();
    drop_hint.add_css_class("drop-hint");
    drop_hint.set_halign(gtk::Align::Fill);
    drop_hint.set_valign(gtk::Align::Fill);
    drop_hint.set_visible(false);
    drop_hint.set_can_target(false);
    overlay.add_overlay(&drop_hint);

    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&overlay));
    window.set_content(Some(&toasts));
    *shared.toasts.borrow_mut() = Some(toasts);
    *shared.controls.borrow_mut() = Some(controls.clone());

    // RTL locales mirror the layout (ar-SA, fa-IR, he-IL). Done here, once the
    // tree is assembled, so every control is covered — see `apply_rtl` for why
    // setting the direction on the window alone does nothing. The video surface
    // is unaffected: mpv draws in its own coordinates.
    apply_rtl(&window);

    // Pointer anywhere in the window: controls come back.
    let motion = gtk::EventControllerMotion::new();
    {
        let controls = controls.clone();
        motion.connect_motion(move |_, x, y| {
            // Ignore the synthetic same-position motion events (see `last_pos`).
            if controls.last_pos.replace((x, y)) != (x, y) {
                controls.poke();
            }
        });
    }
    window.add_controller(motion);

    // Resting the pointer on either HUD cluster (or a popover) must not hide
    // it — the interface does not vanish out from under a hand that is already
    // reaching for it.
    let mut hover_targets: Vec<gtk::Widget> = vec![dock.dock.clone().upcast()];
    if let Some(handle) = controls.top_revealer.child() {
        hover_targets.push(handle);
    }
    for target in &hover_targets {
        let hover_motion = gtk::EventControllerMotion::new();
        {
            let on_enter = controls.clone();
            hover_motion.connect_enter(move |_, _, _| {
                on_enter.hover.set(on_enter.hover.get() + 1);
                on_enter.poke();
            });
            let on_leave = controls.clone();
            hover_motion.connect_leave(move |_| {
                on_leave.hover.set(on_leave.hover.get().saturating_sub(1));
                on_leave.poke();
            });
        }
        target.add_controller(hover_motion);
    }

    // Keyboard activity counts too: with the HUD able to hide while windowed,
    // a key that changes playback (pause, a seek, a skip) has to bring the
    // controls back — otherwise the only feedback for the key is the video
    // itself.
    let keys = gtk::EventControllerKey::new();
    {
        let controls = controls.clone();
        keys.connect_key_pressed(move |_, _, _, _| {
            controls.poke();
            glib::Propagation::Proceed
        });
    }
    window.add_controller(keys);

    // Idle check: a 500 ms tick is cheaper than re-arming a source on every
    // motion event.
    glib::timeout_add_local(Duration::from_millis(IDLE_TICK_MS), {
        let controls = controls.clone();
        let state = shared.state.clone();
        move || {
            controls.idle_tick(&state.borrow());
            glib::ControlFlow::Continue
        }
    });

    // Double-click on the video toggles fullscreen. Play/pause is *not* bound
    // to clicking the video (that was an easy accidental pause); it lives on
    // the dock and Space.
    //
    // Manual pair detection, not `GestureClick`: its multi-press counter
    // keeps climbing while clicks stay inside its timing window (3, 4, 5…),
    // so `n_press == 2` matches only the first pair and the binding then
    // appears stuck no matter how often you double-click. A non-claiming
    // legacy controller plus a timestamp pair is stateless per pair and
    // always re-arms; the gap honours the `gtk-double-click-time` setting.
    let dbl = gtk::EventControllerLegacy::new();
    {
        let window_clone = window.clone();
        let last_press = Rc::new(Cell::new(0i64));
        dbl.connect_event(move |_ctrl, event| {
            if event.event_type() == gtk::gdk::EventType::ButtonPress
                && let Some(button) = event.downcast_ref::<gtk::gdk::ButtonEvent>()
                && button.button() == 1
            {
                let now = now_ms();
                let gap = gtk::Settings::default()
                    .map_or(400, |s| s.gtk_double_click_time())
                    .max(1) as i64;
                let (state, fired) = click_pair(last_press.get(), now, gap);
                last_press.set(state);
                if fired {
                    if window_clone.is_fullscreen() {
                        window_clone.unfullscreen();
                    } else {
                        window_clone.fullscreen();
                    }
                }
            }
            glib::Propagation::Proceed
        });
    }
    video.add_controller(dbl);

    dnd::attach(&window, &drop_hint, &controls, shared);

    // Wheel anywhere in the window steps the volume through `app.volume-rel`,
    // the same action the Up/Down keys use. The HUD's own sliders claim
    // their scroll sequences first, so this never steals them (see `ui::volume`).
    volume::attach_scroll(&window);

    // Keep the fullscreen controls honest: the glyph swaps as the window
    // enters/leaves fullscreen, and entering is user activity that brings the
    // floating HUD back.
    window.connect_fullscreened_notify({
        let controls = controls.clone();
        move |window| {
            let fullscreen = window.is_fullscreen();
            controls.fullscreen_image.set_icon_name(Some(if fullscreen {
                "view-restore-symbolic"
            } else {
                "view-fullscreen-symbolic"
            }));
            controls.poke();
        }
    });

    // A failed GL attach otherwise shows up as an unexplained black window
    // (that cost two debugging sessions), so say so out loud instead.
    let engine = shared.engine.clone();
    let toasts_slot = shared.toasts.clone();
    glib::timeout_add_local(Duration::from_millis(1500), move || {
        if !engine.inner().has_render()
            && let Some(overlay) = toasts_slot.borrow().as_ref()
        {
            overlay.add_toast(adw::Toast::new(&i18n::t("toast.noGl")));
        }
        glib::ControlFlow::Break
    });

    let window_slot = shared.window.clone();
    window.connect_close_request(move |_| {
        *window_slot.borrow_mut() = None;
        gtk::glib::Propagation::Proceed
    });

    window.present();
    window
}

#[cfg(test)]
mod tests {
    use super::click_pair;

    #[test]
    fn ten_rapid_clicks_never_stick() {
        // The reported bug: after the first pair, `GestureClick`'s counter
        // climbed to 3, 4, 5… and no further double click registered.
        let gap = 400;
        let mut state = 0;
        let mut fired = Vec::new();
        for i in 0..10 {
            let now = 1000 + i * 100;
            let (next, hit) = click_pair(state, now, gap);
            state = next;
            if hit {
                fired.push(now);
            }
        }
        // Five clean pairs, spread across the whole burst — not just the first.
        assert_eq!(fired.len(), 5);
        assert_eq!(fired[4], 1900);
    }

    #[test]
    fn clicks_outside_the_gap_are_singles() {
        let (state, hit) = click_pair(0, 1000, 400);
        assert!(!hit);
        let (state, hit) = click_pair(state, 1600, 400);
        assert!(!hit);
        assert_eq!(state, 1600);
    }

    #[test]
    fn a_third_click_starts_a_new_pair() {
        // double + single must not chain into another double.
        let (state, hit) = click_pair(1000, 1100, 400);
        assert!(hit && state == 0);
        let (state, hit) = click_pair(state, 1200, 400);
        assert!(!hit && state == 1200);
    }
}
