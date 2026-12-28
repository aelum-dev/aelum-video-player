//! A floating translucent HUD over the video surface.
//!
//! The window is borderless and filled by the video; a `gtk::Overlay` carries
//! two glass clusters: a top row (open + title, menu + close; also the drag
//! handle) and a bottom dock (seek row over transport/volume/speed/pin/
//! fullscreen). Both fade out together when the pointer has been idle,
//! mpv-style, in windowed and fullscreen mode alike. Every control acts
//! through `player_core`'s engine trait — never on mpv directly. Files dragged
//! onto the window open too (a `DropTarget` on the window; see [`dnd`]).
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

mod controls;
mod dnd;
mod seek;
mod volume;
mod window;

pub use controls::Controls;
pub use window::build_window;

/// Monotonic milliseconds — the clock every idle/settle timer here shares.
pub(super) fn now_ms() -> i64 {
    gtk::glib::monotonic_time() / 1000
}
