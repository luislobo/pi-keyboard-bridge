use crate::protocol::{self, Command, PairReply, Result, SetupCode, Status, Wire};
use native_tls::{Protocol, TlsConnector, TlsStream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    time::Duration,
};
use subtle::ConstantTimeEq;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Config {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    token: String,
    certificate_sha256: String,
    #[serde(default)]
    pub mac_book_modifier_placement: bool,
}

fn default_host() -> String {
    "auto".into()
}
fn default_port() -> u16 {
    protocol::PORT
}

impl Config {
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        let mut config: Self =
            serde_json::from_slice(bytes).map_err(|_| "Invalid bridge configuration JSON")?;
        config.host = config.host.trim().to_owned();
        if config.host.is_empty() {
            config.host = default_host();
        }
        config.token = config.token.trim().to_owned();
        if config.token.is_empty() || config.port == 0 {
            return Err("A pairing token and nonzero port are required".into());
        }
        config.fingerprint()?;
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::from_json(&fs::read(path)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let directory = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(directory)?;
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut temp, self)?;
        temp.write_all(b"\n")?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }

    fn fingerprint(&self) -> Result<[u8; 32]> {
        let compact: String = self
            .certificate_sha256
            .chars()
            .filter(|c| *c != ':' && !c.is_ascii_whitespace())
            .collect();
        let mut fingerprint = [0; 32];
        hex::decode_to_slice(compact, &mut fingerprint)
            .map_err(|_| "Expected a 32-byte SHA-256 certificate fingerprint")?;
        Ok(fingerprint)
    }
}

pub fn default_config_path() -> Result<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    };
    Ok(base
        .ok_or("Could not locate the user configuration directory")?
        .join("PiKeyboardBridge/config.json"))
}

pub type Session = Wire<TlsStream<TcpStream>>;

pub fn probe(config: &Config, host_override: Option<&str>) -> Result<Status> {
    let mut wire = authenticate(config, host_override)?;
    wire.wait(protocol::HANDSHAKE).map_err(|error| {
        format!("The Pi closed the session or did not return status. Check pairing and close any other sender. {error}").into()
    })
}

pub fn authenticate(config: &Config, host_override: Option<&str>) -> Result<Session> {
    let host = host_override.unwrap_or(&config.host);
    let mut wire = connect(host, config.port, &config.fingerprint()?)?;
    wire.send(&Command::Auth {
        token: config.token.clone(),
    })?;
    Ok(wire)
}

pub fn pair(host: &str, code: &str) -> Result<Config> {
    let code = SetupCode::decode(code)?;
    let host = if host.trim().is_empty() {
        "auto"
    } else {
        host.trim()
    };
    let mut wire = connect(host, code.port, &code.fingerprint)?;
    wire.send(&Command::Pair {
        secret: hex::encode(code.secret),
    })?;
    match wire.wait(protocol::HANDSHAKE)? {
        PairReply::Paired { token } if !token.is_empty() => Ok(Config {
            host: host.to_owned(),
            port: code.port,
            token,
            certificate_sha256: hex::encode(code.fingerprint),
            mac_book_modifier_placement: false,
        }),
        _ => Err("Setup code rejected. Generate a new code on the Pi".into()),
    }
}

fn connect(host: &str, port: u16, fingerprint: &[u8; 32]) -> Result<Session> {
    // The self-signed Pi's saved SHA-256 leaf pin is checked before any protocol message.
    let connector = TlsConnector::builder()
        .min_protocol_version(Some(Protocol::Tlsv12))
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .use_sni(false)
        .build()?;
    let auto = host.eq_ignore_ascii_case("auto");
    let candidates: Vec<_> = if auto {
        protocol::discover()?
    } else {
        (host, port).to_socket_addrs()?.take(16).collect()
    };
    let mut last_error = None;
    for address in candidates {
        match connect_pinned(&connector, address, fingerprint) {
            Ok(stream) => return Ok(Wire::new(stream)),
            Err(error) => last_error = Some(error),
        }
    }
    if auto {
        return Err("Paired Pi not found on the LAN".into());
    }
    Err(last_error.unwrap_or_else(|| "The Pi address did not resolve".into()))
}

fn connect_pinned(
    connector: &TlsConnector,
    address: SocketAddr,
    fingerprint: &[u8; 32],
) -> Result<TlsStream<TcpStream>> {
    let tcp = TcpStream::connect_timeout(&address, protocol::HANDSHAKE)?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(protocol::HANDSHAKE))?;
    tcp.set_write_timeout(Some(protocol::HANDSHAKE))?;
    let stream = connector.connect("pi-keyboard-bridge", tcp)?;
    let certificate = stream
        .peer_certificate()?
        .ok_or("The Pi sent no certificate")?;
    let observed: [u8; 32] = Sha256::digest(certificate.to_der()?).into();
    if !bool::from(observed.ct_eq(fingerprint)) {
        return Err("The Pi certificate differs from the saved pairing".into());
    }
    stream.get_ref().set_read_timeout(Some(protocol::IO_POLL))?;
    stream
        .get_ref()
        .set_write_timeout(Some(Duration::from_millis(250)))?;
    Ok(stream)
}

pub fn is_missing(error: &(dyn std::error::Error + 'static)) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_pairing_and_placement_round_trip() -> Result<()> {
        let json = serde_json::json!({
            "Token": "placeholder",
            "CertificateSha256": (["AB"; 32].join(":"))
        });
        let mut config = Config::from_json(&serde_json::to_vec(&json)?)?;
        assert_eq!((config.host.as_str(), config.port), ("auto", 24850));
        assert_eq!(config.fingerprint()?, [0xab; 32]);
        assert!(!config.mac_book_modifier_placement);
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("config.json");
        config.save(&path)?;
        config.mac_book_modifier_placement = true;
        config.save(&path)?;
        assert!(Config::load(&path)?.mac_book_modifier_placement);
        Ok(())
    }
}
