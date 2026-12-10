XDG Desktop Portals
===================

Desktop portals (``xdg-desktop-portal``, "xdp") are the D-Bus services
that let sandboxed and toolkit apps open file dialogs, read settings,
and - the headline feature - share your screen in a video call. The
portal *frontend* is desktop-agnostic; it delegates each portal
interface to an *implementation backend* chosen by ``$XDG_CURRENT_DESKTOP``.

shoestring-wm sets ``XDG_CURRENT_DESKTOP=shoestring-wm`` (in
``shoestring-wm-session``), which appears in no backend's built-in
``UseIn=`` list. Without a configuration file telling the frontend which
backend to use, screen-capture portals have *no* implementation and
screen sharing silently fails. The config + descriptor files shipped under
``resources/`` close that gap.

Backend selection
-----------------

``resources/shoestring-wm-portals.conf`` maps portal interfaces to
backends for our desktop:

- ``ScreenCast`` → **xdg-desktop-portal-shoestring**, our own backend
  (below);
- ``Screenshot`` → **xdg-desktop-portal-shoestring**, the same backend;
- everything else (file chooser, settings, …) → the **GTK** backend.

Serving both screen-capture interfaces ourselves means the session needs
**no xdg-desktop-portal-wlr** at all.

The shoestring portal backend
------------------------------

``xdg-desktop-portal-shoestring`` is a small standalone D-Bus service
(``org.freedesktop.impl.portal.desktop.shoestring``) that implements
``org.freedesktop.impl.portal.ScreenCast`` **and**
``org.freedesktop.impl.portal.Screenshot``. For ScreenCast it feeds
PipeWire itself and offers consumers shm buffers, which every consumer
handles. ``[portal] screencast_dmabuf = true`` additionally offers zero-copy
dmabuf ahead of shm, which browsers and OBS take - but it is off by default
because Zoom, given a GPU, picks the dmabuf offer and renders it black.

For Screenshot it captures a frame and writes a PNG, returning its
``file://`` URI to the frontend. A non-interactive request grabs the whole
default output; an ``interactive`` request shells out to
``shoestring-screenshot --region`` so the user can rubber-band a rectangle
with the ``shoestring-region`` picker. ``PickColor`` (the eyedropper) is
served too: the user clicks the pixel via the ``shoestring-region`` overlay
and the backend returns its RGB. (Under fractional output scaling the sampled
pixel can be off by the fractional/integer scale ratio, which is harmless for
picking a color from a roughly-uniform region.)

Choosing what to share
----------------------

When a screencast starts and more than one output is connected, the backend
has to pick which one to share. It looks, in order, at:

1. a **pin** - ``[portal] screencast_output`` in ``config.toml`` (or the
   ``$SHOESTRING_SCREENCAST_OUTPUT`` override) naming a connector; deterministic,
   no prompt;
2. the **only** connected output, if there is just one;
3. the **chooser** - ``[portal] screencast_chooser`` (or
   ``$SHOESTRING_SCREENCAST_CHOOSER``): ``region`` (the default) pops the
   ``shoestring-region`` overlay and you click the monitor to share; ``none``
   silently shares the first output; anything else is run as a dmenu-style
   command (connector names on its stdin, the chosen line on its stdout).

Only an explicit cancel (Escape in the overlay, or a non-zero exit / empty
selection from a command chooser) aborts the share; a misconfigured chooser
degrades to the first output with a warning. See :doc:`configuration`.

The backend advertises the HIDDEN and EMBEDDED cursor modes: an app that asks
to **hide** the cursor gets frames captured with ``overlay_cursor`` off;
otherwise the cursor is composited into the frame (EMBEDDED). The METADATA
cursor mode (a separate cursor-position channel) is not offered.

Both interfaces capture frames from the compositor over the same
``zwlr_screencopy_v1`` protocol used by ``shoestring-screenshot``, so the
compositor needs no portal-specific code, and a fault in the portal
(PipeWire/D-Bus) cannot take down the desktop. They honor the
**screen-capture gate**: the
``zwlr_screencopy`` manager is only advertised while capture is enabled, so
a cast or screenshot fails cleanly until you turn it on
(``shoestring-ctl screen-capture on`` for the session, or
``general.screen_capture_enabled = true`` in the config; see
:doc:`configuration`).

The backend lives exactly as long as the compositor it was started for: it
holds an idle connection to ``$WAYLAND_DISPLAY`` and exits when that
compositor goes away, releasing its bus name for the next session's portal
(the systemd user manager and session bus outlive a logout, so it would
otherwise linger). It never takes the name over from a running instance, so a
nested or headless shoestring-wm started inside a session - whose autostart
launches a second portal - leaves the session's portal in charge. If no
compositor is reachable at startup it logs a warning and runs unwatched.

Installation
------------

Packages install everything below; do it by hand only for a
``cargo``-built tree. **The placement matters** - get the descriptor's
directory wrong and the frontend silently ignores the backend.

The routing config goes where the frontend looks for
``<desktop>-portals.conf`` (``$XDG_CONFIG_HOME`` is honored)::

    sudo install -Dm644 resources/shoestring-wm-portals.conf \
        /usr/share/xdg-desktop-portal/shoestring-wm-portals.conf
    # or per-user: ~/.config/xdg-desktop-portal/shoestring-wm-portals.conf

The backend binary, its ``*.portal`` descriptor, and its D-Bus activation
file::

    sudo install -Dm755 target/release/xdg-desktop-portal-shoestring \
        /usr/libexec/xdg-desktop-portal-shoestring
    sudo install -Dm644 resources/shoestring.portal \
        /usr/share/xdg-desktop-portal/portals/shoestring.portal
    sudo install -Dm644 \
        resources/org.freedesktop.impl.portal.desktop.shoestring.service \
        /usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.shoestring.service

.. warning::

   The ``*.portal`` descriptor **must** live in a *system* data directory
   (one of ``$XDG_DATA_DIRS``, e.g. ``/usr/share``). xdg-desktop-portal
   1.18 does **not** scan ``$XDG_DATA_HOME`` (``~/.local/share``) for
   ``*.portal`` files — a per-user copy there is never discovered, the
   frontend can't resolve ``ScreenCast=shoestring``, and it exposes *no*
   ScreenCast interface at all (apps see "no such interface" and screen
   sharing silently does nothing). The routing ``*-portals.conf`` *is* read
   from ``~/.config``; only the descriptor is restricted to system dirs.

The backend is started by **D-Bus activation** (the ``.service`` above)
when the frontend first needs ScreenCast, so it inherits the session's
``WAYLAND_DISPLAY`` from the D-Bus activation environment (which
``shoestring-wm-session`` + the compositor populate with both ``systemctl
--user import-environment`` and ``dbus-update-activation-environment`` -
the systemd import alone does not reach dbus-daemon's activation env).
Alternatively, add ``/usr/libexec/xdg-desktop-portal-shoestring`` to
``general.autostart`` to launch it with the session - it inherits the live
environment directly and the frontend finds it already owning the name. Use
the **full path**: ``/usr/libexec`` is not on ``$PATH``, so a bare
``xdg-desktop-portal-shoestring`` entry fails to spawn.

The systemd user manager and session bus outlive the compositor, so after
the WM restarts inside one login (an upgrade, a crash, logging out and in
again) the frontend and the GTK backend would still point at the old,
dead display. On a real (TTY) session the compositor handles this at
startup. Once it has pushed ``WAYLAND_DISPLAY``, it runs ``systemctl
--user try-restart --no-block`` on ``xdg-desktop-portal``,
``xdg-desktop-portal-gtk`` and ``xdg-desktop-portal-gnome``. That
restarts only the units already running, so a fresh login is untouched.
Nested and headless instances skip it. Without systemd it does nothing,
and you run the recovery below yourself.

If a share does nothing and the backend logs ``connect to wayland (is
WAYLAND_DISPLAY set?)``, it was activated with a stale environment (e.g.
before the compositor started). Recover with::

    dbus-update-activation-environment WAYLAND_DISPLAY DISPLAY
    pkill -f /usr/libexec/xdg-desktop-portal-shoestring
    systemctl --user restart xdg-desktop-portal

Confirm the frontend resolved the backend (look for
``Using shoestring.portal for … ScreenCast`` and ``… Screenshot``)::

    systemctl --user restart xdg-desktop-portal
    /usr/libexec/xdg-desktop-portal -vr   # foreground, prints its choices

Prerequisites
-------------

- ``xdg-desktop-portal`` (the frontend) and a GTK backend
  (``xdg-desktop-portal-gtk``) - almost always already installed.
- ``pipewire`` running in the session — screencast streams are delivered
  over PipeWire, and the backend links ``libpipewire``.
- For interactive (region) screenshots, ``shoestring-screenshot`` and
  ``shoestring-region`` on ``$PATH`` - both ship in this package.
  ``xdg-desktop-portal-wlr`` is **no longer required**; the Screenshot
  interface is served by ``xdg-desktop-portal-shoestring``.

.. note::

   **Screen sharing status.** Routing + the native ScreenCast and
   Screenshot backends are complete: with the screen-capture gate on,
   browsers and Zoom both share the whole screen, and the Screenshot portal
   captures via the same backend — so the session no longer depends on
   xdg-desktop-portal-wlr. ScreenCast streams shm by default, which works
   with every consumer; ``[portal] screencast_dmabuf`` adds a zero-copy dmabuf
   offer for browsers and OBS (off by default, since Zoom renders it black).
   Multi-monitor
   sessions pick the shared output by config pin or the ``shoestring-region``
   chooser; the Screenshot ``PickColor`` eyedropper is served too. The only
   ScreenCast feature not yet implemented is the METADATA cursor mode.
