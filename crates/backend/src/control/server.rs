//! Accepts requests away from the UI thread. Each one is a single message to
//! the UI, which keeps the other end until it has an answer.
use super::{ADDRESS, Answer, Call, Fault, MAX_CALL};
use crate::launch;
use anyhow::{Context as _, Result};
use async_channel::{Receiver, Sender};
use smol::{
    Async,
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
};
use std::{
    io,
    os::unix::net::{UnixListener, UnixStream},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

/// Each one can wait for a long time and holds a descriptor.
const MAX_CLIENTS: usize = 64;
const REQUEST_WAIT: Duration = Duration::from_secs(5);

pub struct Incoming {
    pub call: Call,
    /// Closed once the caller has gone.
    pub respond: Sender<Answer>,
}

/// Accepts requests at an address from [`super::address_of`].
pub fn listen(address: String) -> Result<Receiver<Incoming>> {
    let listener = launch::bind_socket(&address).context("Agents cannot reach this session")?;
    let (tx, rx) = async_channel::bounded(16);
    #[cfg(target_os = "macos")]
    let launch::Listener {
        socket: listener,
        lease,
    } = listener;
    let listener = Async::new(listener)?;
    smol::spawn(async move {
        #[cfg(target_os = "macos")]
        let _lease = lease;
        accept(listener, tx).await;
    })
    .detach();
    let _ = ADDRESS.set(address);
    Ok(rx)
}

struct Client(Arc<AtomicUsize>);

impl Client {
    fn enter(count: &Arc<AtomicUsize>) -> Option<Self> {
        (count.fetch_add(1, Ordering::Relaxed) < MAX_CLIENTS)
            .then(|| Self(count.clone()))
            .or_else(|| {
                count.fetch_sub(1, Ordering::Relaxed);
                None
            })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn accept(listener: Async<UnixListener>, tx: Sender<Incoming>) {
    let clients = Arc::default();
    while !tx.is_closed() {
        match listener.accept().await {
            Ok((stream, _)) => {
                if launch::same_user(stream.get_ref())
                    && let Some(client) = Client::enter(&clients)
                {
                    let tx = tx.clone();
                    smol::spawn(async move {
                        let _client = client;
                        let _ = serve(stream, tx).await;
                    })
                    .detach();
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // Usually too many open files. The shortage can end.
            Err(_) => {
                smol::Timer::after(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn serve(stream: Async<UnixStream>, tx: Sender<Incoming>) -> io::Result<()> {
    let mut line = vec![];
    let mut reader = BufReader::new((&stream).take(MAX_CALL));
    smol::future::or(async { reader.read_until(b'\n', &mut line).await }, async {
        smol::Timer::after(REQUEST_WAIT).await;
        Err(io::ErrorKind::TimedOut.into())
    })
    .await?;
    let answer = match serde_json::from_slice(&line) {
        Ok(call) => {
            let (respond, answer) = async_channel::bounded(1);
            if tx.send(Incoming { call, respond }).await.is_err() {
                return Ok(());
            }
            // A cancelled command closes its end. Dropping the receiver tells the UI.
            let gone = async {
                let mut byte = [0];
                let _ = (&stream).read(&mut byte).await;
                None
            };
            match smol::future::or(async { answer.recv().await.ok() }, gone).await {
                Some(answer) => answer,
                None => return Ok(()),
            }
        }
        Err(_) => Err(Fault::failed(
            "The request is too long or comes from another version of Acid",
        )),
    };
    let mut line = serde_json::to_vec(&answer)?;
    line.push(b'\n');
    (&stream).write_all(&line).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{Reply, Request, call};

    /// The address is fixed for the whole process, so one test covers a conversation.
    #[test]
    fn a_caller_can_wait_leave_and_be_turned_away() {
        let name = format!("control-test-{}", std::process::id());
        let requests = listen(super::super::address_of(Some(&name))).unwrap();
        let address = super::super::address_of(Some(&name));
        let send = |request| {
            let address = address.clone();
            std::thread::spawn(move || {
                call(
                    &address,
                    &Call {
                        pane: Some(7),
                        request,
                    },
                    |_| (),
                )
                .unwrap()
            })
        };
        let caller = send(Request::Team);
        let first = requests.recv_blocking().unwrap();
        assert_eq!(
            (first.call.pane, first.call.request),
            (Some(7), Request::Team)
        );
        // Others are served while the first one still waits.
        let other = send(Request::List);
        let second = requests.recv_blocking().unwrap();
        second
            .respond
            .try_send(Err(Fault::target("nobody")))
            .unwrap();
        assert_eq!(other.join().unwrap().unwrap_err().message, "nobody");
        first.respond.try_send(Ok(Reply::Done)).unwrap();
        assert!(matches!(caller.join().unwrap(), Ok(Reply::Done)));

        let stream = launch::connect(address.as_bytes()).unwrap();
        serde_json::to_writer(
            &stream,
            &Call {
                pane: None,
                request: Request::List,
            },
        )
        .unwrap();
        std::io::Write::write_all(&mut &stream, b"\n").unwrap();
        let waiting = requests.recv_blocking().unwrap();
        assert!(!waiting.respond.is_closed());
        drop(stream);
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !waiting.respond.is_closed() {
            assert!(std::time::Instant::now() < end, "The caller left unnoticed");
            std::thread::sleep(Duration::from_millis(2));
        }

        let mut stream = launch::connect(address.as_bytes()).unwrap();
        std::io::Write::write_all(&mut stream, b"{\"do\":\"dance\"}\n").unwrap();
        let mut answer = String::new();
        std::io::Read::read_to_string(&mut stream, &mut answer).unwrap();
        assert!(answer.contains("another version"), "{answer}");
    }
}
