use native_tls::{Protocol, TlsConnector, TlsStream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::error::Error;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const TIMEOUT: Duration = Duration::from_millis(1500);
const DISCOVERY_PORT: u16 = 24851;
const MAX_CANDIDATES: usize = 16;
const STATUS_LIMIT: u64 = 4096;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Config {
    #[serde(default = "default_host")]
    host: String,
    #[serde(default = "default_port")]
    port: u16,
    token: String,
    certificate_sha256: String,
    #[serde(default)]
    pub mac_book_modifier_placement: bool,
}

fn default_host() -> String {
    "auto".into()
}

fn default_port() -> u16 {
    24850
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

#[derive(Deserialize, Serialize, Debug)]
pub struct Status {
    #[serde(rename = "type")]
    kind: String,
    pub target: String,
    pub ready: bool,
    pub connected: bool,
    pub fault: String,
}

#[derive(Serialize)]
struct Auth<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    token: &'a str,
}

pub fn probe(config: &Config, host_override: Option<&str>) -> Result<Status> {
    let host = host_override.unwrap_or(&config.host);
    let auto = host.eq_ignore_ascii_case("auto");
    let fingerprint = config.fingerprint()?;
    let connector = TlsConnector::builder()
        .min_protocol_version(Some(Protocol::Tlsv12))
        // Pi certificates are self-signed. connect_pinned verifies the leaf
        // before returning a stream that can send the pairing token.
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .use_sni(false)
        .build()?;

    let candidates: Vec<_> = if auto {
        discover()?
    } else {
        (host, config.port)
            .to_socket_addrs()?
            .take(MAX_CANDIDATES)
            .collect()
    };
    let mut last_error = None;
    for address in candidates {
        match connect_pinned(&connector, address, &fingerprint) {
            Ok(stream) => return authenticated_status(stream, &config.token),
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
    let tcp = TcpStream::connect_timeout(&address, TIMEOUT)?;
    tcp.set_read_timeout(Some(TIMEOUT))?;
    tcp.set_write_timeout(Some(TIMEOUT))?;
    let stream = connector.connect("pi-keyboard-bridge", tcp)?;
    let certificate = stream
        .peer_certificate()?
        .ok_or("The Pi sent no certificate")?;
    let observed: [u8; 32] = Sha256::digest(certificate.to_der()?).into();
    if &observed != fingerprint {
        return Err("The Pi certificate differs from the saved pairing".into());
    }
    Ok(stream)
}

fn authenticated_status(mut stream: TlsStream<TcpStream>, token: &str) -> Result<Status> {
    serde_json::to_writer(
        &mut stream,
        &Auth {
            kind: "auth",
            token,
        },
    )?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    let mut response = Vec::new();
    BufReader::new(stream)
        .take(STATUS_LIMIT)
        .read_until(b'\n', &mut response)?;
    if response.is_empty() {
        return Err("The Pi closed the session. Check pairing and close any other sender".into());
    }
    if response.last() != Some(&b'\n') {
        return Err("The Pi returned an incomplete or oversized status".into());
    }
    let status: Status = serde_json::from_slice(&response).map_err(|_| "Invalid Pi status")?;
    if status.kind != "status" {
        return Err("Expected a Pi status message".into());
    }
    Ok(status)
}

fn discover() -> Result<Vec<SocketAddr>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|_| "Could not generate a discovery nonce")?;
    let mut request = [0; 23];
    request[..7].copy_from_slice(b"PIKB/1?");
    request[7..].copy_from_slice(&nonce);
    socket.send_to(&request, (Ipv4Addr::BROADCAST, DISCOVERY_PORT))?;

    let deadline = Instant::now() + TIMEOUT;
    let mut candidates = Vec::new();
    let mut buffer = [0; 256];
    while candidates.len() < MAX_CANDIDATES {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        socket.set_read_timeout(Some(remaining.max(Duration::from_millis(1))))?;
        let (length, mut address) = match socket.recv_from(&mut buffer) {
            Ok(packet) => packet,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                break;
            }
            Err(error) => return Err(error.into()),
        };
        if let Some(port) = discovery_port(&buffer[..length], &nonce) {
            address.set_port(port);
            if !candidates.contains(&address) {
                candidates.push(address);
            }
        }
    }
    Ok(candidates)
}

fn discovery_port(reply: &[u8], nonce: &[u8; 16]) -> Option<u16> {
    if reply.len() != 25 || !reply.starts_with(b"PIKB/1!") || &reply[7..23] != nonce {
        return None;
    }
    let port = u16::from_be_bytes([reply[23], reply[24]]);
    (port != 0).then_some(port)
}

/// Apply the desktop MacBook placement setting to a USB HID modifier byte.
pub fn map_modifiers(modifiers: u8, macbook_placement: bool) -> u8 {
    if !macbook_placement {
        return modifiers;
    }
    const ALT: u8 = 0b0100_0100;
    const GUI: u8 = 0b1000_1000;
    (modifiers & !(ALT | GUI)) | ((modifiers & ALT) << 1) | ((modifiers & GUI) >> 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_existing_pairing_and_defaults() {
        let mut config = serde_json::json!({
            "Token": "placeholder",
            "CertificateSha256": format!(" {}", ["AB"; 32].join(":"))
        });
        let parsed = Config::from_json(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert_eq!((parsed.host.as_str(), parsed.port), ("auto", 24850));
        assert_eq!(parsed.fingerprint().unwrap(), [0xab; 32]);
        assert!(!parsed.mac_book_modifier_placement);
        config["MacBookModifierPlacement"] = true.into();
        let parsed = Config::from_json(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(parsed.mac_book_modifier_placement);
        config["CertificateSha256"] = "not a fingerprint".into();
        assert!(Config::from_json(&serde_json::to_vec(&config).unwrap()).is_err());
    }

    #[test]
    fn accepts_only_matching_discovery_replies() {
        let mut reply = b"PIKB/1!".to_vec();
        reply.extend_from_slice(&[7; 16]);
        reply.extend_from_slice(&24850_u16.to_be_bytes());
        assert_eq!(discovery_port(&reply, &[7; 16]), Some(24850));
        assert_eq!(discovery_port(&reply, &[8; 16]), None);
        assert_eq!(discovery_port(&reply[..24], &[7; 16]), None);
        reply[23..].fill(0);
        assert_eq!(discovery_port(&reply, &[7; 16]), None);
    }

    #[test]
    fn maps_both_sides_and_preserves_chords_and_release() {
        assert_eq!(map_modifiers(0x27, true), 0x2b);
        assert_eq!(map_modifiers(0x48, true), 0x84);
        assert_eq!(map_modifiers(0, true), 0);
        for modifiers in 0..=255 {
            assert_eq!(map_modifiers(modifiers, false), modifiers);
            assert_eq!(
                map_modifiers(map_modifiers(modifiers, true), true),
                modifiers
            );
        }
    }
}
