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

/// More callers than this at once are not people or agents at work.
const CONNECTIONS: usize = 64;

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

    pub fn send(self, reply: Reply) {
        let _ = self.reply.try_send(reply);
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

/// Owns the socket file. Requests queue until the first window has opened.
pub struct Server {
    pub requests: async_channel::Receiver<Request>,
    pub replies: Replies,
    path: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Server {
    pub fn start(name: &str, ephemeral: bool) -> Result<Self> {
        let path = directory()?.join(format!("{}.sock", std::process::id()));
        // Only a dead process can have left a file with this one's number.
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)
            .with_context(|| format!("Cannot listen on {}", path.display()))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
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
        let (tx, requests) = async_channel::unbounded();
        let replies = Replies::default();
        let active = replies.clone();
        thread::Builder::new()
            .name("control listener".into())
            .spawn(move || accept(listener, identity, tx, active))?;
        Ok(Self {
            requests,
            replies,
            path,
        })
    }
}

fn accept(
    listener: UnixListener,
    identity: Identity,
    tx: async_channel::Sender<Request>,
    active: Replies,
) {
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
        if active.0.load(Ordering::Acquire) >= CONNECTIONS {
            write_reply(
                &stream,
                Err(Failure::new(Code::Failed, "Too many requests at once")),
            );
            continue;
        }
        let (identity, tx, count) = (identity.clone(), tx.clone(), active.clone());
        count.0.fetch_add(1, Ordering::AcqRel);
        let started = thread::Builder::new()
            .name("control request".into())
            .spawn(move || {
                serve(&stream, &identity, &tx);
                count.0.fetch_sub(1, Ordering::AcqRel);
            });
        if started.is_err() {
            active.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

fn serve(stream: &UnixStream, identity: &Identity, tx: &async_channel::Sender<Request>) {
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

/// A client sends nothing after its request, so anything readable is its end.
fn hung_up(stream: &UnixStream) -> bool {
    let mut byte = 0u8;
    // SAFETY: the buffer is one writable byte and the descriptor is open.
    let read = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            (&raw mut byte).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    read == 0
        || read < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::WouldBlock
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_waits_for_its_reply_and_a_lost_client_is_noticed() {
        let (client, server) = UnixStream::pair().unwrap();
        let (tx, rx) = async_channel::unbounded();
        let identity = Identity {
            name: "main".into(),
            pid: 1,
            ephemeral: false,
            display: String::new(),
            version: String::new(),
        };
        let shared = identity.clone();
        let worker = thread::spawn(move || serve(&server, &shared, &tx));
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
            serve(&server, &identity, &tx);
            drop(server);
            let mut text = String::new();
            (&client).read_to_string(&mut text).unwrap();
            assert!(text.contains(expected), "{text}");
        }
    }
}
