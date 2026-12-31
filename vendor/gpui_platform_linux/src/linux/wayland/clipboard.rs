use std::{
    fs::File,
    future::Future,
    io::{self, ErrorKind, PipeReader, Write},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::Arc,
    time::Duration,
};

use smol::{Async, Timer, future, io::AsyncWriteExt};
use strum::IntoEnumIterator;
use wayland_client::{Connection, Proxy, protocol::wl_data_offer::WlDataOffer};
use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1;

use crate::linux::{
    SELECTION_LIMIT,
    files::{FILE_LIST_LIMIT, file_paths},
    platform::{PIPE_READ_TIMEOUT, read_fd_with_timeout},
};
use gpui::{ClipboardEntry, ClipboardItem, ClipboardReadError, Image, ImageFormat, hash};

/// How long a synchronous read may hold up the whole app, however steadily its data arrives.
const BLOCKING_READ_LIMIT: Duration = Duration::from_secs(1);

/// Text mime types that we'll offer to other programs.
pub(crate) const TEXT_MIME_TYPES: [&str; 3] =
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
pub(crate) const FILE_LIST_MIME_TYPE: &str = "text/uri-list";

/// Explicit UTF-8 is best. Some clients only advertise plain text and omit
/// a charset. Request the precise type they advertised and still validate UTF-8.
fn best_text_type(offers: &[String]) -> Option<&str> {
    let mut plain = None;
    for offer in offers {
        if offer == "UTF8_STRING" {
            return Some(offer);
        }
        let (media, param) = offer.split_once(';').unwrap_or((offer, ""));
        if media.trim().eq_ignore_ascii_case("text/plain") {
            if param.trim().eq_ignore_ascii_case("charset=utf-8") {
                return Some(offer);
            }
            if param.is_empty() {
                plain = Some(offer.as_str());
            }
        }
    }
    plain
}

pub(crate) struct Clipboard {
    connection: Connection,
    executor: gpui::BackgroundExecutor,
    self_mime: String,

    // Internal clipboard
    contents: Option<Arc<ClipboardItem>>,
    primary_contents: Option<Arc<ClipboardItem>>,

    // External clipboard
    cached_read: Option<ClipboardItem>,
    current_offer: Option<DataOffer<WlDataOffer>>,
    cached_primary_read: Option<ClipboardItem>,
    current_primary_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>,
}

pub(crate) trait ReceiveData {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>);
}

impl ReceiveData for WlDataOffer {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) {
        self.receive(mime_type, fd);
    }
}

impl ReceiveData for ZwpPrimarySelectionOfferV1 {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) {
        self.receive(mime_type, fd);
    }
}

#[derive(Clone, Debug)]
/// Wrapper for `WlDataOffer` and `ZwpPrimarySelectionOfferV1`, used to help track mime types.
pub(crate) struct DataOffer<T: ReceiveData> {
    pub inner: T,
    mime_types: Vec<String>,
}

impl<T: ReceiveData> DataOffer<T> {
    pub fn new(offer: T) -> Self {
        Self {
            inner: offer,
            mime_types: Vec::new(),
        }
    }

    pub fn add_mime_type(&mut self, mime_type: String) {
        self.mime_types.push(mime_type)
    }

    pub fn has_mime_type(&self, mime_type: &str) -> bool {
        self.mime_types.iter().any(|t| t == mime_type)
    }

    /// Asks the owner for the best type it offers. The result is `None` if there is none.
    fn request(&self, connection: &Connection) -> Result<Option<Transfer>, ClipboardReadError> {
        let (mime_type, image) = if let Some(text) = best_text_type(&self.mime_types) {
            (text, None)
        } else if let Some(format) =
            ImageFormat::iter().find(|format| self.has_mime_type(format.mime_type()))
        {
            (format.mime_type(), Some(format))
        } else {
            return Ok(None);
        };

        let (pipe, writer) = io::pipe().map_err(unavailable)?;
        self.inner
            .receive_data(mime_type.to_string(), writer.as_fd());
        drop(writer);
        connection.flush().map_err(unavailable)?;
        Ok(Some(Transfer { pipe, image }))
    }
}

fn unavailable(error: impl std::fmt::Display) -> ClipboardReadError {
    log::error!("error reading clipboard: {error}");
    ClipboardReadError::Unavailable
}

/// The contents of a selection, which its owner may take any time to send. Independent of the
/// offer and the connection, so that it can be received on any thread. Dropping it cancels.
pub(crate) struct Transfer {
    pipe: PipeReader,
    image: Option<ImageFormat>,
}

impl Transfer {
    pub(crate) async fn finish(self) -> ReadResult {
        self.receive(PIPE_READ_TIMEOUT).await.map(Some)
    }

    fn block(self) -> Option<ClipboardItem> {
        let receive = self.receive(BLOCKING_READ_LIMIT);
        smol::block_on(within(BLOCKING_READ_LIMIT, receive)).ok()
    }

    /// Receives everything, unless the owner sends nothing for `patience`.
    async fn receive(self, patience: Duration) -> Result<ClipboardItem, ClipboardReadError> {
        self.receive_up_to(patience, SELECTION_LIMIT).await
    }

    async fn receive_up_to(
        self,
        patience: Duration,
        limit: usize,
    ) -> Result<ClipboardItem, ClipboardReadError> {
        let bytes = read_fd_with_timeout(self.pipe, patience, limit)
            .await
            .map_err(|error| {
                if error.kind() == ErrorKind::InvalidData {
                    ClipboardReadError::UnsupportedContent
                } else {
                    unavailable(error)
                }
            })?;
        if let Some(format) = self.image {
            let id = hash(&bytes);
            return Ok(ClipboardItem {
                entries: vec![ClipboardEntry::Image(Image { format, bytes, id })],
            });
        }
        let text = String::from_utf8(bytes).map_err(|error| {
            log::error!("Failed to convert clipboard content to UTF-8: {error}");
            ClipboardReadError::UnsupportedContent
        })?;
        // Normalize the text to unix line endings, otherwise
        // copying from eg: firefox inserts a lot of blank
        // lines, and that is super annoying.
        let text = if text.contains('\r') {
            text.replace("\r\n", "\n")
        } else {
            text
        };
        Ok(ClipboardItem::new_string(text))
    }
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, ClipboardReadError>>,
) -> Result<T, ClipboardReadError> {
    future::or(work, async {
        Timer::after(limit).await;
        Err(unavailable(format_args!("no data after {limit:?}")))
    })
    .await
}

pub(crate) type ReadResult = Result<Option<ClipboardItem>, ClipboardReadError>;

/// A read which either needed nothing from another program, or has yet to hear from it.
pub(crate) enum Reading {
    Ready(ReadResult),
    Local(Arc<ClipboardItem>),
    Waiting(Transfer),
}

impl Reading {
    fn of<T: ReceiveData>(
        offer: Option<&DataOffer<T>>,
        cached: &Option<ClipboardItem>,
        own: (&str, &Option<Arc<ClipboardItem>>),
        connection: &Connection,
    ) -> Self {
        let Some(offer) = offer else {
            return Self::Ready(Ok(None));
        };
        if cached.is_some() {
            return Self::Ready(Ok(cached.clone()));
        }
        if offer.has_mime_type(own.0)
            && let Some(item) = own.1
        {
            return Self::Local(item.clone());
        }
        match offer.request(connection) {
            Ok(Some(transfer)) => Self::Waiting(transfer),
            Ok(None) => Self::Ready(Ok(None)),
            Err(error) => Self::Ready(Err(error)),
        }
    }
}

impl Clipboard {
    pub fn new(connection: Connection, executor: gpui::BackgroundExecutor) -> Self {
        Self {
            connection,
            executor,
            self_mime: format!("pid/{}", std::process::id()),

            contents: None,
            primary_contents: None,

            cached_read: None,
            current_offer: None,
            cached_primary_read: None,
            current_primary_offer: None,
        }
    }

    // Keep one snapshot per Wayland data source. A delayed request for
    // the previous copy must not send the text of a later one.
    pub fn set(&mut self, item: Arc<ClipboardItem>) {
        self.contents = Some(item);
    }

    pub fn set_primary(&mut self, item: Arc<ClipboardItem>) {
        self.primary_contents = Some(item);
    }

    pub fn set_offer(&mut self, data_offer: Option<DataOffer<WlDataOffer>>) {
        self.cached_read = None;
        if let Some(previous) = self.current_offer.take() {
            previous.inner.destroy();
        }
        self.current_offer = data_offer;
    }

    pub fn set_primary_offer(&mut self, data_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>) {
        self.cached_primary_read = None;
        self.current_primary_offer = data_offer;
    }

    pub fn self_mime(&self) -> String {
        self.self_mime.clone()
    }

    pub fn send(&self, fd: OwnedFd, item: Arc<ClipboardItem>) {
        self.executor
            .spawn(async move {
                // The common single-string path shares the same storage even
                // with several readers, including ones that are slow to read.
                match item.entries.as_slice() {
                    [ClipboardEntry::String(s)] => offer_bytes(fd, s.text.as_bytes()).await,
                    _ => {
                        if let Some(text) = item.text() {
                            offer_bytes(fd, text.as_bytes()).await;
                        }
                    }
                }
            })
            .detach();
    }

    /// Read only when the application accepts a drop. A slow or unresponsive
    /// file manager must not hold the event loop or any GPUI worker thread.
    pub fn read_files(&self, offer: WlDataOffer) -> gpui::Task<ReadResult> {
        let connection = self.connection.clone();
        let destroy = gpui_util::defer({
            let offer = offer.clone();
            move || {
                offer.destroy();
                let _ = connection.flush();
            }
        });
        let Ok((pipe, writer)) = io::pipe() else {
            return gpui::Task::ready(Err(ClipboardReadError::Unavailable));
        };
        offer.receive(FILE_LIST_MIME_TYPE.to_string(), writer.as_fd());
        drop(writer);
        if self.connection.flush().is_err() {
            return gpui::Task::ready(Err(ClipboardReadError::Unavailable));
        }
        self.executor.spawn(async move {
            let _destroy = destroy;
            let list = read_fd_with_timeout(pipe, PIPE_READ_TIMEOUT, FILE_LIST_LIMIT)
                .await
                .map_err(unavailable)?;
            let paths = file_paths(&list).ok_or(ClipboardReadError::UnsupportedContent)?;
            if offer.version() >= 3 {
                offer.finish();
            }
            Ok(Some(ClipboardItem {
                entries: vec![ClipboardEntry::ExternalPaths(paths)],
            }))
        })
    }

    pub fn start_read(&self) -> Reading {
        Reading::of(
            self.current_offer.as_ref(),
            &self.cached_read,
            (&self.self_mime, &self.contents),
            &self.connection,
        )
    }

    pub fn start_read_primary(&self) -> Reading {
        Reading::of(
            self.current_primary_offer.as_ref(),
            &self.cached_primary_read,
            (&self.self_mime, &self.primary_contents),
            &self.connection,
        )
    }

    /// Blocks. Prefer `start_read` for anything that may be large or slow.
    pub fn read(&mut self) -> Option<ClipboardItem> {
        match self.start_read() {
            Reading::Ready(result) => result.ok().flatten(),
            Reading::Local(item) => Some((*item).clone()),
            Reading::Waiting(transfer) => {
                self.cached_read = transfer.block();
                self.cached_read.clone()
            }
        }
    }

    /// Blocks. Prefer `start_read_primary` for anything that may be large or slow.
    pub fn read_primary(&mut self) -> Option<ClipboardItem> {
        match self.start_read_primary() {
            Reading::Ready(result) => result.ok().flatten(),
            Reading::Local(item) => Some((*item).clone()),
            Reading::Waiting(transfer) => {
                self.cached_primary_read = transfer.block();
                self.cached_primary_read.clone()
            }
        }
    }

    pub fn send_bytes(&self, fd: OwnedFd, bytes: Vec<u8>) {
        self.executor
            .spawn(async move { offer_bytes(fd, &bytes).await })
            .detach();
    }
}

async fn offer_bytes(fd: OwnedFd, bytes: &[u8]) {
    if let Err(error) = send_bytes(fd, bytes, Duration::from_secs(30)).await
        && error.kind() != ErrorKind::BrokenPipe
    {
        log::debug!("clipboard send ended: {error}");
    }
}

/// The receiving program chooses the file descriptor. A slow or vanished
/// reader must never stop the event loop, or pin a copy of the selection forever.
async fn send_bytes(fd: OwnedFd, bytes: &[u8], patience: Duration) -> io::Result<()> {
    let mut file = File::from(fd);
    if file.metadata()?.is_file() {
        // File managers can supply a regular file. epoll cannot watch these.
        let owned = bytes.to_vec();
        return smol::unblock(move || file.write_all(&owned)).await;
    }
    let mut writer = Async::new(file)?;
    let mut remaining = bytes;
    while !remaining.is_empty() {
        let written = future::or(writer.write(remaining), async {
            Timer::after(patience).await;
            Err(ErrorKind::TimedOut.into())
        })
        .await?;
        if written == 0 {
            return Err(ErrorKind::WriteZero.into());
        }
        remaining = &remaining[written..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{PipeWriter, Read},
        thread,
        time::Instant,
    };

    fn transfer() -> (Transfer, PipeWriter) {
        let (pipe, write) = io::pipe().unwrap();
        (Transfer { pipe, image: None }, write)
    }

    fn text(result: Result<ClipboardItem, ClipboardReadError>) -> Option<String> {
        result.unwrap().text()
    }

    #[test]
    fn a_large_text_arrives_whole() {
        let (transfer, mut owner) = transfer();
        let sent = "naïve 👩‍🚀\r\n".repeat(100_000);
        let expected = sent.replace("\r\n", "\n");
        let writer = thread::spawn(move || owner.write_all(sent.as_bytes()));
        let got = text(smol::block_on(transfer.receive(PIPE_READ_TIMEOUT)));
        assert!(got == Some(expected));
        writer.join().unwrap().unwrap();
    }

    #[test]
    fn a_steady_owner_may_outlast_the_timeout_but_not_block_the_app() {
        for (blocking, patience) in [
            (false, Duration::from_millis(200)),
            (true, BLOCKING_READ_LIMIT),
        ] {
            let (transfer, mut owner) = transfer();
            let writer = thread::spawn(move || {
                (0..60).try_for_each(|_| {
                    thread::sleep(Duration::from_millis(25));
                    owner.write_all(b"x")
                })
            });
            let began = Instant::now();
            if blocking {
                assert_eq!(transfer.block(), None);
                assert!(began.elapsed() < Duration::from_millis(1400));
                // Dropping the read told the owner to stop.
                assert!(writer.join().unwrap().is_err());
            } else {
                let got = text(smol::block_on(transfer.receive(patience)));
                assert_eq!(got, Some("x".repeat(60)));
                writer.join().unwrap().unwrap();
            }
        }
    }

    #[test]
    fn silence_and_invalid_text_are_errors() {
        let (silent, mut owner) = transfer();
        owner.write_all(b"partial").unwrap();
        let result = smol::block_on(silent.receive(Duration::from_millis(50)));
        assert_eq!(result, Err(ClipboardReadError::Unavailable));

        let (invalid, mut owner) = transfer();
        owner.write_all(b"\xff").unwrap();
        drop(owner);
        let result = smol::block_on(invalid.receive(PIPE_READ_TIMEOUT));
        assert_eq!(result, Err(ClipboardReadError::UnsupportedContent));
    }

    #[test]
    fn sending_never_waits_for_the_reader() {
        let sent = vec![b'x'; 1 << 20];
        let (transfer, owner) = transfer();
        let send = send_bytes(owner.into(), &sent, Duration::from_secs(2));
        let mut pipe = transfer.pipe;
        smol::block_on(async {
            let read = async {
                Timer::after(Duration::from_millis(30)).await;
                smol::unblock(move || {
                    let mut got = Vec::new();
                    pipe.read_to_end(&mut got).map(|_| got)
                })
                .await
            };
            let (sent_ok, got) = future::zip(send, read).await;
            sent_ok.unwrap();
            assert!(got.unwrap() == sent);
        });
    }

    #[test]
    fn stalled_recipient_releases_the_transfer() {
        let (_reader, owner) = transfer();
        let bytes = vec![0; 2 << 20];
        let send = send_bytes(owner.into(), &bytes, Duration::from_millis(60));
        assert_eq!(
            smol::block_on(send).unwrap_err().kind(),
            ErrorKind::TimedOut
        );
    }

    #[test]
    fn refuses_oversize_selections_without_pasting_a_prefix() {
        for limit in [4, 5] {
            let (transfer, mut owner) = transfer();
            owner.write_all(b"hello").unwrap();
            drop(owner);
            let got = smol::block_on(transfer.receive_up_to(PIPE_READ_TIMEOUT, limit));
            if limit == 4 {
                assert_eq!(got, Err(ClipboardReadError::UnsupportedContent));
            } else {
                assert_eq!(text(got).as_deref(), Some("hello"));
            }
        }
    }

    #[test]
    fn accepts_plain_text_and_prefers_explicit_utf8() {
        let mut offers = vec!["text/plain;charset=iso-8859-1".to_string()];
        assert_eq!(best_text_type(&offers), None);
        offers.push("text/plain".to_string());
        assert_eq!(best_text_type(&offers), Some("text/plain"));
        offers.push("text/plain; charset=UTF-8".to_string());
        assert_eq!(best_text_type(&offers), Some("text/plain; charset=UTF-8"));
    }
}
