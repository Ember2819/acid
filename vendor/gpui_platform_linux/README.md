# GPUI Linux platform

This directory contains the source, manifests and Apache 2.0 license of
[gpui_platform_linux 0.3.0](https://crates.io/crates/gpui_platform_linux/0.3.0).
The upstream revision is recorded in `.cargo_vcs_info.json`.

Multi Term changes only `src/linux/wayland/client.rs`.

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

When updating GPUI, repeat the keyboard, pointer and IME tests on Wayland and remove the local package
once the published version covers them.
