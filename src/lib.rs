//! Library crate for shoestring-wm.
//!
//! The compositor's modules live here so two consumers can share them: the
//! `shoestring-wm` binary ([`crate`]'s `src/main.rs`) and the out-of-tree WLCS
//! conformance harness (`crates/wlcs-shoestring`, a cdylib that constructs
//! [`state::ShoestringWm`] headless and drives it as a Wayland server under the
//! test suite). Only the items those consumers reach are `pub`; everything else
//! is crate-internal.
#![allow(irrefutable_let_patterns)]

pub mod backend;
pub mod binds;
pub mod capture_stream;
mod child_pipe;
pub mod child_reaper;
mod clipboard;
mod config_watcher;
mod confirm;
mod cursor;
pub mod decorations;
pub mod diag_overlay;
mod drag;
pub mod drawing;
mod ext_screencopy;
mod ext_workspace;
pub mod focus;
mod foreign_toplevel_mgmt;
#[cfg(feature = "tty")]
mod gamma_control;
mod grabs;
mod handlers;
mod idle_lock;
mod inject;
mod input;
// libinput device tuning — only the udev/TTY backend has real input devices.
#[cfg(feature = "tty")]
mod input_config;
mod ipc;
mod layout;
pub mod metrics;
mod output_management;
mod picker;
mod power;
pub mod presentation;
pub mod profiling;
mod remote;
mod remote_command;
mod remote_lease;
mod remote_screenshot;
pub mod render;
mod scale;
mod screencopy;
pub mod state;
mod virtual_pointer;
pub mod wallpaper;
pub mod window_capture;
pub mod window_ext;
mod window_rules;
mod workspace;
mod xwayland;

/// Parse a `WIDTHxHEIGHT` size spec (e.g. `1360x856`, case-insensitive `x`),
/// returning `Some((w, h))` only for two strictly-positive integers. Shared by
/// the `--output-size` CLI validation in `main` and the headless backend's
/// virtual-output sizing so the two never disagree on what a valid spec is.
pub fn parse_output_size(spec: &str) -> Option<(i32, i32)> {
    let (w, h) = spec.split_once(['x', 'X'])?;
    let w: i32 = w.trim().parse().ok()?;
    let h: i32 = h.trim().parse().ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

/// Import the named environment variables into the systemd user manager via
/// `systemctl --user import-environment` *and* into the D-Bus activation
/// environment via `dbus-update-activation-environment`, so D-Bus-activated
/// services (portals, notification daemons, …) inherit them. Both are needed:
/// dbus-daemon spawns a `.service` without `SystemdService=` (e.g. our portal
/// backend) from its own activation env, which the systemd import never
/// touches. A no-op-with-warning when either tool is absent — non-systemd
/// sessions stay first-class. Called from `main` (for `WAYLAND_DISPLAY`) and
/// from [`xwayland`] (for `DISPLAY`, once Xwayland is up).
pub fn import_systemd_env(vars: &[&str]) {
    match std::process::Command::new("systemctl")
        .arg("--user")
        .arg("import-environment")
        .args(vars)
        .status()
    {
        Ok(s) if s.success() => {}
        Ok(s) => tracing::warn!(status = %s, "systemctl import-environment exited non-zero"),
        Err(e) => tracing::warn!(error = %e, "systemctl import-environment failed"),
    }
    match std::process::Command::new("dbus-update-activation-environment")
        .args(vars)
        .status()
    {
        Ok(s) if s.success() => {}
        Ok(s) => tracing::warn!(status = %s, "dbus-update-activation-environment exited non-zero"),
        Err(e) => tracing::warn!(error = %e, "dbus-update-activation-environment failed"),
    }
}

/// systemd user units for the portal frontend and the backends a
/// shoestring-wm session routes to (see `resources/shoestring-wm-portals.conf`).
/// Our own backend is not listed: it is D-Bus-activated without a systemd
/// unit and exits by itself when its compositor goes away.
const PORTAL_UNITS: &[&str] = &[
    "xdg-desktop-portal.service",
    "xdg-desktop-portal-gtk.service",
    "xdg-desktop-portal-gnome.service",
];

/// Restart portal services left over from an earlier compositor in the same
/// login, so they pick up the new `WAYLAND_DISPLAY`. Call it after
/// [`import_systemd_env`] has pushed that variable.
///
/// The systemd user manager and the session bus outlive the compositor. When
/// the WM restarts inside one login (an upgrade, a crash, a logout and
/// login again), the frontend and the GTK backend keep running against
/// the dead display. The GTK backend then exits, D-Bus re-activates it
/// before the new compositor is up, and it fails. The frontend stays up,
/// and its Settings and session calls time out until someone restarts it
/// by hand.
///
/// `try-restart` restarts only units that are already running, so a fresh
/// login, where nothing has started yet, is left alone. `--no-block` matters:
/// the compositor's event loop is not running yet, and a restarted backend
/// connects to it, so waiting for the restart job would stall startup.
/// A missing `systemctl` (a non-systemd session) or a missing unit is logged
/// at debug level and otherwise ignored.
pub fn restart_portal_services() {
    for unit in PORTAL_UNITS {
        match std::process::Command::new("systemctl")
            .args(["--user", "try-restart", "--no-block", unit])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
        {
            Ok(s) if s.success() => tracing::debug!(unit, "portal unit try-restarted"),
            // systemctl's exit code 5: the unit is not installed.
            Ok(s) => tracing::debug!(unit, status = %s, "portal unit not restarted"),
            Err(e) => {
                tracing::debug!(error = %e, "systemctl unavailable; not restarting portals");
                return;
            }
        }
    }
}
