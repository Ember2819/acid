//! Local file drops from both display protocols use text/uri-list.
pub(super) const FILE_LIST_LIMIT: usize = 4 << 20;

/// Do not silently drop part of an argument list or accept a non-local URL.
pub(super) fn file_paths(list: &[u8]) -> Option<gpui::ExternalPaths> {
    let mut paths = gpui::ExternalPaths::default();
    for uri in std::str::from_utf8(list).ok()?.lines() {
        if uri.is_empty() || uri.starts_with('#') {
            continue;
        }
        // URL parsing can trim a name or normalize a relative file URI
        // into a different absolute path. Reject those inputs first.
        if !uri.get(..6)?.eq_ignore_ascii_case("file:/")
            || uri.ends_with(' ')
            || uri.contains('\\')
            || uri.chars().any(char::is_control)
        {
            return None;
        }
        let url = http_client::Url::parse(uri).ok()?;
        if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        let path = url.to_file_path().ok()?;
        if path.to_str()?.chars().any(char::is_control) {
            return None;
        }
        paths.0.push(path);
    }
    (!paths.paths().is_empty()).then_some(paths)
}

#[cfg(test)]
mod tests {
    use super::file_paths;

    #[test]
    fn only_complete_local_file_lists_are_accepted() {
        use std::path::Path;

        let list = b"# local files\r\nfile:///tmp/a%20b\r\nfile://localhost/tmp/c%23d\n";
        let files = file_paths(list).unwrap();
        assert_eq!(
            files.paths(),
            &[Path::new("/tmp/a b"), Path::new("/tmp/c#d")]
        );
        for invalid in [
            "# hi",
            "",
            "file:///tmp/a\nhttps://example.com/b",
            "file://remote/path",
            "file:///tmp/%00",
            "file:///tmp/a%0Db",
            "file:///tmp/a?b",
            "file:relative",
            "file:///tmp/bad\tname",
            "file:///tmp/a ",
            "file:///tmp/a\\b",
        ] {
            assert!(file_paths(invalid.as_bytes()).is_none(), "{invalid}");
        }
    }
}
