vte
===

[![Build Status](https://travis-ci.org/alacritty/vte.svg?branch=master)](https://travis-ci.org/alacritty/vte)
[![Crates.io Version](https://img.shields.io/crates/v/vte.svg)](https://crates.io/crates/vte/)

Parser for implementing virtual terminal emulators in Rust.

The parser is implemented according to [Paul Williams' ANSI parser state
machine]. The state machine doesn't assign meaning to the parsed data and is
thus not itself sufficient for writing a terminal emulator. Instead, it is
expected that an implementation of the `Perform` trait which does something
useful with the parsed data. The `Parser` handles the book keeping, and the
`Perform` gets to simply handle actions.

See the [docs] for more info.

[Paul Williams' ANSI parser state machine]: https://vt100.net/emu/dec_ansi_parser
[docs]: https://docs.rs/crate/vte/

# Multi Term

`Parser::settled` and `Processor::settled` let the session server take a
terminal snapshot between complete sequences, including UTF-8 characters
and synchronized updates.

The parser in this directory comes from [vte 0.15.0](https://crates.io/crates/vte/0.15.0). Multi Term adds a handler for OSC 133 to the ANSI parser. It reports command boundaries and exit codes, and discards the optional command text. Another handler passes on OSC 7501 program status reports. The CSI 16 t query also reports the current cell size in pixels. The parser recognizes the [color palette update protocol](https://contour-terminal.org/vt-extensions/color-palette-update-notifications/) (private mode 2031 and CSI ? 996 n). Only the library, tests and licenses are included.

The [xterm keyboard modifier controls](https://invisible-island.net/xterm/ctlseqs/ctlseqs.html) include an explicit disable sequence. CSI > 4 n resets modifyOtherKeys alongside CSI > 4 m.

The last OSC field keeps the remaining semicolons so long titles, full 256-color palettes and hyperlinks survive parsing. In the standard build, OSC payloads are limited to 8 MiB and large buffers are released after dispatch. Titles keep up to 4096 bytes on a UTF-8 boundary. Invalid or oversized OSC 8 destinations (over 16 KiB including parameters) leave a non-clickable label.
