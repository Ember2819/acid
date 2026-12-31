//! Tailscale authenticates machines. Noise authenticates the Multi Term
//! installation on each machine, including on multi-user Linux hosts.
use anyhow::{Context, Result, ensure};
use snow::{Builder, TransportState};
use std::{
    fs,
    io::{self, Cursor, Read, Write},
    net::{Shutdown, TcpStream},
    path::Path,
    sync::{Arc, Mutex},
};

const NOISE: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
const MAGIC: &[u8] = b"multi-term/1\n";
const MAX: usize = u16::MAX as usize;

pub(super) fn identity(dir: &Path) -> Result<Vec<u8>> {
    let path = dir.join("identity");
    if !path.try_exists()? {
        let keys = Builder::new(NOISE.parse()?).generate_keypair()?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&keys.private)?;
        if let Err(e) = file.persist_noclobber(&path)
            && e.error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
    }
    Ok(fs::read(path)?)
}

fn packet(socket: &mut TcpStream, buffer: &mut [u8]) -> io::Result<usize> {
    let mut size = [0; 2];
    socket.read_exact(&mut size)?;
    let n = usize::from(u16::from_be_bytes(size));
    if n == 0 || n > buffer.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    socket.read_exact(&mut buffer[..n])?;
    Ok(n)
}

fn send(socket: &mut TcpStream, bytes: &[u8]) -> io::Result<()> {
    socket.write_all(&(bytes.len() as u16).to_be_bytes())?;
    socket.write_all(bytes)
}

pub(crate) struct Stream {
    pub socket: TcpStream,
    pub key: String,
    transport: Arc<Mutex<TransportState>>,
    buffer: Vec<u8>,
    unread: Cursor<Vec<u8>>,
}

impl Stream {
    pub(super) fn new(mut socket: TcpStream, dir: &Path, client: bool) -> Result<Self> {
        socket.set_nodelay(true)?;
        if client {
            socket.write_all(MAGIC)?;
        } else {
            let mut magic = [0; MAGIC.len()];
            socket.read_exact(&mut magic)?;
            ensure!(magic == MAGIC, "Expected Multi Term");
        }
        let secret = identity(dir)?;
        let builder = Builder::new(NOISE.parse()?)
            .prologue(MAGIC)?
            .local_private_key(&secret)?;
        let mut session = if client {
            builder.build_initiator()?
        } else {
            builder.build_responder()?
        };
        let mut buffer = vec![0; MAX];
        while !session.is_handshake_finished() {
            if session.is_my_turn() {
                let n = session.write_message(&[], &mut buffer)?;
                send(&mut socket, &buffer[..n])?;
            } else {
                let n = packet(&mut socket, &mut buffer[..1024])?;
                session.read_message(&buffer[..n], &mut [])?;
            }
        }
        let key = session
            .get_remote_static()
            .context("Missing Multi Term identity")?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            socket,
            key,
            transport: Arc::new(Mutex::new(session.into_transport_mode()?)),
            buffer,
            unread: Cursor::default(),
        })
    }

    /// Exactly one reader and one writer. Never hold the lock during socket I/O.
    pub(crate) fn writer(&self) -> io::Result<impl Write + Send + use<>> {
        Ok(Self {
            socket: self.socket.try_clone()?,
            transport: self.transport.clone(),
            key: String::new(),
            buffer: vec![0; MAX],
            unread: Cursor::default(),
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

impl Read for Stream {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() {
            return Ok(0);
        }
        if self.unread.position() as usize == self.unread.get_ref().len() {
            let n = packet(&mut self.socket, &mut self.buffer)?;
            let data = self.unread.get_mut();
            data.resize(n, 0);
            let len = self
                .transport
                .lock()
                .unwrap()
                .read_message(&self.buffer[..n], data)
                .map_err(io::Error::other)?;
            if len == 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            data.truncate(len);
            self.unread.set_position(0);
        }
        self.unread.read(dst)
    }
}

impl Write for Stream {
    fn write(&mut self, src: &[u8]) -> io::Result<usize> {
        if src.is_empty() {
            return Ok(0);
        }
        let len = src.len().min(MAX - 16);
        let n = self
            .transport
            .lock()
            .unwrap()
            .write_message(&src[..len], &mut self.buffer)
            .map_err(io::Error::other)?;
        send(&mut self.socket, &self.buffer[..n])?;
        Ok(len)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
