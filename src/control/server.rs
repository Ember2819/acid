use super::*;
use std::{
    os::{fd::AsRawFd, unix::fs::PermissionsExt, unix::net::UnixListener},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
};

/// More programs than this waiting at once are not people or agents at work.
const WAITERS: usize = 64;
/// Room beside them for everything that is answered at once, such as finding
/// the session or ending it.
const CONNECTIONS: usize = WAITERS + 32;

static ENVIRONMENT: OnceLock<[(String, String); 2]> = OnceLock::new();

/// What a shell needs to reach the session it runs in.
pub fn environment() -> &'static [(String, String)] {
    ENVIRONMENT.get().map_or(&[], |vars| vars)
}

/// The answer to one request. Any thread can wait for it.
pub struct Responder {
    reply: mpsc::SyncSender<Reply>,
    gone: Arc<AtomicBool>,
}

impl Responder {
    /// Whether the client no longer waits.
    pub fn abandoned(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }

    /// `abandoned`, for work that outlives the borrow of a responder.
    pub fn abandonment(&self) -> impl Fn() -> bool + Send + Sync + 'static {
        let gone = self.gone.clone();
        move || gone.load(Ordering::Acquire)
    }

    pub fn send(self, reply: Reply) {
        let _ = self.reply.try_send(reply);
    }

    #[cfg(test)]
    pub fn pair() -> (Self, mpsc::Receiver<Reply>, Arc<AtomicBool>) {
        let (reply, answer) = mpsc::sync_channel(1);
        let gone = Arc::new(AtomicBool::new(false));
        let responder = Self {
            reply,
            gone: gone.clone(),
        };
        (responder, answer, gone)
    }
}

/// One of a limited number of places, given back however its holder ends.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(count: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        // Count first. Dropping the slot takes a refused one back.
        let taken = count.fetch_add(1, Ordering::AcqRel);
        let slot = Self(count.clone());
        (taken < limit).then_some(slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub type Request = (Call, Responder);

/// How many callers still wait for an answer to reach them.
#[derive(Clone, Default)]
pub struct Replies(Arc<AtomicUsize>);

impl Replies {
    pub fn pending(&self) -> bool {
        self.0.load(Ordering::Acquire) > 0
    }
}

/// Owns the socket file. Callers wait until `listen`.
pub struct Server {
    pub requests: async_channel::Receiver<Request>,
    pub replies: Replies,
    path: PathBuf,
    /// What `listen` hands to its thread.
    unheard: Option<(UnixListener, Identity, async_channel::Sender<Request>)>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Server {
    /// Takes the address, which new shells are told, without answering yet.
    pub fn bind(name: &str, ephemeral: bool) -> Result<Self> {
        let path = directory()?.join(format!("{}.sock", std::process::id()));
        // Only a dead process can have left a file with this one's number.
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)
            .with_context(|| format!("Cannot listen on {}", path.display()))?;
        let (tx, requests) = async_channel::unbounded();
        // From here on, dropping the server removes the socket file.
        let mut server = Self {
            requests,
            replies: Replies::default(),
            path,
            unheard: None,
        };
        let path = &server.path;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        let identity = Identity {
            name: name.to_owned(),
            pid: std::process::id(),
            ephemeral,
            display: crate::launch::scope(),
            version: env!("CARGO_PKG_VERSION").into(),
        };
        if let (Some(socket), Ok(program)) = (path.to_str(), env::current_exe()) {
            let _ = ENVIRONMENT.set([
                (SOCKET_VARIABLE.into(), socket.into()),
                (
                    PROGRAM_VARIABLE.into(),
                    program.to_string_lossy().into_owned(),
                ),
            ]);
        }
        server.unheard = Some((listener, identity, tx));
        Ok(server)
    }

    /// Starts to answer, including the callers who already wait.
    pub fn listen(&mut self) -> Result<()> {
        let Some((listener, identity, tx)) = self.unheard.take() else {
            return Ok(());
        };
        let active = self.replies.clone();
        thread::Builder::new()
            .name("control listener".into())
            .spawn(move || accept(listener, identity, tx, active))?;
        Ok(())
    }
}

fn accept(
    listener: UnixListener,
    identity: Identity,
    tx: async_channel::Sender<Request>,
    active: Replies,
) {
    let waiting = Arc::new(AtomicUsize::new(0));
    while !tx.is_closed() {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            // Usually too many open files. The session must stay reachable.
            Err(_) => {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        if !crate::launch::same_user(&stream) {
            continue;
        }
        let Some(slot) = Slot::take(&active.0, CONNECTIONS) else {
            write_reply(&stream, Err(crowded()));
            continue;
        };
        let (identity, tx, waiting) = (identity.clone(), tx.clone(), waiting.clone());
        // A thread that cannot start drops the slot with its closure.
        let _ = thread::Builder::new()
            .name("control request".into())
            .spawn(move || {
                let _slot = slot;
                serve(&stream, &identity, &tx, &waiting);
            });
    }
}

fn crowded() -> Failure {
    Failure::new(Code::Failed, "Too many requests at once")
}

fn serve(
    stream: &UnixStream,
    identity: &Identity,
    tx: &async_channel::Sender<Request>,
    waiting: &Arc<AtomicUsize>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let call = match read_request(stream) {
        Ok(Call::Hello) => {
            let value = serde_json::to_value(identity).map_err(|e| anyhow::Error::from(e).into());
            return write_reply(stream, value);
        }
        Ok(call) => call,
        Err(e) => return write_reply(stream, Err(Failure::new(Code::Usage, e.to_string()))),
    };
    // These can take as long as a program runs.
    let long = matches!(&call, Call::Wait { .. }) || matches!(&call, Call::New(new) if new.wait);
    let _place = match long.then(|| Slot::take(waiting, WAITERS)) {
        Some(None) => return write_reply(stream, Err(crowded())),
        place => place,
    };
    let (reply, answer) = mpsc::sync_channel(1);
    let gone = Arc::new(AtomicBool::new(false));
    let responder = Responder {
        reply,
        gone: gone.clone(),
    };
    if tx.try_send((call, responder)).is_err() {
        return write_reply(
            stream,
            Err(Failure::new(Code::Failed, "The session is ending")),
        );
    }
    loop {
        match answer.recv_timeout(Duration::from_millis(250)) {
            Ok(reply) => return write_reply(stream, reply),
            Err(RecvTimeoutError::Disconnected) => {
                return write_reply(
                    stream,
                    Err(Failure::new(Code::Failed, "The session has ended")),
                );
            }
            Err(RecvTimeoutError::Timeout) if hung_up(stream) => {
                gone.store(true, Ordering::Release);
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Whether the client has closed its end. One that only stops sending, as
/// `socat` and `nc -N` do, still reads the reply.
fn hung_up(stream: &UnixStream) -> bool {
    let mut watch = libc::pollfd {
        fd: stream.as_raw_fd(),
        // A hangup and an error are reported without being asked for.
        events: 0,
        revents: 0,
    };
    loop {
        // SAFETY: watch is one writable pollfd and the descriptor is open.
        let found = unsafe { libc::poll(&mut watch, 1, 0) };
        if found >= 0 {
            return watch.revents & (libc::POLLHUP | libc::POLLERR) != 0;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_waits_for_its_reply_and_a_lost_client_is_noticed() {
        let (client, server) = UnixStream::pair().unwrap();
        let (tx, rx) = async_channel::unbounded();
        let waiting = Arc::new(AtomicUsize::new(0));
        let identity = Identity {
            name: "main".into(),
            pid: 1,
            ephemeral: false,
            display: String::new(),
            version: String::new(),
        };
        let shared = identity.clone();
        let count = waiting.clone();
        let worker = thread::spawn(move || serve(&server, &shared, &tx, &count));
        (&client).write_all(b"{\"method\":\"session\"}\n").unwrap();
        let (call, responder) = rx.recv_blocking().unwrap();
        assert_eq!(call, Call::Session);
        assert!(!responder.abandoned());
        drop(client);
        worker.join().unwrap();
        assert!(responder.abandoned());

        for (sent, expected) in [
            ("{\"method\":\"hello\"}\n", "\"name\":\"main\""),
            ("{\"method\":\"nonsense\"}\n", "\"usage\""),
        ] {
            let (client, server) = UnixStream::pair().unwrap();
            let (tx, _rx) = async_channel::unbounded();
            (&client).write_all(sent.as_bytes()).unwrap();
            serve(&server, &identity, &tx, &waiting);
            drop(server);
            let mut text = String::new();
            (&client).read_to_string(&mut text).unwrap();
            assert!(text.contains(expected), "{text}");
        }
    }

    fn identity() -> Identity {
        Identity {
            name: "main".into(),
            pid: 1,
            ephemeral: false,
            display: String::new(),
            version: String::new(),
        }
    }

    fn exchange(request: &str, waiting: &Arc<AtomicUsize>) -> String {
        let (client, server) = UnixStream::pair().unwrap();
        // Nobody takes requests, so one that is let in hears of it at once.
        let (tx, _) = async_channel::unbounded();
        (&client).write_all(request.as_bytes()).unwrap();
        serve(&server, &identity(), &tx, waiting);
        drop(server);
        let mut text = String::new();
        (&client).read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn a_client_that_only_stops_sending_still_gets_its_reply() {
        let (client, server) = UnixStream::pair().unwrap();
        let (tx, rx) = async_channel::unbounded();
        let worker = thread::spawn(move || {
            serve(&server, &identity(), &tx, &Default::default());
        });
        (&client).write_all(b"{\"method\":\"session\"}\n").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        let (_, responder) = rx.recv_blocking().unwrap();
        // Long enough for the server to look for a hangup.
        thread::sleep(Duration::from_millis(600));
        assert!(!responder.abandoned());
        responder.send(Ok(Value::Null));
        worker.join().unwrap();
        let mut text = String::new();
        (&client).read_to_string(&mut text).unwrap();
        assert_eq!(text, "{\"ok\":null}\n");
    }

    #[test]
    fn waiting_callers_leave_room_for_the_others() {
        let full = Arc::new(AtomicUsize::new(WAITERS));
        let wait = "{\"method\":\"wait\",\"params\":{\"pane\":\"1\",\"until\":\"exit\"}}\n";
        assert!(exchange(wait, &full).contains("Too many"));
        assert!(exchange("{\"method\":\"hello\"}\n", &full).contains("main"));
        assert!(exchange("{\"method\":\"session\"}\n", &full).contains("is ending"));
        assert_eq!(full.load(Ordering::Acquire), WAITERS);

        let count = Arc::new(AtomicUsize::new(0));
        let first = Slot::take(&count, 1).unwrap();
        assert!(Slot::take(&count, 1).is_none());
        drop(first);
        assert!(Slot::take(&count, 1).is_some());
    }
}
