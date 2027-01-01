# Third-party components

The [MIT license](LICENSE) covers Acid’s original code. Included dependencies and assets retain their own terms.

| Component | Source and local changes | License |
| --- | --- | --- |
| Alacritty terminal engine | [Vendored notes](vendor/alacritty_terminal/README.md) | [Apache-2.0](vendor/alacritty_terminal/LICENSE-APACHE) |
| VTE parser | [Vendored notes](vendor/vte/README.md) | [Apache-2.0](vendor/vte/LICENSE-APACHE) or [MIT](vendor/vte/LICENSE-MIT) |
| GPUI Linux platform | [Vendored notes](vendor/gpui_platform_linux/README.md) | [Apache-2.0](vendor/gpui_platform_linux/LICENSE-APACHE) |
| Claude, GitHub Copilot, Codex, Grok and OpenCode marks | [Lobe Icons](https://github.com/lobehub/lobe-icons/tree/master/packages/static-svg/icons), single-color SVGs sized for GPUI | [MIT](assets/agents/LICENSE) |
| Inter font | [The Inter Project](https://github.com/rsms/inter) | [SIL Open Font License 1.1](assets/fonts/LICENSE.txt) |
| Website monospace font | [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono), subset of the Nerd Fonts 3.5.1 build | [SIL Open Font License 1.1](website/assets/fonts/JetBrainsMono-LICENSE.txt) |

The Wayland test protocol definitions retain the notices in [input-method](tests/wayland/input-method-unstable-v2.xml) and [virtual-pointer](tests/wayland/wlr-virtual-pointer-unstable-v1.xml).

[Cargo.lock](Cargo.lock) records the dependency versions. Each Linux archive and the Mac app’s Resources folder include licenses from the corresponding dependency tree in `THIRD_PARTY_LICENSES.txt` and Rust runtime notices in `RUST-LICENSES.html`. The [packager](bin/package_notices.py) collects them for each target, including [supplemental notices](assets/licenses) for desktop crates without a packaged license file.
