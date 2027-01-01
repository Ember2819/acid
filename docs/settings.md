# Settings and shell integration

[Guide](guide.md) · [Teams](agents.md) · [CLI](cli.md) · [Servers](server.md) · [Settings](settings.md)

Set up the workspace, keyboard and shell for your daily workflow. You can change preferences while Acid is running.

## Appearance and input

**Ctrl+,** opens [Preferences](preferences.png). **Acid** is the default, with lime accents on graphite. Try **Tide** for cool blues, **Dusk** for warm dark tones or **Linen** for a light background. **System** follows the current Omarchy palette when available. Choose **Graphite** for the look in the demo. You can also edit `~/.config/multi-term/config.toml` while the app runs.

Hover over a long tab or session name to read the entire title as it scrolls back and forth. With **Motion → Off**, the full name appears in a tooltip. See the [design principles](design.md) for how the workspace uses focus, color and motion.

```toml
theme = "acid"
contrast = "auto"     # original, auto, high
motion = "full"       # full, quick, off
font_size = 15
line_height = 1.4
padding = 16
cursor = "block"      # block, beam, underline
vertical_tabs = false
scrollback = 10000
```

For custom colors, set `theme = "studio.toml"` and save the following next to the configuration file. Add `color0` through `color15` to override individual ANSI colors.

```toml
background = "#191a1c"
foreground = "#e0dfdb"
accent = "#d4c6ac"
selection_background = "#494740"
```

Shortcut overrides live in `~/.config/multi-term/keys.toml`. An omitted shortcut keeps its default action. See the [full list of actions](../src/bindings.rs).

```toml
ctrl-alt-t = "new-tab"
f1 = "passthrough"   # Let the running program handle F1
```

## Shell integration

For optional prompt navigation, source the matching file at the end of your shell startup file. Installation leaves your shell configuration alone. On macOS, replace `$HOME/.local/share/acid` in these examples with `/Applications/Acid.app/Contents/Resources`.

```sh
# Bash, in ~/.bashrc
source "$HOME/.local/share/acid/shell-integration/acid.bash"

# Zsh, in ~/.zshrc
source "$HOME/.local/share/acid/shell-integration/acid.zsh"
```

With prompt marks enabled, **Ctrl+Shift+Up/Down** walks between prompts and **Ctrl+Shift+X** selects command output.
