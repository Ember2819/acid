# Designing Acid

A terminal should make three things easy to tell at a glance. Where am I? Where will typing go? Does anything need my attention?

[Rex](https://www.superlogical.com/rex) is the main visual reference. Its [workspace](https://www.superlogical.com/rex/docs/what-is-rex) keeps the session switcher, tab selection and split headers close to the work. Acid uses the same hierarchy for both top and left tabs. [T3 Code](https://t3.codes/) and [Herdr](https://herdr.dev/) are secondary references for scanning lists of agent work. The [GNOME design principles](https://developer.gnome.org/hig/principles.html) inform how we prioritize frequent actions, disclose details and respect existing settings.

![Acid with an example project open in three panes](workspace.png)

## Keep the terminal in charge

- **Group by proximity.** Put the session at the start of the tab bar, creation actions just after the tabs and workspace tools at the end. Keep the same order when space gets tight. A single terminal needs no duplicate title bar.
- **Make focus obvious.** Give the selected tab a raised neutral surface and a stronger label. In a split, reinforce focus with the pane edge and header. Preserve the terminal grid, selection geometry and divider targets as the decoration changes.
- **Reveal secondary actions in place.** On hover the close control takes over the end of the tab. Split and dock actions sit with the pane they affect. Search leaves its source legible. A focused dialog dims competing output.
- **Keep identifiers readable.** Clip long session and tab titles inside their own text slot. On hover move the shaped line at 36 logical pixels per second with a pause at each end. Leave the icon, chevron and hit targets fixed. With motion off, show the full title in a tooltip.

## Use consistent measurements

All measurements are logical pixels. Snap icon bounds to the display scale after layout. A new icon needs to sit optically level with the letters at 100% and fractional scale.

| Element | Treatment |
| --- | --- |
| Labels and supporting text | Inter 13, with 12 for paths, ages and shortcuts. Use medium weight for selection and headings. |
| Icon and label | A 16 square on the text line’s center, then 8 of space. Measure the session text before placing its chevron. |
| Lists | A 4 gutter and 14 text inset. Keep scrollbars off popup lists. Use 28 for commands, 36 for agent choices and 52 for two-line inbox entries. |
| Surfaces | A single edge around the panel, flat selection inside it. Round controls by 6, panels by 10. |
| Primary action | One filled button for the default action. Keep cancel and back quiet. Name destructive actions explicitly. |

## Give color a job

Use the [Melt icon](../assets/icon.svg) for the desktop launcher and favicon. Inside Acid, use the [standalone mark](../assets/mark.svg) in the theme accent for onboarding and the label color for menu rows. Keep the square view box so the drip has room below the letter.

The default **Acid** palette uses graphite `#141615` behind soft white `#dfe3de`. Lime `#b9ed72` marks focus, selected controls and the primary action. Terminal green has its own value so success output stays distinct. Pair amber, red and blue status marks with words. Preserve the user’s terminal colors when adjusting interface contrast.

**Tide** is a cool dark palette, **Dusk** a warmer dark palette and **Linen** a light one. Show each accent against its actual background. Keep System and custom themes available in [Preferences](preferences.png).

## Ask for decisions at the right time

[Welcome](welcome.png) previews appearance first. The second screen identifies local agents and offers one optional installation of the bundled skill. Show the shortcuts people can use next. A preview must leave preferences and skill files intact. Keep Skip available and allow replay from the command palette.

The [activity inbox](activity-inbox.png) prioritizes questions, failures and worker reports. Lead with the task and keep the status in a fixed column. Reserve the footer for the selected terminal’s location and action. Hide idle shells until requested, search across them, and keep recovery available. After keyboard navigation, preserve the selected machine, session and pane across refreshes.

## Check a change in context

1. Try a single shell, a three-way split, a crowded tab bar and left tabs. Verify the active pane by typing into it.
2. Try a long hostname and a short one. Check both ends, motion off, the close button and the session chevron.
3. Compare dark and light themes with dense output behind the launcher, inbox and preferences. Check a narrow window and a fractional scale.
4. Exercise first run with and without installed CLIs, a pre-existing skill and a running session. Check mouse, keyboard, Escape and replay.
5. Fill the inbox with idle shells and one blocked worker. Search for a hidden shell, switch to it and verify the destination after a refresh.

See the [test commands](guide.md#build-and-install) and the [private Wayland harness](../tests/wayland/harness.py). The screenshots use sample terminal output and offline agent fixtures.
