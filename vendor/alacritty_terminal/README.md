# Alacritty terminal library

This directory contains the source and Apache 2.0 license of `alacritty_terminal`
0.26.1-dev from [Alacritty](https://github.com/alacritty/alacritty) revision
`3eb15387addf2861e07fbc02c3aa628725199333`. The upstream reference tests (46 MB)
are left out. `Cargo.toml` only has its workspace fields written out and its
`readme` field removed.

Multi Term carries the following compatibility and grid fixes.

- Backport Christian Duerr's
  [Alacritty #9139](https://github.com/alacritty/alacritty/pull/9139), commit
  `32edde84f56b3706ae7f3734e4cc7b0824462b0b`. A view of the history stays valid
  when a program scrolls part of the screen.
- Copy a wide glyph that wrapped from the line below its placeholder, as
  proposed in [#9052](https://github.com/alacritty/alacritty/issues/9052).
- Clear the other half when deleting characters splits a wide glyph, and handle
  a spacer in the first column.
- Keep the vi cursor on-screen when changing screens, truncating history or
  navigating a one-row grid. Bound motion at a wrap marker on the last row.
- Repair partial wide characters on erase and insert. Clamp deletion to the
  number of remaining cells and retain valid line-wrap flags.
- Bound block selections after scrolling swaps their endpoints.
- Enforce the published minimum terminal dimensions. Keep enough space for a
  wide glyph when shrinking a raw grid to avoid endless reflow at width one.
- Allocate the PTY read buffer with a zeroed vector. Untouched pages can stay
  unallocated when a workspace contains many idle shells.
- Keep the palette override at the instant of a color query. Carry an optional
  token with PTY replies until fully written, so the app can bound unread
  replies separately from keyboard input.

When updating, drop the first change from upstream `32edde84` on. Remove this
directory once upstream passes the regression tests at the end of
`src/term/mod.rs`.

## Prompt navigation

The grid also keeps OSC 133 marks on their original rows across reflow. The patched parser lives in the adjacent vte directory. See the semantic prompt tests for the expected behavior.

`Term::command_status` numbers the commands between these marks and holds the exit code of the last one. It is state to read after a wakeup, so there is no event for it. See the command status tests.
