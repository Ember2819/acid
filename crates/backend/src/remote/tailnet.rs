//! Direct, opt-in access to headless sessions on personal Tailscale machines.
//! Probing cannot create a request. Neither probing nor pairing lists sessions.
mod access;
mod nodes;
mod offer;
mod service;
pub use offer::install_command;
mod stream;
pub use access::{allow, forget, label, revoke};
pub use service::{Sharing, share, status};

use super::{ToClient, command, encode, greet};
use crate::{
    hub::{self, Action, Board, Machine},
    launch,
};
use access::{Device, List, dir};
use anyhow::{Context, Result, bail, ensure};
use nodes::{Network, Node};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    net::{Shutdown, TcpStream},
    path::Path,
    sync::Arc,
    thread,
    time::Duration,
};
use stream::Stream;

#[derive(Serialize, Deserialize)]
enum Request {
    Hello,
    Pair,
    Activity,
    Attach {
        name: String,
        directory: String,
        running: bool,
    },
}
#[derive(Serialize, Deserialize)]
enum Reply {
    Available,
    Pending(String),
    Ready,
    Denied,
    Sessions(Board),
    Error(String),
}
fn send(stream: &mut Stream, v: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(v)?;
    ensure!(data.len() <= 8 << 20, "Response too large");
    stream.write_all(&(data.len() as u32).to_be_bytes())?;
    stream.write_all(&data)?;
    Ok(())
}
fn receive<T: serde::de::DeserializeOwned>(stream: &mut Stream, max: usize) -> Result<T> {
    let mut len = [0; 4];
    stream.read_exact(&mut len)?;
    let n = u32::from_be_bytes(len) as usize;
    ensure!(n <= max, "Invalid Multi Term response");
    let mut data = vec![0; n];
    stream.read_exact(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}
fn timeout(socket: &TcpStream, seconds: u64) -> Result<()> {
    let time = (seconds != 0).then(|| Duration::from_secs(seconds));
    socket.set_write_timeout(time)?;
    socket.set_read_timeout(time)?;
    Ok(())
}

pub fn validate(host: &str) -> Result<()> {
    ensure!(
        host.strip_prefix("ts:").is_some_and(nodes::valid),
        "Use ts:DEVICE"
    );
    Ok(())
}

fn client(network: &Network, peer: &Node, request: Request) -> Result<(Reply, Stream)> {
    let probe = matches!(request, Request::Hello);
    let socket = network.connect(peer, probe)?;
    timeout(&socket, if probe { 2 } else { 8 })?;
    let root = dir()?;
    let mut stream = Stream::new(socket, &root, true)?;
    let server = Device::new(peer, &stream.key);
    let pinned = List::Servers.matches(&root, &server);
    if !pinned {
        ensure!(
            List::Servers.get(&root, &server.id).is_none(),
            "Server key changed. Forget it before pairing again"
        );
        ensure!(
            matches!(request, Request::Hello | Request::Pair),
            "Pair this server in Machines first"
        );
    }
    send(&mut stream, &request)?;
    let reply: Reply = receive(
        &mut stream,
        if matches!(request, Request::Activity) {
            8 << 20
        } else {
            4096
        },
    )?;
    match &reply {
        Reply::Error(e) => bail!("{}", e.replace(char::is_control, " ")),
        Reply::Denied => bail!("Pair this device in Machines first"),
        Reply::Pending(code) => ensure!(
            code.len() == 12 && code.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid pairing code"
        ),
        _ => {}
    }
    if matches!(request, Request::Pair) && matches!(reply, Reply::Ready | Reply::Pending(_)) {
        List::Servers.add(&root, &server)?;
    }
    if !pinned && probe && matches!(reply, Reply::Ready) {
        return Ok((Reply::Available, stream));
    }
    Ok((reply, stream))
}

pub fn pair(host: &str) -> Result<String> {
    let network = Network::current()?;
    let peer = network.find(host)?;
    let (reply, _) = client(&network, peer, Request::Pair)?;
    match reply {
        Reply::Ready => Ok(format!("{} is ready", peer.name)),
        Reply::Pending(code) => Ok(format!("Approve {code} in Machines on {}", peer.name)),
        _ => bail!("Pairing unavailable"),
    }
}
pub(crate) fn activity(host: &str) -> Result<Board> {
    let network = Network::current()?;
    match client(&network, network.find(host)?, Request::Activity)?.0 {
        Reply::Sessions(board) => Ok(board),
        _ => bail!("Server did not return activity"),
    }
}
pub(crate) fn attach(host: &str, name: &str, directory: &Path, running: bool) -> Result<Stream> {
    let network = Network::current()?;
    let request = Request::Attach {
        name: name.into(),
        directory: directory.to_str().context("Invalid directory")?.into(),
        running,
    };
    let (reply, stream) = client(&network, network.find(host)?, request)?;
    ensure!(matches!(reply, Reply::Ready), "Cannot open session");
    timeout(&stream.socket, 0)?;
    Ok(stream)
}

pub(crate) fn discover(list: &mut Vec<Machine>) -> Result<String> {
    let root = dir()?;
    for (role, action) in [
        (List::Pending, Action::Allow),
        (List::Allowed, Action::Revoke),
    ] {
        for d in role.all(&root) {
            list.push(Machine {
                host: d.host(),
                name: d.name.clone(),
                kind: if action == Action::Allow {
                    "Requests shell access"
                } else {
                    "Has shell access"
                },
                action,
                code: d.code().into(),
                saved: false,
            });
        }
    }
    let network = Network::current()?;
    let peers: Vec<_> = network
        .peers
        .iter()
        .filter(|p| p.online && p.linux)
        .collect();
    // Bound parallelism on large personal networks. A device is available
    // only after a successful application handshake on our own service port.
    for group in peers.chunks(8) {
        thread::scope(|scope| {
            let jobs: Vec<_> = group
                .iter()
                .map(|peer| scope.spawn(|| client(&network, peer, Request::Hello)))
                .collect();
            for (peer, job) in group.iter().zip(jobs) {
                let Ok(Ok((reply, _))) = job.join() else {
                    continue;
                };
                let (action, kind, code) = match reply {
                    Reply::Ready => (Action::Connect, "Tailnet", String::new()),
                    Reply::Pending(code) => (Action::Waiting, "Awaiting approval", code),
                    Reply::Available => (Action::Pair, "Tailnet", String::new()),
                    _ => continue,
                };
                list.push(Machine {
                    host: format!("ts:{}", peer.id),
                    name: peer.name.clone(),
                    saved: false,
                    action,
                    kind,
                    code,
                });
            }
        })
    }
    Ok(network.local.name)
}

pub fn serve() -> Result<()> {
    let root = dir()?;
    stream::identity(&root)?;
    let network = Network::current()?;
    let listener = network.listen()?;
    let lock = std::fs::File::create(root.join("listener.lock"))?;
    lock.try_lock()
        .context("Another Multi Term listener is already running")?;
    let count = Arc::new(());
    for socket in listener.incoming() {
        let socket = socket?;
        if Arc::strong_count(&count) > 32 {
            continue;
        }
        let guard = count.clone();
        let root = root.clone();
        thread::Builder::new()
            .name("tailnet".into())
            .spawn(move || {
                let _guard = guard;
                let _ = accept(socket, &root);
            })?;
    }
    Ok(())
}

fn accept(socket: TcpStream, root: &Path) -> Result<()> {
    timeout(&socket, 5)?;
    let network = Network::current()?;
    let peer = network.incoming(&socket)?;
    let mut first = [0];
    if socket.peek(&mut first)? == 1 && first[0] == b'G' {
        return offer::download(socket, root);
    }
    handle(socket, root, peer)
}

fn handle(socket: TcpStream, root: &Path, peer: &Node) -> Result<()> {
    let mut stream = Stream::new(socket, root, false)?;
    let device = Device::new(peer, &stream.key);
    let request: Request = receive(&mut stream, 8192)?;
    let allowed = List::Allowed.matches(root, &device);
    match request {
        Request::Hello | Request::Pair => {
            if allowed {
                return send(&mut stream, &Reply::Ready);
            }
            if matches!(request, Request::Pair)
                && (List::Allowed.get(root, &device.id).is_some()
                    || List::Pending.add(root, &device).is_err())
            {
                return send(
                    &mut stream,
                    &Reply::Error("Revoke the previous device key on the host first".into()),
                );
            }
            let reply = if List::Pending.matches(root, &device) {
                Reply::Pending(device.code().into())
            } else {
                Reply::Available
            };
            send(&mut stream, &reply)
        }
        _ if !allowed => send(&mut stream, &Reply::Denied),
        Request::Activity => send(&mut stream, &Reply::Sessions(hub::local(false)?)),
        Request::Attach {
            name,
            directory,
            running,
        } => {
            launch::validate_name(&name)?;
            let local = match command::tailnet_session(name, directory, running) {
                Ok(local) => local,
                Err(e) => return send(&mut stream, &Reply::Error(e.to_string())),
            };
            send(&mut stream, &Reply::Ready)?;
            let Some(local) = local else {
                greet(&mut stream)?;
                stream.write_all(&encode(&ToClient::Ended))?;
                return Ok(());
            };
            timeout(&stream.socket, 0)?;
            bridge(stream, local, root, &device)
        }
    }
}

fn bridge(
    mut stream: Stream,
    local: std::os::unix::net::UnixStream,
    root: &Path,
    device: &Device,
) -> Result<()> {
    let socket = stream.socket.try_clone()?;
    let mut writer = stream.writer()?;
    let monitor = thread::current();
    thread::scope(|scope| {
        let input = scope.spawn(|| {
            let _ = std::io::copy(&mut stream, &mut &local);
            let _ = local.shutdown(Shutdown::Both);
            monitor.unpark();
        });
        let output = scope.spawn(|| {
            let _ = std::io::copy(&mut &local, &mut writer);
            let _ = socket.shutdown(Shutdown::Both);
            monitor.unpark();
        });
        while !input.is_finished() && !output.is_finished() && List::Allowed.matches(root, device) {
            thread::park_timeout(Duration::from_secs(2));
        }
        let _ = socket.shutdown(Shutdown::Both);
        let _ = local.shutdown(Shutdown::Both);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, TcpListener};
    fn connect(
        root: &Path,
        client: &Path,
        request: Request,
    ) -> (Reply, Stream, thread::JoinHandle<Result<()>>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let root = root.to_owned();
        let handle = thread::spawn(move || {
            let peer = Node {
                id: "worker".into(),
                name: "laptop".into(),
                ip: Ipv4Addr::LOCALHOST,
                online: true,
                linux: true,
            };
            let (socket, _) = listener.accept()?;
            timeout(&socket, 4)?;
            handle(socket, &root, &peer)
        });
        let socket = TcpStream::connect(addr).unwrap();
        timeout(&socket, 6).unwrap();
        let mut stream = Stream::new(socket, client, true).unwrap();
        send(&mut stream, &request).unwrap();
        (receive(&mut stream, 8192).unwrap(), stream, handle)
    }
    #[test]
    fn pair_once_attach_bidirectionally_and_revoke_live() {
        let root = tempfile::tempdir().unwrap();
        let client = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let server = root.path();
        let open = |req| connect(server, client.path(), req);
        assert!(matches!(open(Request::Hello).0, Reply::Available));
        assert!(List::Pending.all(server).is_empty());
        assert!(matches!(open(Request::Activity).0, Reply::Denied));
        let Reply::Pending(code) = open(Request::Pair).0 else {
            panic!()
        };
        assert!(access::approve(server, "worker", "wrong").is_err());
        let name = format!("mt-tailnet-{}", std::process::id());
        let attach = || Request::Attach {
            name: name.clone(),
            directory: String::new(),
            running: true,
        };
        assert!(matches!(open(attach()).0, Reply::Denied));
        access::approve(server, "worker", &code).unwrap();
        assert!(matches!(open(Request::Hello).0, Reply::Ready));
        assert!(matches!(
            connect(server, other.path(), attach()).0,
            Reply::Denied
        ));
        let listener = super::super::serve::bind(&name).unwrap();
        let (reply, mut stream, handler) = open(attach());
        assert!(matches!(reply, Reply::Ready));
        let (mut local, _) = listener.accept().unwrap();
        local
            .set_read_timeout(Some(Duration::from_secs(6)))
            .unwrap();
        let bytes = vec![42u8; 140_000];
        stream.write_all(&bytes).unwrap();
        let mut buf = vec![0; bytes.len()];
        local.read_exact(&mut buf).unwrap();
        assert_eq!(buf, bytes);
        local.write_all(b"output").unwrap();
        stream.read_exact(&mut buf[..6]).unwrap();
        assert_eq!(&buf[..6], b"output");
        List::Allowed.remove(server, "worker").unwrap();
        assert_eq!(local.read(&mut buf).unwrap(), 0);
        handler.join().unwrap().unwrap();
        assert!(matches!(open(attach()).0, Reply::Denied));
    }
}
