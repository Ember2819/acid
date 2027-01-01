//! Expiring downloads on the existing Tailscale listener. The caller has
//! already verified the peer with tailscaled. An offer can only return the
//! release installer and the two fixed packages, never local session data.
use super::{Network, Sharing, access, nodes};
use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    io::{self, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const FILES: [&str; 3] = [
    "install-server.sh",
    "acid-server-linux-x86_64.tar.gz",
    "acid-server-linux-aarch64.tar.gz",
];
const OFFER: &str = "install-offer";
const EXPIRY: Duration = Duration::from_secs(3600);
const GH: &str = concat!(
    "gh release download v",
    env!("CARGO_PKG_VERSION"),
    " -R Ember2819/acid -p install-server.sh -O - | sh"
);

fn bundles() -> Result<PathBuf> {
    let data = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|h| h.join(".local/share")))
        .context("Missing home directory")?;
    Ok(data
        .join("multi-term/servers")
        .join(env!("CARGO_PKG_VERSION")))
}

pub fn install_command() -> Result<(String, &'static str)> {
    let dir = bundles()?;
    if !FILES.iter().all(|name| dir.join(name).is_file())
        || !matches!(super::status(), Sharing::Active | Sharing::Foreground)
    {
        return Ok((
            GH.into(),
            "Copied GitHub install command · requires gh sign-in",
        ));
    }
    let network = Network::current()?;
    let root = access::dir()?;
    let output = Command::new("sha256sum")
        .current_dir(dir)
        .arg(FILES[0])
        .output()?;
    ensure!(output.status.success(), "Cannot checksum installer");
    let digest = std::str::from_utf8(&output.stdout)?
        .split_whitespace()
        .next()
        .unwrap_or_default();
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid installer checksum"
    );
    let mut random = [0u8; 24];
    fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let mut offer = tempfile::NamedTempFile::new_in(&root)?;
    offer.write_all(token.as_bytes())?;
    offer.persist(root.join(OFFER))?;
    let url = format!(
        "http://{}:{}/install/{token}",
        network.local.ip,
        nodes::PORT
    );
    // Pin the script in the copied command. The verified script in turn pins
    // each package. A partial download cannot run, even on an untrusted route.
    let command = format!(
        r#"(set -eu; d=$(mktemp -d); trap 'rm -rf -- "$d"' EXIT; cd "$d"; curl -qfsS --interface tailscale0 --noproxy '*' --max-time 30 {url}/install-server.sh -o install.sh; echo '{digest}  install.sh' | sha256sum -c -; MULTI_TERM_SOURCE={url} sh install.sh)"#
    );
    Ok((
        command,
        "Copied tailnet install command · valid for one hour",
    ))
}

fn resource<'a>(line: &str, token: &str, files: &'a [&str]) -> Option<&'a str> {
    let path = line.strip_prefix("GET ")?.strip_suffix(" HTTP/1.1")?;
    let name = path
        .strip_prefix("/install/")?
        .strip_prefix(token)?
        .strip_prefix('/')?;
    files.iter().copied().find(|&f| f == name)
}

pub(super) fn download(mut stream: TcpStream, root: &Path) -> Result<()> {
    let path = root.join(OFFER);
    let mut request = Vec::new();
    let mut bytes = [0; 1024];
    while !request.windows(4).any(|s| s == b"\r\n\r\n") {
        let n = stream.read(&mut bytes)?;
        ensure!(n > 0 && request.len() + n <= 4096, "Invalid request");
        request.extend_from_slice(&bytes[..n]);
    }
    let line = std::str::from_utf8(&request)?.lines().next().unwrap_or("");
    let token = fs::read_to_string(&path).unwrap_or_default();
    let current = path
        .metadata()
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|stamp| stamp.elapsed().ok())
        .is_some_and(|age| age < EXPIRY);
    let Some(name) = resource(line, &token, &FILES).filter(|_| current && token.len() == 48) else {
        stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        )?;
        return Ok(());
    };
    let mut file = fs::File::open(bundles()?.join(name))?;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        file.metadata()?.len()
    )?;
    io::copy(&mut file, &mut stream)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offers_are_limited_to_exact_release_paths() {
        let request =
            |path: &str| resource(&format!("GET /install/{path} HTTP/1.1"), "key", &FILES);
        assert_eq!(request("key/install-server.sh"), Some(FILES[0]));
        for path in [
            "wrong/install-server.sh",
            "key/../identity",
            "key/identity",
            "key/install-server.sh?more",
            "key//etc/passwd",
        ] {
            assert!(request(path).is_none())
        }
    }
}
