use font8x8::{BASIC_FONTS, UnicodeFonts};
use memmap2::{MmapMut, MmapOptions};
use pi_bridge::protocol::{Result, Status, Target};
use rppal::gpio::{Gpio, InputPin};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    net::UdpSocket,
    os::fd::AsRawFd,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub trait Usb {
    fn configured(&self) -> bool;
    fn key(&mut self, report: &[u8; 8]) -> io::Result<()>;
    fn mouse(&mut self, report: &[u8; 7]) -> io::Result<()>;
    fn reset(&mut self);
}

#[derive(Default)]
pub struct Gadget {
    keyboard: Option<File>,
    mouse: Option<File>,
}

fn report(device: &mut Option<File>, path: &str, bytes: &[u8]) -> io::Result<()> {
    if device.is_none() {
        *device = Some(
            OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(path)?,
        );
    }
    let mut device = device.as_ref().unwrap();
    let deadline = Instant::now() + Duration::from_millis(40);
    loop {
        match device.write(bytes) {
            Ok(n) if n == bytes.len() => return Ok(()),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "Incomplete HID report",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(e) => return Err(e),
        }
    }
}

impl Usb for Gadget {
    fn configured(&self) -> bool {
        Path::new("/dev/hidg0").exists()
            && Path::new("/dev/hidg1").exists()
            && fs::read_dir("/sys/class/udc")
                .into_iter()
                .flatten()
                .flatten()
                .any(|entry| {
                    fs::read_to_string(entry.path().join("state"))
                        .is_ok_and(|value| value.trim() == "configured")
                })
    }

    fn key(&mut self, bytes: &[u8; 8]) -> io::Result<()> {
        report(&mut self.keyboard, "/dev/hidg0", bytes)
    }
    fn mouse(&mut self, bytes: &[u8; 7]) -> io::Result<()> {
        report(&mut self.mouse, "/dev/hidg1", bytes)
    }
    fn reset(&mut self) {
        self.keyboard = None;
        self.mouse = None;
    }
}

type Button = (InputPin, Option<Target>, bool);

pub struct Controls {
    buttons: Vec<Button>,
    last_press: Option<Instant>,
    display: Option<Display>,
    shown: Option<Status>,
    address: String,
    last_address: Instant,
}

impl Controls {
    pub fn open() -> Self {
        let buttons = match open_buttons() {
            Ok(buttons) => buttons,
            Err(e) => {
                eprintln!("Waveshare buttons unavailable: {e}");
                Vec::new()
            }
        };
        let display = match Display::open() {
            Ok(display) => Some(display),
            Err(e) => {
                eprintln!("Waveshare display unavailable: {e}");
                None
            }
        };
        Self {
            buttons,
            last_press: None,
            display,
            shown: None,
            address: ip_address(),
            last_address: Instant::now(),
        }
    }

    pub fn selection(&mut self, current: Target) -> Option<Target> {
        let mut selection = None;
        for (pin, action, previous) in &mut self.buttons {
            let down = pin.is_low();
            if down
                && !*previous
                && self
                    .last_press
                    .is_none_or(|time| time.elapsed() >= Duration::from_millis(180))
            {
                self.last_press = Some(Instant::now());
                selection = Some(action.unwrap_or(if current == Target::Local {
                    Target::Usb
                } else {
                    Target::Local
                }));
            }
            *previous = down;
        }
        selection
    }

    pub fn render(&mut self, status: Status) {
        let Some(display) = &mut self.display else {
            return;
        };
        if self.last_address.elapsed() >= Duration::from_secs(10) {
            self.last_address = Instant::now();
            let address = ip_address();
            if address != self.address {
                self.address = address;
                self.shown = None;
            }
        }
        if self.shown.as_ref() != Some(&status) {
            display.render(&status, &self.address);
            self.shown = Some(status);
        }
    }
}

fn open_buttons() -> Result<Vec<Button>> {
    let gpio = Gpio::new()?;
    let local = Some(Target::Local);
    let usb = Some(Target::Usb);
    [
        (6, local),
        (5, local),
        (19, usb),
        (26, usb),
        (13, None),
        (21, local),
        (20, usb),
        (16, local),
    ]
    .into_iter()
    .map(|(number, target)| {
        let pin = gpio.get(number)?.into_input_pullup();
        let previous = pin.is_low();
        Ok((pin, target, previous))
    })
    .collect()
}

fn ip_address() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("192.0.2.1:9")?;
            socket.local_addr()
        })
        .map(|address| address.ip().to_string())
        .unwrap_or_else(|_| "NO NETWORK".into())
}

struct Display {
    mapped: MmapMut,
    pixels: Vec<u8>,
    stride: usize,
    offsets: [u32; 3],
    terminal: Option<File>,
}

impl Display {
    fn open() -> Result<Self> {
        let framebuffer = OpenOptions::new().read(true).write(true).open("/dev/fb0")?;
        let mut info = [0_u32; 40];
        // Linux fb_var_screeninfo consists of 40 32-bit fields (including fb_bitfield triples).
        if unsafe { libc::ioctl(framebuffer.as_raw_fd(), 0x4600, info.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let offsets = [info[8], info[11], info[14]];
        if info[..2] != [128, 128]
            || info[4..7] != [0, 0, 32]
            || [info[9], info[12], info[15]] != [8; 3]
            || offsets.iter().any(|offset| *offset > 24)
        {
            return Err("Expected the existing 128x128 32-bit Waveshare framebuffer".into());
        }
        let stride: usize = fs::read_to_string("/sys/class/graphics/fb0/stride")?
            .trim()
            .parse()?;
        if !(512..=4096).contains(&stride) {
            return Err("Unexpected framebuffer stride".into());
        }
        let length = stride * 128;
        // The validated kernel framebuffer geometry bounds all writes to this mapping.
        let mapped = unsafe { MmapOptions::new().len(length).map_mut(&framebuffer)? };
        let terminal = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY) // Keep getty's console hangups out of the receiver.
            .open("/dev/tty1")
            .ok()
            .filter(|tty| unsafe { libc::ioctl(tty.as_raw_fd(), 0x4b3a, 1) } == 0);
        Ok(Self {
            mapped,
            pixels: vec![0; length],
            stride,
            offsets,
            terminal,
        })
    }

    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, rgb: [u32; 3]) {
        let color = rgb
            .into_iter()
            .zip(self.offsets)
            .fold(0, |pixel, (c, offset)| pixel | (c << offset))
            .to_ne_bytes();
        for row in y..(y + h).min(128) {
            for col in x..(x + w).min(128) {
                let start = row * self.stride + col * 4;
                self.pixels[start..start + 4].copy_from_slice(&color);
            }
        }
    }

    fn text(&mut self, x: usize, y: usize, text: &str) {
        for (position, letter) in text.chars().enumerate() {
            if let Some(glyph) = BASIC_FONTS.get(letter) {
                for (row, bits) in glyph.into_iter().enumerate() {
                    for col in 0..8 {
                        if bits & (1 << col) != 0 {
                            self.rect(x + position * 8 + col, y + row, 1, 1, [230, 235, 245]);
                        }
                    }
                }
            }
        }
    }

    fn render(&mut self, status: &Status, address: &str) {
        self.rect(0, 0, 128, 128, [10, 15, 25]);
        self.text(4, 6, "PI KEY BRIDGE");
        self.rect(
            4,
            23,
            120,
            22,
            if status.target == Target::Local {
                [20, 91, 65]
            } else {
                [25, 35, 50]
            },
        );
        self.text(12, 30, "LOCAL");
        self.rect(
            4,
            50,
            120,
            22,
            if status.target == Target::Usb {
                [30, 88, 145]
            } else {
                [25, 35, 50]
            },
        );
        self.text(12, 57, "USB TARGET");
        self.text(
            4,
            81,
            if status.connected {
                "PC CONNECTED"
            } else {
                "PC OFFLINE"
            },
        );
        self.text(
            4,
            93,
            if status.ready {
                "USB READY"
            } else {
                "USB WAITING"
            },
        );
        self.text(4, 105, address);
        self.text(4, 117, "1:LOCAL  2:USB");
        self.mapped.copy_from_slice(&self.pixels);
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        if let Some(tty) = &self.terminal {
            // Restore console text mode when releasing this display.
            unsafe {
                libc::ioctl(tty.as_raw_fd(), 0x4b3a, 0);
            }
        }
    }
}
