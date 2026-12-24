//! Polymorphic helpers for [`smithay::desktop::Window`] that hide the
//! xdg / xwayland branch.
//!
//! [`Window`] internally wraps either an xdg `ToplevelSurface` or an
//! [`X11Surface`]. Most operations on Window are already polymorphic
//! (mapping, geometry, activation), but the wayland-protocol-shaped
//! ones — sending close, sending pending configures, fetching the
//! surface that should receive keyboard focus — go down different
//! code paths. These free functions let the rest of the WM stay
//! ignorant of which kind of window it's holding.

use std::time::{Duration, Instant};

use smithay::{
    desktop::Window,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle},
    wayland::seat::WaylandFocus,
};

/// The [`WlSurface`] that should receive keyboard focus for `window`.
///
/// - xdg toplevels: the toplevel's own `wl_surface`.
/// - X11 toplevels: the wayland surface XWayland binds via
///   `xwayland_shell_v1`. May be `None` if the X11 client hasn't
///   committed its surface yet — caller should skip focus updates
///   rather than panic.
pub fn focus_surface(window: &Window) -> Option<WlSurface> {
    window.wl_surface().map(|s| s.into_owned())
}

/// The [`KeyboardFocusTarget`] for `window`, used wherever we move keyboard
/// focus. X11 windows resolve to the [`X11Surface`] variant so smithay drives
/// `XSetInputFocus` / `WM_TAKE_FOCUS` — focusing only the bare `wl_surface`
/// leaves an X client with no keyboard input (see [`crate::focus`]).
///
/// [`KeyboardFocusTarget`]: crate::focus::KeyboardFocusTarget
/// [`X11Surface`]: smithay::xwayland::X11Surface
pub fn keyboard_focus(window: &Window) -> Option<crate::focus::KeyboardFocusTarget> {
    use crate::focus::KeyboardFocusTarget;
    if let Some(x11) = window.x11_surface() {
        return Some(KeyboardFocusTarget::X11(x11.clone()));
    }
    window
        .wl_surface()
        .map(|s| KeyboardFocusTarget::Wayland(s.into_owned()))
}

/// Push a pending configure to `window` (xdg-only). X11 surfaces ack
/// their configure synchronously inside the XwmHandler request, so
/// there's nothing to flush here.
pub fn send_pending_configure(window: &Window) {
    if let Some(t) = window.toplevel() {
        t.send_pending_configure();
    }
}

/// `(title, app_id)` for either an xdg toplevel or an X11 window. X11
/// surfaces use their `WM_CLASS` second field as the app_id equivalent —
/// the same thing window rules match and the bar surfaces as the app
/// label. Empty strings when the client hasn't set them yet.
pub fn window_title_app_id(window: &Window) -> (String, String) {
    use smithay::wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData};
    if let Some(toplevel) = window.toplevel() {
        return with_states(toplevel.wl_surface(), |states| {
            let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() else {
                return (String::new(), String::new());
            };
            let g = data.lock().unwrap();
            (
                g.title.clone().unwrap_or_default(),
                g.app_id.clone().unwrap_or_default(),
            )
        });
    }
    if let Some(x11) = window.x11_surface() {
        return (x11.title(), x11.class());
    }
    (String::new(), String::new())
}

/// Ask the client to close `window`. xdg sends `xdg_toplevel.close`;
/// X11 sends `WM_DELETE_WINDOW` (or terminates the client if the
/// window opts out of the protocol).
pub fn send_close(window: &Window) {
    if let Some(t) = window.toplevel() {
        t.send_close();
    } else if let Some(x) = window.x11_surface() {
        x.close().ok();
    }
}

/// Compare a [`Window`] to a [`WlSurface`] for equality. Cheap to call
/// in `find()` predicates; works for both window kinds.
pub fn matches_surface(window: &Window, surface: &WlSurface) -> bool {
    window.wl_surface().is_some_and(|s| &*s == surface)
}

/// Push `loc` (compositor-space coordinates) to the X11 client as its
/// root-window position. No-op for xdg windows — wayland clients don't
/// know their on-screen coordinates and don't need to.
///
/// X11 popup menus (GIMP's File menu, etc.) compute their on-screen
/// position by asking the X server where their parent toplevel lives in
/// root coords; if we move the window via `space.map_element` without
/// also calling `x11.configure`, that root-coord cache stays stale and
/// the popup spawns at the wrong place until something else (a resize,
/// a tile) re-syncs it.
pub fn sync_x11_location(window: &Window, loc: Point<i32, Logical>) {
    let Some(x11) = window.x11_surface() else {
        return;
    };
    let size = window.geometry().size;
    let _ = x11.configure(Rectangle::new(loc, size));
}

/// Minimum spacing between X11 `ConfigureWindow` requests sent while a
/// pointer grab drags or resizes an X11 window: about one per frame.
pub const X11_GRAB_CONFIGURE_INTERVAL: Duration = Duration::from_millis(16);

/// Coalesces the X11 configures a move or resize grab would send on every
/// pointer motion into at most one per [`X11_GRAB_CONFIGURE_INTERVAL`],
/// with the final geometry sent when the grab ends.
///
/// XWM requests are written synchronously on the event-loop thread, and a
/// write blocks once XWayland stops draining its socket. A high-rate mouse
/// produces up to ~1000 motions a second, so sending one configure per
/// motion fills that socket quickly when XWayland stalls and freezes the
/// whole compositor mid-drag. Throttling cuts the request rate by more
/// than an order of magnitude. It narrows that window; it does not remove
/// it, since any write to a wedged XWayland can still block.
#[derive(Debug, Default)]
pub struct X11ConfigureThrottle {
    last_sent_at: Option<Instant>,
    last_sent: Option<Rectangle<i32, Logical>>,
    pending: Option<Rectangle<i32, Logical>>,
}

impl X11ConfigureThrottle {
    /// Record `rect` as the latest geometry at time `now`. Returns the
    /// geometry to send now, or `None` if the send should wait (the
    /// geometry is kept for a later [`offer`](Self::offer) or
    /// [`flush`](Self::flush)) or nothing has changed.
    pub fn offer(
        &mut self,
        rect: Rectangle<i32, Logical>,
        now: Instant,
    ) -> Option<Rectangle<i32, Logical>> {
        if self.last_sent == Some(rect) {
            self.pending = None;
            return None;
        }
        let due = self
            .last_sent_at
            .is_none_or(|t| now.saturating_duration_since(t) >= X11_GRAB_CONFIGURE_INTERVAL);
        if due {
            self.pending = None;
            self.last_sent_at = Some(now);
            self.last_sent = Some(rect);
            Some(rect)
        } else {
            self.pending = Some(rect);
            None
        }
    }

    /// The held-back geometry that still has to be sent, if any. Call
    /// when the grab ends so the client learns its final geometry.
    pub fn flush(&mut self) -> Option<Rectangle<i32, Logical>> {
        let rect = self.pending.take()?;
        self.last_sent = Some(rect);
        Some(rect)
    }
}

/// Send `rect` to `window`'s X11 client through `throttle`. No-op for
/// xdg windows.
pub fn configure_x11_throttled(
    window: &Window,
    throttle: &mut X11ConfigureThrottle,
    rect: Rectangle<i32, Logical>,
) {
    let Some(x11) = window.x11_surface() else {
        return;
    };
    if let Some(rect) = throttle.offer(rect, Instant::now()) {
        let _ = x11.configure(rect);
    }
}

/// Send whatever geometry `throttle` is still holding back. No-op for
/// xdg windows.
pub fn flush_x11_configure(window: &Window, throttle: &mut X11ConfigureThrottle) {
    let Some(x11) = window.x11_surface() else {
        return;
    };
    if let Some(rect) = throttle.flush() {
        let _ = x11.configure(rect);
    }
}

#[cfg(test)]
mod throttle_tests {
    use super::*;

    fn rect(x: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, 0).into(), (100, 100).into())
    }

    #[test]
    fn first_offer_sends_immediately() {
        let mut t = X11ConfigureThrottle::default();
        assert_eq!(t.offer(rect(1), Instant::now()), Some(rect(1)));
        assert_eq!(t.flush(), None);
    }

    #[test]
    fn offers_inside_interval_coalesce_to_latest() {
        let mut t = X11ConfigureThrottle::default();
        let t0 = Instant::now();
        assert_eq!(t.offer(rect(1), t0), Some(rect(1)));
        let ms = Duration::from_millis(1);
        assert_eq!(t.offer(rect(2), t0 + ms), None);
        assert_eq!(t.offer(rect(3), t0 + 2 * ms), None);
        assert_eq!(t.flush(), Some(rect(3)));
        assert_eq!(t.flush(), None);
    }

    #[test]
    fn offer_after_interval_sends_and_clears_pending() {
        let mut t = X11ConfigureThrottle::default();
        let t0 = Instant::now();
        t.offer(rect(1), t0);
        assert_eq!(t.offer(rect(2), t0 + Duration::from_millis(1)), None);
        let later = t0 + X11_GRAB_CONFIGURE_INTERVAL;
        assert_eq!(t.offer(rect(3), later), Some(rect(3)));
        assert_eq!(t.flush(), None);
    }

    #[test]
    fn unchanged_geometry_is_not_resent() {
        let mut t = X11ConfigureThrottle::default();
        let t0 = Instant::now();
        t.offer(rect(1), t0);
        let later = t0 + X11_GRAB_CONFIGURE_INTERVAL;
        assert_eq!(t.offer(rect(1), later), None);
        assert_eq!(t.flush(), None);
    }

    #[test]
    fn returning_to_sent_geometry_drops_pending() {
        let mut t = X11ConfigureThrottle::default();
        let t0 = Instant::now();
        t.offer(rect(1), t0);
        // Moving away and back inside one interval leaves nothing to flush.
        assert_eq!(t.offer(rect(2), t0 + Duration::from_millis(1)), None);
        assert_eq!(t.offer(rect(1), t0 + Duration::from_millis(2)), None);
        assert_eq!(t.flush(), None);
    }
}
