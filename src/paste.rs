//! Reads the clipboard for a paste. The terminal that waits for it holds back what is typed
//! after it, see [`backend::paste`].
use std::{path::PathBuf, time::Duration};

use gpui::{ClipboardItem, ClipboardReadError, Context, Task};
use smol::future;

pub use backend::paste::{MAX_PENDING, Selection, Ticket};

use crate::{input::clean_paste, layout::Id, workspace::Workspace};

/// After this long, say what the pane is waiting for and offer to cancel it.
const NOTICE: Duration = Duration::from_millis(500);

pub type Read = Task<Result<Option<ClipboardItem>, ClipboardReadError>>;

/// The platform normally hands us one owned UTF-8 string. Take that
/// allocation with us, including when the clipboard is many megabytes.
fn text_from(mut item: ClipboardItem) -> Option<String> {
    match item.entries.as_mut_slice() {
        [gpui::ClipboardEntry::String(text)] => {
            (!text.text.is_empty()).then(|| std::mem::take(&mut text.text))
        }
        [gpui::ClipboardEntry::ExternalPaths(files)] => shell_words(files.paths()),
        _ => item.text(),
    }
}

/// A path becomes a single shell word. Backslash quoting outside strings
/// works for Bash, Zsh and Fish, including quotes and literal backslashes.
/// Never turn a newline or other control character in a filename into a key.
fn shell_words(paths: &[PathBuf]) -> Option<String> {
    let mut words = String::new();
    for path in paths {
        let name = path.to_str()?;
        if !path.is_absolute() || name.chars().any(char::is_control) {
            return None;
        }
        for c in name.chars() {
            if c.is_whitespace()
                || (c.is_ascii() && !c.is_alphanumeric() && !"/._-+,:@%".contains(c))
            {
                words.push('\\');
            }
            words.push(c);
        }
        words.push(' ');
    }
    (!words.is_empty()).then_some(words)
}

/// Receive and clean off-thread. A stalled transfer should announce itself
/// once without the need to poll the clipboard or keep animating the window.
pub async fn receive(
    read: Read,
    clean: fn(String) -> String,
    cx: &mut gpui::AsyncApp,
    slow: impl FnOnce(&mut gpui::AsyncApp),
) -> Result<String, ClipboardReadError> {
    let mut text = cx.background_executor().spawn(async move {
        let text = read
            .await?
            .and_then(text_from)
            .ok_or(ClipboardReadError::UnsupportedContent)?;
        Ok(clean(text))
    });
    let timer = cx.background_executor().timer(NOTICE);
    let quick = future::or(async { Some((&mut text).await) }, async {
        timer.await;
        None
    })
    .await;
    if let Some(result) = quick {
        result
    } else {
        slow(cx);
        text.await
    }
}

impl Workspace {
    /// Pin a paste to the terminal that requested it, even if focus moves.
    /// An unassigned primary selection lets Shift+Insert behave as a key.
    pub fn paste(&mut self, id: Id, selection: Selection, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.backend.terms.get_mut(&id) else {
            return true;
        };
        if !t.accepts_paste() {
            return true;
        }
        if t.paste_queue_full() {
            t.paste_error = Some("Too many pending pastes");
            cx.notify();
            return true;
        }
        let read = match selection {
            #[cfg(target_os = "macos")]
            Selection::Primary => return false,
            #[cfg(target_os = "linux")]
            Selection::Primary => {
                let read = cx.global::<gpui_platform_linux::Desktop>().primary();
                if read.is_ready() {
                    match smol::block_on(read) {
                        Ok(None) => return false,
                        result => Task::ready(result),
                    }
                } else {
                    read
                }
            }
            Selection::Clipboard => cx.read_from_clipboard_async(),
            // Reserve the position in the input queue at release time.
            Selection::Files => match self.remote.files.take() {
                Some(files) => Task::ready(Ok(Some(ClipboardItem {
                    entries: vec![gpui::ClipboardEntry::ExternalPaths(files)],
                }))),
                #[cfg(target_os = "macos")]
                None => return false,
                #[cfg(target_os = "linux")]
                None => cx.global::<gpui_platform_linux::Desktop>().dropped_files(),
            },
        };
        t.wait_for_paste(selection, |ticket| {
            let read: Task<()> = cx.spawn(async move |desk, cx| {
                let result = receive(read, clean_paste, cx, |cx| {
                    let _ = desk.update(cx, |desk, cx| {
                        if let Some(t) = desk.terms.get_mut(&id) {
                            t.set_paste_slow(ticket);
                            cx.notify();
                        }
                    });
                })
                .await;
                let _ = desk.update(cx, |desk, cx| {
                    let Some(t) = desk.terms.get_mut(&id) else {
                        return;
                    };
                    match result {
                        Ok(text) => t.finish_paste(ticket, text),
                        Err(error) => {
                            let lost = t.fail_paste(ticket);
                            t.paste_error = Some(failure(selection, error, lost));
                        }
                    }
                    cx.notify();
                });
            });
            Box::new(read)
        });
        cx.notify();
        true
    }
}

fn failure(selection: Selection, error: ClipboardReadError, discarded: bool) -> &'static str {
    if discarded {
        return "Paste failed. Later keys discarded";
    }
    if selection == Selection::Files {
        return match error {
            ClipboardReadError::UnsupportedContent => "Drop needs local file paths",
            _ => "File paths unavailable",
        };
    }
    match error {
        ClipboardReadError::UnsupportedContent => "Cannot paste this content",
        _ => "Clipboard unavailable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_each_word_without_appending_an_enter() {
        let paths = [
            "/home/dev/lib.rs",
            "/tmp/two words",
            "/tmp/x & y; $(example) 'a'*.txt",
            "/tmp/昼の 🌙.png",
            r#"/tmp/\"backslash\""#,
        ]
        .map(PathBuf::from);
        let words = shell_words(&paths).unwrap();
        assert_eq!(
            words,
            r#"/home/dev/lib.rs /tmp/two\ words /tmp/x\ \&\ y\;\ \$\(example\)\ \'a\'\*.txt /tmp/昼の\ 🌙.png /tmp/\\\"backslash\\\" "#
        );
        assert!(!words.contains(['\n', '\r']));
    }

    #[test]
    fn rejecting_a_file_never_pastes_a_partial_argument_list() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        for invalid in [
            "relative".into(),
            "/tmp/a\nb".into(),
            "/tmp/\t".into(),
            PathBuf::from(OsStr::from_bytes(b"/tmp/\xff")),
        ] {
            assert_eq!(shell_words(&["/tmp/first".into(), invalid]), None);
        }
        assert_eq!(shell_words(&[]), None);
    }
}
