# GPUI Linux platform

This directory contains the source, manifests and Apache 2.0 license of
[gpui_platform_linux 0.3.0](https://crates.io/crates/gpui_platform_linux/0.3.0).
The upstream revision is recorded in `.cargo_vcs_info.json`.

## Display lifetime

When the compositor or X server goes away and headless mode is allowed,
remove that connection's event sources and close its windows. Release the
connection after graphics resources are gone. This lets the app keep PTYs
alive and attach to a replacement server at the same address.

A GPU window can fail during creation. Only treat an unwind as a connection
error if that display connection failed. Other panics propagate. A stopped
X11 clipboard cannot be reused on the next server.

## Physical key events

GPUI maps several different physical keys to the same shortcut name and
removes Shift from punctuation. During keyboard dispatch, `current_key`
exposes the XKB code, keypad origin, Shift state and unshifted symbol.
Release events can then use the same identity even after a modifier or
layout change. This also preserves the distinction between Return and
keypad Enter for clients using the
[Kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/).
Modifier presses and releases are delivered individually with the current
mask. Aggregate updates from the compositor have no physical key, so two
Shift keys held together remain distinct. Text entered via an input method
can arrive without a physical key.

## Keyboard focus between windows

During an activation callback, `keyboard_focus_from` reports a likely direct
transfer from another window of this client. This lets a transient window
distinguish a trip from its parent from a return through a different app,
even when the event queue has backed up. It does not predict compositor
focus policy. The hint expires before the next dispatch.

Wayland requires the same keyboard, a short serial gap as observed on
Hyprland and Sway, and no intervening toplevel configuration. X11 requires
consecutive normal focus events with matching request sequence numbers.
Unknown transitions leave the hint empty.

## Wayland

- `Desktop::activation_token` requests a single-use
  [activation token](https://wayland.app/protocols/xdg-activation-v1)
  from the latest key or pointer press. A launcher can pass it to another
  client, which uses `Desktop::activate` on its own surface. A missing
  token never blocks opening a window. Focus policy belongs to the compositor.
- The Wayland keymap state backports Benjamin Houx’s
  [GPUI #494](https://github.com/zed-industries/gpui/pull/494) to the published
  0.3.0 API. Sway may deliver keyboard modifiers before a keymap. Preserve
  those modifiers and wait for a valid keymap before handling key presses.
- When keyboard focus disappears while opening a floating window, use the
  pointer-focused toplevel or the earliest remaining toplevel as its parent.
  This keeps transient terminals floating on tiling compositors.
- Only enable text input after an enter event and clear preedit on leave.
  Preserve the input object across device changes so input methods survive
  keyboard and mouse hotplug.
- Treat one ASCII character that ends a composition as committed text. This
  keeps a late commit from acting as a shortcut in a different pane.
- GPUI's `read_from_clipboard_async` and the local `Desktop::primary`
  handle receive in the background. Reject an external transfer after four
  seconds without progress or above 64 MiB. Synchronous reads have a
  one-second total limit.
- Each data source owns its copy of the selection. Readers share its
  immutable contents. Send in the background and stop after 30 seconds
  without progress, so a slow reader cannot stall the event loop.
- Keep each file offer separate from the clipboard. Acknowledge the
  compositor's drag serial for copy only. Report the position to GPUI
  on enter, then make the actual transfer available once through
  `Desktop::dropped_files` during Submit. Reject incomplete or non-local
  URI lists, and cap transfers at 4 MiB.

## X11

- Run asynchronous selection conversions on a blocking worker. Wait for
  incremental chunks as patiently as the first, with the same total size
  limit as Wayland. Keep the first chunk and check the owner before each
  conversion. Prefer text and serve both advertised UTF-8 aliases.
- Negotiate file drops with [XDND](https://wiki.freedesktop.org/Specifications/XDND/).
  Translate the source's coordinates and offer only copy. Use the drop's
  timestamp and an independent selection requestor, including for incremental
  transfers. Send `XdndFinished` when the request completes or is discarded.
  Both display protocols share the same file parser and limit.
- Request detectable key repeat from XKB and track held keys across focus
  changes. This protects one-shot shortcuts and reports repeats to terminal
  programs. Preserve consecutive key releases on older servers.
- Request a floating window type for pop-outs. Keep them non-modal so that the
  main workspace stays interactive on X11 and Xwayland.

Repeat the keyboard, pointer, file drop and input method tests when updating GPUI.
Remove the local package once the published version covers these cases.
