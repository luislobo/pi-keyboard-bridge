use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    thread,
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub const PORT: u16 = 24850;
pub const DISCOVERY_PORT: u16 = 24851;
pub const FRAME_LIMIT: usize = 4096;
pub const IO_POLL: Duration = Duration::from_millis(20);
pub const HEARTBEAT: Duration = Duration::from_millis(100);
pub const WATCHDOG: Duration = Duration::from_millis(800);
pub const HANDSHAKE: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Target {
    #[default]
    #[serde(rename = "windows")]
    Local,
    #[serde(rename = "mac")]
    Usb,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Auth {
        token: String,
    },
    Pair {
        secret: String,
    },
    Ping,
    Select {
        target: Target,
    },
    Release,
    Key {
        report: [u8; 8],
    },
    Mouse {
        #[serde(default)]
        buttons: u8,
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
        #[serde(default)]
        wheel: i32,
        #[serde(default)]
        pan: i32,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename = "status")]
pub struct Status {
    pub target: Target,
    pub ready: bool,
    pub connected: bool,
    pub fault: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
}

pub fn valid_boot_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PairReply {
    Paired { token: String },
    PairDenied,
}

pub struct SetupCode {
    pub fingerprint: [u8; 32],
    pub secret: [u8; 24],
    pub port: u16,
}

impl SetupCode {
    pub fn decode(text: &str) -> Result<Self> {
        let text = text
            .trim()
            .strip_prefix("PIKB1.")
            .ok_or("Paste the complete Pi setup code")?;
        if text.len() != 78 {
            return Err("Paste the complete Pi setup code".into());
        }
        let data = URL_SAFE_NO_PAD
            .decode(text)
            .map_err(|_| "Malformed Pi setup code")?;
        let (fingerprint, rest) = data.split_at(32);
        let (secret, port) = rest.split_at(24);
        let port = u16::from_be_bytes(port.try_into()?);
        if port == 0 {
            return Err("Invalid setup code port".into());
        }
        Ok(Self {
            fingerprint: fingerprint.try_into()?,
            secret: secret.try_into()?,
            port,
        })
    }

    pub fn encode(&self) -> String {
        let mut data = Vec::from(self.fingerprint);
        data.extend_from_slice(&self.secret);
        data.extend_from_slice(&self.port.to_be_bytes());
        format!("PIKB1.{}", URL_SAFE_NO_PAD.encode(data))
    }
}

pub struct Wire<S> {
    stream: S,
    buffer: Vec<u8>,
}

impl<S: Read + Write> Wire<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            buffer: Vec::new(),
        }
    }

    pub fn send(&mut self, value: &impl Serialize) -> Result<()> {
        let mut frame = serde_json::to_vec(value)?;
        frame.push(b'\n');
        self.stream.write_all(&frame)?;
        self.stream.flush()?;
        Ok(())
    }

    pub fn poll<T: DeserializeOwned>(&mut self) -> Result<Option<T>> {
        if let Some(index) = self.buffer.iter().position(|&byte| byte == b'\n') {
            let value = serde_json::from_slice(&self.buffer[..index])
                .map_err(|_| "Invalid bridge protocol message")?;
            self.buffer.drain(..=index);
            return Ok(Some(value));
        }
        let mut incoming = [0; 1024];
        let available = (FRAME_LIMIT - self.buffer.len()).min(incoming.len());
        if available == 0 {
            return Err("Bridge protocol message too large".into());
        }
        match self.stream.read(&mut incoming[..available]) {
            Ok(0) => Err("Peer closed the connection".into()),
            Ok(count) => {
                self.buffer.extend_from_slice(&incoming[..count]);
                if self.buffer.contains(&b'\n') {
                    return self.poll();
                }
                Ok(None)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn wait<T: DeserializeOwned>(&mut self, timeout: Duration) -> Result<T> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(value) = self.poll()? {
                return Ok(value);
            }
        }
        Err("Bridge response timed out".into())
    }
}

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "Could not generate secure random bytes")?;
    Ok(bytes)
}

pub fn discover() -> Result<Vec<SocketAddr>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    let nonce = random::<16>()?;
    let mut request = [0; 23];
    request[..7].copy_from_slice(b"PIKB/1?");
    request[7..].copy_from_slice(&nonce);
    socket.send_to(&request, (Ipv4Addr::BROADCAST, DISCOVERY_PORT))?;

    let deadline = Instant::now() + HANDSHAKE;
    let mut candidates = Vec::new();
    let mut buffer = [0; 256];
    while candidates.len() < 16 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        socket.set_read_timeout(Some(remaining.max(Duration::from_millis(1))))?;
        let (length, mut address) = match socket.recv_from(&mut buffer) {
            Ok(packet) => packet,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                break;
            }
            Err(e) => return Err(e.into()),
        };
        let reply = &buffer[..length];
        if reply.len() != 25 || !reply.starts_with(b"PIKB/1!") || reply[7..23] != nonce {
            continue;
        }
        address.set_port(u16::from_be_bytes([reply[23], reply[24]]));
        if address.port() != 0 && !candidates.contains(&address) {
            candidates.push(address);
        }
    }
    Ok(candidates)
}

pub fn advertise(socket: &UdpSocket, port: u16, stopping: impl Fn() -> bool) {
    let mut buffer = [0; 256];
    while !stopping() {
        match socket.recv_from(&mut buffer) {
            Ok((23, peer)) if &buffer[..7] == b"PIKB/1?" => {
                let mut reply = [0; 25];
                reply[..7].copy_from_slice(b"PIKB/1!");
                reply[7..23].copy_from_slice(&buffer[7..23]);
                reply[23..].copy_from_slice(&port.to_be_bytes());
                let _ = socket.send_to(&reply, peer);
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => thread::sleep(IO_POLL),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_code_round_trip() -> Result<()> {
        let code = SetupCode {
            fingerprint: [1; 32],
            secret: [2; 24],
            port: PORT,
        };
        let text = code.encode();
        assert_eq!(text.len(), 84);
        let decoded = SetupCode::decode(&text)?;
        assert_eq!(decoded.fingerprint, code.fingerprint);
        assert_eq!(decoded.secret, code.secret);
        assert_eq!(decoded.port, PORT);
        Ok(())
    }

    #[test]
    fn reads_multiple_frames_and_rejects_an_overlong_frame() -> Result<()> {
        let source = io::Cursor::new(b"{\"type\":\"ping\"}\n{\"type\":\"release\"}\n".to_vec());
        let mut wire = Wire::new(source);
        assert!(matches!(wire.poll::<Command>()?, Some(Command::Ping)));
        assert!(matches!(wire.poll::<Command>()?, Some(Command::Release)));
        let mut wire = Wire::new(io::Cursor::new(vec![b' '; FRAME_LIMIT + 1]));
        assert!(wire.wait::<Command>(IO_POLL).is_err());
        Ok(())
    }
}
