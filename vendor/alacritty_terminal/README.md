# Alacritty terminal library

This directory contains the source and Apache 2.0 license of `alacritty_terminal`
0.26.1-dev from [Alacritty](https://github.com/alacritty/alacritty) revision
`3eb15387addf2861e07fbc02c3aa628725199333`. The upstream reference tests (46 MB)
are left out. The manifest specifies workspace fields locally, uses the adjacent
VTE parser and enables the rustix process API.

Multi Term carries the following compatibility and grid fixes.

- Backport Christian Duerr's
  [Alacritty #9139](https://github.com/alacritty/alacritty/pull/9139), commit
  `32edde84f56b3706ae7f3734e4cc7b0824462b0b`. A view of the history stays valid
  when a program scrolls part of the screen.
- Copy a wide glyph that wrapped from the line below its placeholder, as
  proposed in [#9052](https://github.com/alacritty/alacritty/issues/9052).
- Clear the other half when deleting characters splits a wide glyph, and handle
  a spacer in the first column.
- Track the scroll origin independently of history length. Find can follow
  a result when the oldest lines are evicted, move it back with a taller
  window, and reject it on a different screen or after a terminal reset.
- Keep the vi cursor on-screen when changing screens, truncating history or
  navigating a one-row grid. Bound motion at a wrap marker on the last row.
- Repair partial wide characters on erase and insert. Clamp deletion to the
  number of remaining cells and retain valid line-wrap flags.
- Bound block selections after scrolling swaps their endpoints.
- Enforce the published minimum terminal dimensions. Keep enough space for a
  wide glyph when shrinking a raw grid to avoid endless reflow at width one.
- Allocate the PTY read buffer with a zeroed vector. Untouched pages can stay
  unallocated when a workspace contains many idle shells.
- Track private mode 2031, answer its status queries and forward requests for
  the current light or dark palette to the application.
- Keep the palette override at the instant of a color query. Carry an optional
  token with PTY replies until fully written, so the app can bound unread
  replies separately from keyboard input.
- Read what a program wrote before it closed its terminal, then wait for changes
  instead of polling the hangup. Keep output read just before one.
- Use a Linux pidfd to observe each child's exit independently. Fall back to a
  `SIGCHLD` pipe where necessary. Release it even after a failed start.
- Before EOF can race the hangup, give interactive shells a bounded opportunity
  to notify their jobs on the PTY reader. Hang up direct commands by closing
  the master. Release the PTY even for a stopped or unresponsive child and
  reap survivors without blocking the UI. Never signal a reaped PID.
- Keep a failed resize local to the affected terminal.
- Track [xterm's keyboard modifier levels](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html)
  for ordinary keys, answer queries and clear stranded input modes after an
  interrupted full-screen program. The app encodes the keys.
- Grow history storage gradually and report physical cell dimensions for
  terminal queries.

When updating, drop the first change from upstream `32edde84` on. Remove this
directory once upstream passes the regression tests at the end of
`src/term/mod.rs`.

## Prompt navigation

The grid also keeps OSC 133 marks on their original rows across reflow. The patched parser lives in the adjacent vte directory. See the semantic prompt tests for the expected behavior. The terminal also keeps the state that programs report with OSC 7501, revision 0.4 of the [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status). Its tests are in `tests/program_status.rs`.

`Term::command_status` numbers the commands between these marks and holds the exit code of the last one. It is state to read after a wakeup, so there is no event for it. See the command status tests.

## Recovery after a full-screen program exits

The PTY owner can provide `EventListener::shell_in_foreground` to identify
the original interactive shell. The default implementation returns no
information and disables automatic recovery. Multi Term checks the process
group and executable. A screen restore from the program takes precedence
over a prompt hint from the shell.

If a job leaves the alternate screen active, the terminal can recognize a
failure reported by the shell or the line editor enabling bracketed paste
with input reporting still on. It waits for both the PTY and synchronized
updates to drain before returning to the main screen. A pending return
must survive a busy renderer and must also finish if the read budget is
exhausted at the end of a prompt. The tests in
`src/event_loop/recovery_tests.rs` exercise these conditions with a local
socket and the normal polling loop.

`Term::reset_input` is the manual fallback. It keeps the primary grid,
history and bracketed paste setting. It changes the emulator's state only.
The shell or application is responsible for restoring its own termios
settings.

## Session mirrors

With the serde feature, `Term::snapshot` and `Term::restore` transfer both
grids, scrollback, cursor and parser-facing terminal state to a new viewer.
The event loop reports parsed bytes and synchronized flushes while holding
the terminal lock. A viewer begins at a sequence boundary and receives a
new snapshot after PTY-dependent recovery. See `tests/snapshot.rs`.
