//! Small, single-color line icons, rasterized by GPUI at the display scale.
macro_rules! icons {
    ($($name:ident: $body:literal),+ $(,)? ; $($brand:ident: $asset:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon { $($name,)+ $($brand),+ }
        impl Icon {
            pub fn svg(self) -> (&'static str, &'static str) {
                match self { $(Self::$name => (stringify!($name), concat!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
                    $body, "</svg>"))),+,
                    $(Self::$brand => (stringify!($brand), include_str!(concat!("../assets/agents/", $asset, ".svg")))),+
                }
            }
        }
    }
}

icons! {
    Close: r#"<path d="m5 5 10 10M15 5 5 15"/>"#,
    Left: r#"<path d="m12.5 4.5-5.5 5.5 5.5 5.5"/>"#,
    Right: r#"<path d="m7.5 4.5 5.5 5.5-5.5 5.5"/>"#,
    Agents: r#"<path d="M4 2.5v11.8a1.2 1.2 0 0 0 1.2 1.2H10M4 6.5h6"/><rect x="10.5" y="4" width="7" height="5" rx="1"/><rect x="10.5" y="13" width="7" height="5" rx="1"/>"#,
    Inbox: r#"<path d="m2 11 3-7h10l3 7v5H2zm0 0h5l1.5 2h3l1.5-2h5"/>"#,
    Book: r#"<path d="M10 5C7 3 4.5 3.5 2 4v12c3-.8 5-1 8 1 3-2 5-1.8 8-1V4c-2.5-.5-5-1-8 1v12"/>"#,
    Terminal: r#"<rect x="2" y="3.5" width="16" height="13" rx="2.5"/><path d="m5.5 7.5 2.7 2.6-2.7 2.5M10.5 12.6h3.8"/>"#,
    Computer: r#"<rect x="2" y="3" width="16" height="11" rx="2"/><path d="M10 14v3m-4 0h8"/>"#,
    Acid: r#"<path stroke="none" fill="black" fill-rule="evenodd" transform="scale(.3125)" d="M7 51 26 13h12l14 29h-9l-2.5-5h-15l-7 14H7Zm21-20h10l-5-11-5 11Zm-4 8h7l6 6-6 6h-7l6-6-6-6Zm15 7h15v5H39Z"/>"#,
    Droid: r#"<path fill="black" stroke="none" d="M1 4h4v4H1zm6 0h12v4H7zM1 10h4v7H1zm6 0h9v4H7z"/>"#,
    Plug: r#"<path d="M7 2v5m6-5v5M4 7h12M5 7v3a5 5 0 0 0 10 0V7m-5 8v3"/>"#,
    Stats: r#"<path d="M3 17.5h14"/><path d="M5 14v-3.5M10 14V3.5M15 14V7.5" stroke-width="2.4"/>"#,
    Panel: r#"<rect x="2" y="3" width="16" height="14" rx="1"/><path d="M12.5 3v14"/>"#,
    Sessions: r#"<path d="M2.5 12.5v-9h11"/><rect x="5.5" y="6.5" width="12" height="10.5" rx="1"/>"#,
    Layout: r#"<rect x="2" y="3" width="16" height="14" rx="1"/><path d="M9 3v14M9 10h9"/>"#,
    Save: r#"<path d="M3 3h11l3 3v11H3zM6 3v5h7V3M6 17v-5h8v5"/>"#,
    Keyboard: r#"<rect x="1.5" y="4" width="17" height="12" rx="1"/><path d="M4.5 7.3h.1m3.5 0h.1m3.5 0h.1m3.5 0h.1M4.5 10.1h.1m3.5 0h.1m3.5 0h.1m3.5 0h.1M7 12.9h6"/>"#,
    Settings: r#"<path d="M2 5h3m4 0h9M2 15h9m4 0h3"/><circle cx="7" cy="5" r="2.2"/><circle cx="13" cy="15" r="2.2"/>"#,
    Sidebar: r#"<rect x="2" y="3" width="16" height="14" rx="1"/><path d="M7.5 3v14"/>"#,
    Grid: r#"<rect x="2.5" y="2.5" width="6" height="6" rx="1"/><rect x="11.5" y="2.5" width="6" height="6" rx="1"/><rect x="2.5" y="11.5" width="6" height="6" rx="1"/><rect x="11.5" y="11.5" width="6" height="6" rx="1"/>"#,
    Columns: r#"<rect x="2" y="3" width="16" height="14" rx="1"/><path d="M10 3v14"/>"#,
    Rows: r#"<rect x="2" y="3" width="16" height="14" rx="1"/><path d="M2 10h16"/>"#,
    Zoom: r#"<path d="M11.7 3h5.2v5.2m-.3-4.8-5 5M8.3 17H3.1v-5.2m.3 4.8 5-5"/>"#,
    Restore: r#"<path d="M16.9 8.4h-5.3V3m.4 5 5-5M3 11.6h5.4V17M8 12l-5 5"/>"#,
    Float: r#"<path d="M3.5 13H2.5V3h13v1.5"/><rect x="6" y="7" width="12" height="10" rx="1"/>"#,
    External: r#"<path d="M8.5 3.5h-6v14h14v-6M12 2.5h5.5V8M17.3 2.7 9 11"/>"#,
    Dock: r#"<path d="M8.5 3.5h-6v14h14v-6M14.5 11.5h-6v-6M8.7 11.3l8.6-8.6"/>"#,
    Plus: r#"<path d="M3 10h14M10 3v14"/>"#,
    Minus: r#"<path d="M3 10h14"/>"#,
    Search: r#"<circle cx="8.5" cy="8.5" r="5.7"/><path d="m12.8 12.8 4.7 4.7"/>"#,
    More: r#"<path d="M4 10h.1M10 10h.1M16 10h.1" stroke-width="2.6"/>"#,
    Down: r#"<path d="m5 7.5 5 5 5-5"/>"#,
    Up: r#"<path d="m5 12.5 5-5 5 5"/>"#,
    Back: r#"<path d="M17 10H3m6-6-6 6 6 6"/>"#,
    Return: r#"<path d="M16.5 4.5v7.8h-13m4-4-4 4 4 4"/>"#,
    Check: r#"<path d="m3.5 10.5 4 4 9-9" stroke-width="1.8"/>"#,
    Edit: r#"<path d="m3 13 10-10q1-1 2 0l2 2q1 1 0 2L7 17l-5 1zm9-9 4 4"/>"#,
    Power: r#"<path d="M10 1.8v8m4-5.6a7.2 7.2 0 1 1-8 0"/>"#,
    Motion: r#"<path d="M2 6h5M1 10h4m-3 4h5"/><circle cx="13.1" cy="10" r="5.3"/>"#,
    Copy: r#"<rect x="7" y="7" width="10.5" height="10.5" rx="1"/><path d="M4.5 13h-2V2.5H13v2"/>"#,
    Paste: r#"<path d="M6.5 3.5h-3v14h13v-14h-3"/><rect x="6.5" y="2" width="7" height="3.5" rx="1"/>"#,
    Pi: r#"<path d="M3.4 5.4h13.2M7.2 5.4v9.8M12.8 5.4v7.6c0 1.5.7 2.2 2.4 2.2"/>"#,
    Antigravity: r#"<path d="M2.3 16.9C6 15.4 6.7 3.1 10 3.1s4 12.3 7.7 13.8c-3.5.5-4.7-5.4-7.7-5.4s-4.2 5.9-7.7 5.4z" fill="black" stroke-width=".9"/>"#,
    Remove: r#"<path d="m5.5 5.5 9 9M14.5 5.5l-9 9"/>"#,
    Type: r#"<path d="M2 16 7 3h1l5 13M4 12h7m3-4h4m-2-2v4"/>"#,
    ;
    Claude: "claude",
    Copilot: "githubcopilot",
    Codex: "codex",
    OpenCode: "opencode",
    Grok: "grok",
}
