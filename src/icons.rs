//! Small, single-color line icons, rasterized by GPUI at the display scale.
macro_rules! icons {
    ($($name:ident: $body:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon { $($name),+ }
        impl Icon {
            pub fn svg(self) -> (&'static str, &'static str) {
                match self { $(Self::$name => (stringify!($name), concat!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20" fill="none" stroke="black" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round">"#,
                    $body, "</svg>"))),+ }
            }
        }
    }
}

icons! {
    Close: r#"<path d="m5 5 10 10M15 5 5 15" stroke-width="1.8"/>"#,
    Left: r#"<path d="m12.5 4.5-5.5 5.5 5.5 5.5"/>"#,
    Right: r#"<path d="m7.5 4.5 5.5 5.5-5.5 5.5"/>"#,
    Agents: r#"<circle cx="4" cy="10" r="2.15"/><circle cx="15.8" cy="4.5" r="2.15"/><circle cx="15.8" cy="15.5" r="2.15"/><path d="M6.2 10c4.6 0 2.6-5.5 7.45-5.5M6.2 10c4.6 0 2.6 5.5 7.45 5.5"/>"#,
    Send: r#"<path d="M10 16.7V3.5M4 9.5l6-6 6 6" stroke-width="1.9"/>"#,
    Sessions: r#"<path d="M2 12V5a2 2 0 0 1 2-2h9"/><rect x="5.5" y="6.6" width="12.5" height="10.4" rx="2.6"/>"#,
    Layout: r#"<rect x="1.8" y="2.8" width="16.4" height="14.4" rx="2.8"/><path d="M9 3v14m.5-7h8"/>"#,
    Save: r#"<path d="M3 3h11l3 3v11H3zM6 3v5h7V3M6 17v-5h8v5"/>"#,
    Keyboard: r#"<rect x="1.3" y="4" width="17.4" height="12" rx="2.4"/><path d="M4.5 7.3h.1m3.5 0h.1m3.5 0h.1m3.5 0h.1M4.5 10.1h.1m3.5 0h.1m3.5 0h.1m3.5 0h.1M7 12.9h6"/>"#,
    Settings: r#"<path d="M2 5h3m4 0h9M2 15h9m4 0h3"/><circle cx="7" cy="5" r="2.2"/><circle cx="13" cy="15" r="2.2"/>"#,
    Sidebar: r#"<rect x="1.6" y="3.1" width="16.8" height="13.8" rx="3"/><path d="M7.1 3.7v12.5M4.3 6.2h.25m-.25 2.6h.25m-.25 2.6h.25"/>"#,
    Grid: r#"<rect x="2.1" y="2.1" width="6.1" height="6.1" rx="1.95"/><rect x="11.8" y="2.1" width="6.1" height="6.1" rx="1.95"/><rect x="2.1" y="11.8" width="6.1" height="6.1" rx="1.95"/><rect x="11.8" y="11.8" width="6.1" height="6.1" rx="1.95"/>"#,
    Columns: r#"<rect x="1.6" y="3.1" width="16.8" height="13.8" rx="3"/><path d="M10 3.6v12.8"/>"#,
    Rows: r#"<rect x="1.6" y="3.1" width="16.8" height="13.8" rx="3"/><path d="M2 10h16"/>"#,
    Zoom: r#"<path d="M11.7 3h5.2v5.2m-.3-4.8-5 5M8.3 17H3.1v-5.2m.3 4.8 5-5"/>"#,
    Restore: r#"<path d="M16.9 8.4h-5.3V3m.4 5 5-5M3 11.6h5.4V17M8 12l-5 5"/>"#,
    Float: r#"<path d="M4 13.5h-.4c-1.1 0-1.9-.8-1.9-2v-7c0-1.1.8-2 1.9-2h8.8c1 0 1.9.9 1.9 2v.2"/><rect x="5.9" y="6.8" width="12.4" height="10.8" rx="2.7"/>"#,
    External: r#"<path d="M8 3H4.7C3 3 2.4 4 2.4 5.4v9.9c0 1.5.8 2.4 2.4 2.4h9.9c1.6 0 2.4-1 2.4-2.4V12M11.7 2.6h5.7v5.7M17 3 8.5 11.5"/>"#,
    Dock: r#"<path d="M8 3H4.7C3 3 2.4 4 2.4 5.4v9.9c0 1.5.8 2.4 2.4 2.4h9.9c1.6 0 2.4-1 2.4-2.4V12M14.4 11.4H8.6v-6M17.1 2.9l-8 8"/>"#,
    Plus: r#"<path d="M3 10h14M10 3v14" stroke-width="1.8"/>"#,
    Search: r#"<circle cx="8.5" cy="8.5" r="5.9"/><path d="m13 13 4.6 4.7" stroke-width="2"/>"#,
    More: r#"<path d="M4 10h.1M10 10h.1M16 10h.1" stroke-width="3.1"/>"#,
    Down: r#"<path d="m5 8 5 5 5-5" stroke-width="1.9"/>"#,
    Up: r#"<path d="m5 12 5-5 5 5" stroke-width="1.9"/>"#,
    Back: r#"<path d="M17 10H3m6-6-6 6 6 6"/>"#,
    Return: r#"<path d="M17 4v6c0 1.5-1 2.3-2.4 2.3H3.5m4-4-4 4 4 4"/>"#,
    Check: r#"<path d="m3.5 10 4.2 4.2L16.5 5.5" stroke-width="2"/>"#,
    Edit: r#"<path d="m3 13 10-10q1-1 2 0l2 2q1 1 0 2L7 17l-5 1zm9-9 4 4"/>"#,
    Power: r#"<path d="M10 1.8v8m4-5.6a7.2 7.2 0 1 1-8 0"/>"#,
    Motion: r#"<path d="M2 6h5M1 10h4m-3 4h5"/><circle cx="13.1" cy="10" r="5.3"/>"#,
    Copy: r#"<rect x="7" y="6.5" width="10" height="11.3" rx="2"/><path d="M4.2 13.5h-.1A1.7 1.7 0 0 1 2.5 12V4a1.8 1.8 0 0 1 1.8-1.8h6.3A1.7 1.7 0 0 1 12.3 4"/>"#,
    Paste: r#"<rect x="6.6" y="1.6" width="6.8" height="4" rx="1.3"/><path d="M6.2 3.4H5a1.7 1.7 0 0 0-1.7 1.7v11.3A1.7 1.7 0 0 0 5 18.1h10a1.7 1.7 0 0 0 1.7-1.7V5.1A1.7 1.7 0 0 0 15 3.4h-1.2"/>"#,
    Type: r#"<path d="M2 16 7 3h1l5 13M4 12h7m3-4h4m-2-2v4"/>"#,
}
