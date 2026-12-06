use crate::hardware::{Controls, Gadget, Usb};
use crate::setup::{ReceiverConfig, consume_code};
use pi_bridge::protocol::{self, Command, PairReply, Result, Status, Target, Wire};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::{
    fs,
    net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

struct Bridge<U> {
    usb: U,
    owner: Option<Instant>,
    target: Target,
    pending_release: bool,
    fault: bool,
    boot_id: Option<String>,
}

impl<U: Usb> Bridge<U> {
    fn new(usb: U) -> Self {
        Self {
            usb,
            owner: None,
            target: Target::Local,
            pending_release: true,
            fault: false,
            boot_id: fs::read_to_string("/proc/sys/kernel/random/boot_id")
                .ok()
                .map(|id| id.trim().to_owned())
                .filter(|id| protocol::valid_boot_id(id)),
        }
    }

    fn ready(&self) -> bool {
        self.usb.configured() && !self.pending_release && !self.fault
    }

    fn status(&self) -> Status {
        Status {
            target: self.target,
            ready: self.ready(),
            connected: self.owner.is_some(),
            fault: if self.fault {
                "USB HID write failed".into()
            } else {
                String::new()
            },
            boot_id: self.boot_id.clone(),
        }
    }

    fn release(&mut self) {
        self.pending_release = true;
        if !self.usb.configured() {
            self.usb.reset();
            return;
        }
        self.fault = self
            .usb
            .key(&[0; 8])
            .and_then(|_| self.usb.mouse(&[0; 7]))
            .is_err();
        self.pending_release = self.fault;
        if self.fault {
            self.usb.reset();
        }
    }

    fn select(&mut self, target: Target) {
        if target != self.target
            && (target == Target::Local || (self.owner.is_some() && self.ready()))
        {
            self.target = Target::Local;
            self.release();
            if target == Target::Usb && self.ready() {
                self.target = Target::Usb;
            }
        }
    }

    fn update(&mut self) {
        if !self.usb.configured() {
            self.pending_release = true;
            self.usb.reset();
        }
        if self.target == Target::Usb
            && (!self.ready()
                || self
                    .owner
                    .is_none_or(|seen| seen.elapsed() >= protocol::WATCHDOG))
        {
            self.select(Target::Local);
        } else if self.pending_release {
            self.release();
        }
    }

    fn handle(&mut self, msg: Command) -> Result<()> {
        let result = match msg {
            Command::Ping => Ok(()),
            Command::Select { target } => {
                self.select(target);
                Ok(())
            }
            Command::Release => {
                self.release();
                Ok(())
            }
            Command::Key { report } if report[1] == 0 => {
                if self.target == Target::Usb && self.ready() {
                    self.usb.key(&report)
                } else {
                    Ok(())
                }
            }
            Command::Mouse {
                buttons,
                dx,
                dy,
                wheel,
                pan,
            } if buttons <= 31
                && [dx, dy, wheel, pan]
                    .iter()
                    .all(|x| x.unsigned_abs() <= 100_000) =>
            {
                if self.target == Target::Usb && self.ready() {
                    let deadline = Instant::now() + Duration::from_millis(80);
                    mouse_reports(buttons, [dx, dy, wheel, pan]).try_for_each(|report| {
                        if Instant::now() >= deadline {
                            return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
                        }
                        self.usb.mouse(&report)
                    })
                } else {
                    Ok(())
                }
            }
            _ => return Err("Invalid input message".into()),
        };
        if result.is_err() {
            self.pending_release = true;
            self.fault = true;
            self.target = Target::Local;
            self.usb.reset();
        }
        Ok(())
    }
}

fn mouse_reports(buttons: u8, mut remaining: [i32; 4]) -> impl Iterator<Item = [u8; 7]> {
    let mut first = true;
    std::iter::from_fn(move || {
        if !first && remaining == [0; 4] {
            return None;
        }
        first = false;
        let [x, y, wheel, pan] = remaining;
        let parts = [
            x.clamp(-32767, 32767),
            y.clamp(-32767, 32767),
            wheel.clamp(-127, 127),
            pan.clamp(-127, 127),
        ];
        for (total, sent) in remaining.iter_mut().zip(parts) {
            *total -= sent;
        }
        let [xl, xh] = (parts[0] as i16).to_le_bytes();
        let [yl, yh] = (parts[1] as i16).to_le_bytes();
        Some([buttons, xl, xh, yl, yh, parts[2] as u8, parts[3] as u8])
    })
}

pub fn serve(config_path: PathBuf, config: ReceiverConfig, headless: bool) -> Result<()> {
    let config = Arc::new(config);
    let tls = Arc::new(config.tls()?);
    let listener = TcpListener::bind((config.bind.as_str(), config.port))?;
    listener.set_nonblocking(true)?;
    let bridge = Arc::new(Mutex::new(Bridge::new(Gadget::default())));
    let stopped = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&stopped);
    ctrlc::set_handler(move || signal.store(true, Relaxed))?;

    if config.discovery && config.bind == "0.0.0.0" {
        match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, protocol::DISCOVERY_PORT)) {
            Ok(socket) => {
                socket.set_read_timeout(Some(Duration::from_millis(250)))?;
                let stopped = Arc::clone(&stopped);
                let port = config.port;
                thread::spawn(move || protocol::advertise(&socket, port, || stopped.load(Relaxed)));
            }
            Err(error) => eprintln!("LAN discovery unavailable: {error}"),
        }
    }

    let mut controls = (!headless).then(Controls::open);
    let sessions = Arc::new(AtomicUsize::new(0));
    println!("Listening with TLS on {}", listener.local_addr()?);
    while !stopped.load(Relaxed) {
        if let Some(controls) = &mut controls {
            let (status, selection) = {
                let mut state = bridge.lock().unwrap();
                state.update();
                (state.status(), controls.selection(state.target))
            };
            if let Some(target) = selection {
                bridge.lock().unwrap().select(target);
            }
            controls.render(status);
        } else {
            bridge.lock().unwrap().update();
        }

        match listener.accept() {
            Ok((tcp, _)) if sessions.load(Relaxed) < 16 => {
                sessions.fetch_add(1, Relaxed);
                let context = (
                    Arc::clone(&config),
                    config_path.clone(),
                    Arc::clone(&tls),
                    Arc::clone(&bridge),
                    Arc::clone(&stopped),
                    Arc::clone(&sessions),
                );
                thread::spawn(move || {
                    let (config, path, tls, bridge, stopped, sessions) = context;
                    let _ = session(tcp, &path, &config.token, tls, &bridge, &stopped);
                    sessions.fetch_sub(1, Relaxed);
                });
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(protocol::IO_POLL)
            }
            Err(e) => return Err(e.into()),
        }
    }
    {
        let mut state = bridge.lock().unwrap();
        state.owner = None;
        state.target = Target::Local;
        state.release();
    }
    Ok(())
}

fn session<U: Usb>(
    mut tcp: TcpStream,
    config: &Path,
    token: &str,
    tls: Arc<ServerConfig>,
    bridge: &Mutex<Bridge<U>>,
    stopped: &AtomicBool,
) -> Result<()> {
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(protocol::IO_POLL))?;
    tcp.set_write_timeout(Some(Duration::from_millis(250)))?;
    let mut tls = ServerConnection::new(tls)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while tls.is_handshaking() {
        if Instant::now() >= deadline || stopped.load(Relaxed) {
            return Err("TLS handshake timed out".into());
        }
        match tls.complete_io(&mut tcp) {
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) => {}
            Err(e) => return Err(e.into()),
        }
    }
    let mut wire = Wire::new(StreamOwned::new(tls, tcp));
    match wire.wait(Duration::from_secs(3))? {
        Command::Pair { secret } => {
            let reply = if consume_code(config, &secret) {
                PairReply::Paired {
                    token: token.to_owned(),
                }
            } else {
                PairReply::PairDenied
            };
            return wire.send(&reply);
        }
        Command::Auth { token: offered }
            if bool::from(offered.as_bytes().ct_eq(token.as_bytes())) => {}
        _ => return Ok(()),
    }
    {
        let mut state = bridge.lock().unwrap();
        if state.owner.is_some() || stopped.load(Relaxed) {
            return Ok(());
        }
        state.owner = Some(Instant::now());
    }
    let result = active_session(&mut wire, bridge, stopped);
    let mut state = bridge.lock().unwrap();
    state.owner = None;
    state.target = Target::Local;
    state.release();
    result
}

fn active_session<U: Usb>(
    wire: &mut Wire<StreamOwned<ServerConnection, TcpStream>>,
    bridge: &Mutex<Bridge<U>>,
    stopped: &AtomicBool,
) -> Result<()> {
    let mut sent = None;
    loop {
        let now = Instant::now();
        if stopped.load(Relaxed) {
            return Ok(());
        }
        let status = {
            let state = bridge.lock().unwrap();
            if state
                .owner
                .is_none_or(|seen| now.saturating_duration_since(seen) >= protocol::WATCHDOG)
            {
                return Ok(());
            }
            sent.is_none_or(|last| now - last >= protocol::HEARTBEAT)
                .then(|| state.status())
        };
        if let Some(status) = status {
            wire.send(&status)?;
            sent = Some(now);
        }
        if let Some(message) = wire.poll()? {
            let mut state = bridge.lock().unwrap();
            if stopped.load(Relaxed)
                || state
                    .owner
                    .is_none_or(|seen| seen.elapsed() >= protocol::WATCHDOG)
            {
                return Ok(());
            }
            state.handle(message)?;
            state.owner = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[derive(Default)]
    struct FakeUsb {
        attached: bool,
        keys: Vec<[u8; 8]>,
    }
    impl Usb for FakeUsb {
        fn configured(&self) -> bool {
            self.attached
        }
        fn key(&mut self, report: &[u8; 8]) -> io::Result<()> {
            self.keys.push(*report);
            Ok(())
        }
        fn mouse(&mut self, _: &[u8; 7]) -> io::Result<()> {
            Ok(())
        }
        fn reset(&mut self) {}
    }

    #[test]
    fn disconnect_and_heartbeat_expiry_return_to_local_and_release_keys() -> Result<()> {
        let mut bridge = Bridge::new(FakeUsb {
            attached: true,
            ..Default::default()
        });
        bridge.update();
        bridge.select(Target::Usb);
        assert_eq!(bridge.target, Target::Local);
        bridge.owner = Some(Instant::now());
        bridge.select(Target::Usb);
        assert_eq!(bridge.target, Target::Usb);
        bridge.handle(Command::Key {
            report: [0, 0, 4, 0, 0, 0, 0, 0],
        })?;
        assert_eq!(bridge.usb.keys.last().unwrap()[2], 4);
        bridge.owner = Some(Instant::now() - protocol::WATCHDOG);
        bridge.update();
        assert_eq!(bridge.target, Target::Local);
        assert_eq!(bridge.usb.keys.last(), Some(&[0; 8]));
        Ok(())
    }

    #[test]
    fn splits_relative_motion_and_scroll_without_losing_distance() {
        let reports: Vec<_> = mouse_reports(7, [65536, -32768, 200, -3]).collect();
        assert_eq!(reports.len(), 3);
        assert!(reports.iter().all(|report| report[0] == 7));
        assert_eq!(
            reports
                .iter()
                .map(|r| i16::from_le_bytes([r[1], r[2]]) as i32)
                .sum::<i32>(),
            65536
        );
        assert_eq!(reports.iter().map(|r| r[5] as i8 as i32).sum::<i32>(), 200);
        assert_eq!(mouse_reports(0, [0; 4]).count(), 1);
    }

    #[cfg(feature = "client")]
    #[test]
    fn rust_sender_pairs_and_forwards_to_receiver_over_tls() -> Result<()> {
        use crate::setup::{initialize, issue_code};
        use pi_bridge::client;

        let folder = tempfile::tempdir()?;
        let path = folder.path().join("config.json");
        initialize(&path)?;
        let mut config = ReceiverConfig::load(&path)?;
        let tls = Arc::new(config.tls()?);
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        config.port = listener.local_addr()?.port();
        let code = issue_code(&path, &config)?;
        let bridge = Arc::new(Mutex::new(Bridge::new(FakeUsb {
            attached: true,
            ..FakeUsb::default()
        })));
        bridge.lock().unwrap().update();
        let shared = Arc::clone(&bridge);
        let server = thread::spawn(move || -> Result<()> {
            let stop = AtomicBool::new(false);
            let deadline = Instant::now() + Duration::from_secs(5);
            for _ in 0..3 {
                let tcp = loop {
                    match listener.accept() {
                        Ok((tcp, _)) => break tcp,
                        Err(e)
                            if e.kind() == io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(protocol::IO_POLL);
                        }
                        Err(e) => return Err(e.into()),
                    }
                };
                let _ = session(tcp, &path, &config.token, Arc::clone(&tls), &shared, &stop);
            }
            Ok(())
        });

        let paired = client::pair("127.0.0.1", &code)?;
        assert!(client::pair("127.0.0.1", &code).is_err());
        let mut wire = client::authenticate(&paired, None)?;
        assert!(wire.wait::<Status>(protocol::HANDSHAKE)?.ready);
        wire.send(&Command::Select {
            target: Target::Usb,
        })?;
        assert_eq!(
            wire.wait::<Status>(protocol::HANDSHAKE)?.target,
            Target::Usb
        );
        let report = [0, 0, 4, 0, 0, 0, 0, 0];
        wire.send(&Command::Key { report })?;
        // The next status confirms the receiver processed the report before disconnect.
        assert_eq!(
            wire.wait::<Status>(protocol::HANDSHAKE)?.target,
            Target::Usb
        );
        assert_eq!(bridge.lock().unwrap().usb.keys.last(), Some(&report));
        drop(wire);
        server.join().unwrap()?;
        let state = bridge.lock().unwrap();
        assert_eq!(state.target, Target::Local);
        assert_eq!(state.usb.keys.last(), Some(&[0; 8]));
        Ok(())
    }
}
