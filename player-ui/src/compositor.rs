//! The Aelum compositor seam. "Pinned" is the compositor's window state, not a
//! GTK property — only the compositor knows what "stay above ordinary windows,
//! on every workspace" means — so the player asks for the change through
//! `aelum-control` and reads it back from the compositor's own event stream.
//! The compositor action is `pinwindow <id> on|off`/`toggle`; the `-j clients`
//! listing carries `pinned` and the window id.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use gtk::glib;

/// How often the event socket is drained. The read never blocks, so this only
/// bounds how soon a change made outside the player is reflected in the button.
const PIN_POLL_MS: u64 = 300;

/// Our window as the compositor lists it: its id and pinned state.
fn own_window() -> Option<(u64, bool)> {
    let output = Command::new("aelum-control")
        .args(["-j", "clients"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let clients: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let pid = i64::from(std::process::id());
    let client = clients
        .as_array()?
        .iter()
        .find(|client| client["pid"].as_i64() == Some(pid))?;
    Some((client["id"].as_u64()?, client["pinned"].as_bool()?))
}

/// This window's pinned state as the compositor sees it. `None` when there is
/// no Aelum session or no listable window, which is the signal to leave the
/// caller's state alone rather than guess.
fn pinned_now() -> Option<bool> {
    own_window().map(|(_, pinned)| pinned)
}

/// Ask the compositor to pin (`on`) or unpin *this* window, then read the
/// state back. The selector is our window id from `aelum-control -j clients`, so
/// the button works whatever has focus.
///
/// `None` = there is nothing to read back from (no `aelum-control`, no window,
/// no session), and the caller keeps what it asked for.
pub fn set_pin(on: bool) -> Option<bool> {
    let (id, _) = own_window()?;
    let state = if on { "on" } else { "off" };
    let id_text = id.to_string();
    match Command::new("aelum-control")
        .args(["dispatch", "pinwindow", &id_text, state])
        .output()
    {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            tracing::warn!(
                code = ?output.status.code(),
                stdout = %String::from_utf8_lossy(&output.stdout),
                stderr = %String::from_utf8_lossy(&output.stderr),
                "aelum-control pin failed"
            );
        }
        Err(err) => {
            tracing::warn!(%err, "could not run aelum-control — not an Aelum session?");
            return None;
        }
    }
    pinned_now()
}

/// Keep the caller's idea of the pin state equal to the window's real one.
///
/// The compositor's IPC event socket streams one JSON line per event for every
/// window — a pin action emits `window-pin-changed`. Any such event makes us
/// re-read our own window through `aelum-control -j clients` instead of
/// trusting what we last asked for: a consumer that pins or unpins with its own
/// control sees the button follow, and the button never claims a state the
/// compositor does not have.
///
/// Non-blocking read on a slow timer: no thread, no per-event source, and the
/// poll only decides how fast an outside change shows up. The socket is the
/// same one `aelum-control` uses: `$AELUM_SOCKET`, else
/// `$XDG_RUNTIME_DIR/aelum-$WAYLAND_DISPLAY.sock`.
pub fn watch_pin_state(on_pin: impl Fn(bool) + 'static) {
    let Some(path) = event_socket() else {
        return;
    };
    let Ok(mut socket) = UnixStream::connect(&path) else {
        tracing::info!(
            path = %path.display(),
            "no Aelum compositor event socket: the pin button will not follow changes made outside it"
        );
        return;
    };
    if socket.write_all(b"events\n").is_err() || socket.set_nonblocking(true).is_err() {
        return;
    }

    let mut buffer = String::new();
    let mut chunk = [0u8; 4096];
    glib::timeout_add_local(Duration::from_millis(PIN_POLL_MS), move || {
        match socket.read(&mut chunk) {
            // 0 bytes = the compositor closed it; a closed socket is not worth
            // re-opening, the player's own clicks still work.
            Ok(0) => return glib::ControlFlow::Break,
            Ok(read) => buffer.push_str(&String::from_utf8_lossy(&chunk[..read])),
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(err) => {
                tracing::debug!(%err, "Aelum compositor event socket stopped");
                return glib::ControlFlow::Break;
            }
        }
        // One event per line; the first line is the subscription's `ok`.
        while let Some(end) = buffer.find('\n') {
            let line = buffer[..end].to_owned();
            buffer.drain(..=end);
            let Ok(event) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if event["name"].as_str() == Some("window-pin-changed")
                && let Some(pinned) = pinned_now()
            {
                on_pin(pinned);
            }
        }
        glib::ControlFlow::Continue
    });
}

/// The compositor's IPC socket path, resolved the way `aelum-control` does.
fn event_socket() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("AELUM_SOCKET") {
        return Some(PathBuf::from(path));
    }
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-1".to_owned());
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    Some(dir.join(format!("aelum-{display}.sock")))
}
