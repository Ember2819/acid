# Acid for macOS

Acid requires an Apple silicon Mac running macOS 14 or later.

## Install

[Download the latest Mac ZIP](https://github.com/Ember2819/acid/releases/latest/download/Acid-macOS-arm64.zip). Unzip it, drag **Acid.app** to **Applications** and open it.

The Mac build is ad hoc signed. It has no Developer ID signature or Apple notarization, so macOS may block it. See [Apple’s guidance on opening downloaded apps](https://support.apple.com/en-us/102445).

The app includes the CLI and session server. To use them in Terminal, add this line to `~/.zshrc` and start a new shell.

```sh
export PATH="/Applications/Acid.app/Contents/MacOS:$PATH"
```

Run `acid doctor` to see which agents Acid finds. Finder launches include Homebrew and common user install directories. For a custom agent path, launch `acid` from a shell with that path set.

## Shortcuts

| Action | Keys |
| --- | --- |
| Commands | ⌘⇧P |
| New terminal | ⌘T |
| Split right or down | ⌘D or ⌘⇧D |
| Copy, paste, select all | ⌘C, ⌘V, ⌘A |
| Find | ⌘F |
| Settings | ⌘, |
| End terminal or session | ⌘W or ⌘Q |

Closing the main window detaches the session. Click Acid in the Dock to reopen it. Existing Control shortcuts still work.

For a Linux remote, install the matching Linux server on that machine before connecting over SSH. Automatic tailnet service startup uses systemd and is Linux-only.

## Build locally

With Xcode Command Line Tools, Python 3 and Rust 1.100 installed, run these commands from the repository root.

```sh
bin/package-macos
tests/macos.sh target/dist/Acid-macOS-arm64.zip
```

The packaging script signs the app locally and verifies its signature. The test extracts the ZIP, starts a private session and runs a command in a real terminal. On a Mac with Metal it also opens a temporary window.
