#![cfg_attr(windows, windows_subsystem = "windows")]

use font8x8::{BASIC_FONTS, UnicodeFonts};
use pi_bridge::{
    client::{self, Config},
    keyboard_report,
    protocol::{self, Command, Result, Status, Target},
};
use sdl2::{
    event::{Event, WindowEvent},
    keyboard::{Keycode, Mod, Scancode},
    mouse::{MouseButton, MouseWheelDirection},
    pixels::Color,
    rect::Rect,
    render::Canvas,
    video::Window,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
#[path = "desktop/windows_input.rs"]
mod windows_input;
#[cfg(windows)]
#[path = "desktop/windows_tray.rs"]
mod windows_tray;

const SIZE: (u32, u32) = (704, 420);
const USE_USB: Area = Area(28, 154, 212, 44);
const USE_LOCAL: Area = Area(252, 154, 200, 44);
const SETTINGS: Area = Area(464, 154, 210, 44);
const HOST: Area = Area(28, 112, 648, 42);
const CODE: Area = Area(28, 190, 648, 42);
const APPLY: Area = Area(28, 262, 212, 44);
const SAVE: Area = Area(252, 262, 200, 44);
const BACK: Area = Area(464, 262, 210, 44);
const LAYOUT: Area = Area(28, 316, 648, 37);
const BG: Color = Color::RGB(16, 24, 39);
const FOREGROUND: Color = Color::RGB(232, 239, 250);
const SECONDARY: Color = Color::RGB(174, 192, 215);
const ACCENT: Color = Color::RGB(118, 231, 200);

#[derive(Clone, Copy)]
struct Area(i32, i32, u32, u32);

impl Area {
    fn rect(self) -> Rect {
        Rect::new(self.0, self.1, self.2, self.3)
    }
    fn contains_point(self, point: (i32, i32)) -> bool {
        self.rect().contains_point(point)
    }
}

#[derive(Clone, Default)]
struct View {
    status: Option<Status>,
    last_status: Option<Instant>,
    message: String,
}

struct Link {
    commands: SyncSender<Command>,
    view: Arc<Mutex<View>>,
    stopped: Arc<AtomicBool>,
}

impl Link {
    fn start(config: Config) -> Self {
        let (commands, incoming) = mpsc::sync_channel(128);
        let view = Arc::new(Mutex::new(View::default()));
        let stopped = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&view);
        let stop = Arc::clone(&stopped);
        thread::spawn(move || {
            while !stop.load(Relaxed) {
                *shared.lock().unwrap() = View {
                    message: "Connecting to Pi".into(),
                    ..View::default()
                };
                while incoming.try_recv().is_ok() {}
                if let Err(e) = run_session(&config, &incoming, &shared, &stop) {
                    *shared.lock().unwrap() = View {
                        message: e.to_string(),
                        ..View::default()
                    };
                }
                for _ in 0..10 {
                    if stop.load(Relaxed) {
                        return;
                    }
                    thread::sleep(protocol::HEARTBEAT);
                }
            }
        });
        Self {
            commands,
            view,
            stopped,
        }
    }

    fn send(&self, command: Command) {
        if self.commands.try_send(command).is_err() {
            // Drop the session instead of silently losing a key-up report.
            self.stopped.store(true, Relaxed);
        }
    }

    fn snapshot(&self) -> View {
        self.view.lock().unwrap().clone()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stopped.store(true, Relaxed);
    }
}

fn run_session(
    config: &Config,
    incoming: &Receiver<Command>,
    shared: &Mutex<View>,
    stopped: &AtomicBool,
) -> Result<()> {
    let mut wire = client::authenticate(config, None)?;
    let mut last_status = Instant::now();
    let mut last_ping = None;
    while !stopped.load(Relaxed) {
        if last_status.elapsed() >= protocol::WATCHDOG {
            return Err("Connection timed out. Check the Pi and close any other sender".into());
        }
        for command in incoming.try_iter().take(32) {
            wire.send(&command)?;
        }
        if last_ping.is_none_or(|last: Instant| last.elapsed() >= protocol::HEARTBEAT) {
            wire.send(&Command::Ping)?;
            last_ping = Some(Instant::now());
        }
        if let Some(status) = wire.poll()? {
            last_status = Instant::now();
            *shared.lock().unwrap() = View {
                status: Some(status),
                last_status: Some(last_status),
                message: "Connected to Pi".into(),
            };
        }
    }
    let _ = wire.send(&Command::Select {
        target: Target::Local,
    });
    Ok(())
}

struct Settings {
    host: String,
    code: String,
    field: Field,
    placement: bool,
    message: String,
    pending: Option<Receiver<Result<Config>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Host,
    Code,
}

impl Settings {
    fn new(config: Option<&Config>, message: String) -> Self {
        Self {
            host: config.map_or_else(|| "auto".into(), |c| c.host.clone()),
            code: String::new(),
            field: Field::Code,
            placement: config.is_some_and(|c| c.mac_book_modifier_placement),
            message,
            pending: None,
        }
    }

    fn input(&mut self) -> (&mut String, usize) {
        match self.field {
            Field::Host => (&mut self.host, 253),
            Field::Code => (&mut self.code, 96),
        }
    }

    fn append(&mut self, value: &str) {
        let (input, limit) = self.input();
        let remaining = limit.saturating_sub(input.len());
        input.extend(value.chars().filter(char::is_ascii_graphic).take(remaining));
    }

    fn start_pair(&mut self) {
        let (sender, result) = mpsc::sync_channel(1);
        let host = self.host.clone();
        let code = std::mem::take(&mut self.code);
        thread::spawn(move || {
            let _ = sender.send(client::pair(&host, &code));
        });
        self.pending = Some(result);
        self.message = "Pairing with Pi...".into();
    }

    fn change(
        &mut self,
        event: &Event,
        video: &sdl2::VideoSubsystem,
        config: Option<&Config>,
    ) -> Option<Option<Config>> {
        if self.pending.is_some() {
            return None;
        }
        match *event {
            Event::MouseButtonDown {
                mouse_btn: MouseButton::Left,
                x,
                y,
                ..
            } => {
                let point = (x, y);
                if HOST.contains_point(point) {
                    self.field = Field::Host;
                } else if CODE.contains_point(point) {
                    self.field = Field::Code;
                } else if APPLY.contains_point(point) {
                    self.start_pair();
                } else if SAVE.contains_point(point) {
                    if let Some(config) = config {
                        let mut config = config.clone();
                        config.host = if self.host.trim().is_empty() {
                            "auto".into()
                        } else {
                            self.host.trim().to_owned()
                        };
                        config.mac_book_modifier_placement = self.placement;
                        return Some(Some(config));
                    }
                    self.message = "Pair this sender before saving.".into();
                } else if BACK.contains_point(point) && config.is_some() {
                    return Some(None);
                } else if LAYOUT.contains_point(point) {
                    self.placement = !self.placement;
                }
            }
            Event::KeyDown {
                keycode: Some(Keycode::Escape),
                ..
            } if config.is_some() => return Some(None),
            Event::KeyDown {
                keycode: Some(Keycode::Return),
                ..
            } if !self.code.is_empty() => self.start_pair(),
            Event::KeyDown {
                keycode: Some(Keycode::Tab),
                ..
            } => {
                self.field = if self.field == Field::Host {
                    Field::Code
                } else {
                    Field::Host
                };
            }
            Event::KeyDown {
                keycode: Some(Keycode::Backspace),
                ..
            } => {
                self.input().0.pop();
            }
            Event::KeyDown {
                keycode: Some(Keycode::A),
                keymod,
                ..
            } if clipboard_shortcut(keymod) => self.input().0.clear(),
            Event::KeyDown {
                keycode: Some(Keycode::V),
                keymod,
                ..
            } if clipboard_shortcut(keymod) => match video.clipboard().clipboard_text() {
                Ok(value) => self.append(value.trim()),
                Err(_) => {
                    self.message = "Clipboard unavailable. Paste or type the setup code.".into()
                }
            },
            Event::TextInput { ref text, .. } => self.append(text),
            _ => {}
        }
        None
    }

    fn result(&mut self) -> Option<Config> {
        let pending = self.pending.as_ref()?;
        match pending.try_recv() {
            Ok(Ok(mut config)) => {
                config.mac_book_modifier_placement = self.placement;
                self.pending = None;
                Some(config)
            }
            Ok(Err(error)) => {
                self.message = error.to_string();
                self.pending = None;
                None
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.message = "Pairing stopped. Generate another setup code.".into();
                self.pending = None;
                None
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}

fn clipboard_shortcut(modifiers: Mod) -> bool {
    modifiers.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD | Mod::LGUIMOD | Mod::RGUIMOD)
}

struct Capture {
    active: bool,
    keys: BTreeSet<u8>,
    buttons: u8,
    local_requested: bool,
    #[cfg(windows)]
    windows: Option<windows_input::WindowsInput>,
}

impl Capture {
    fn new() -> Self {
        Self {
            active: false,
            keys: BTreeSet::new(),
            buttons: 0,
            local_requested: false,
            #[cfg(windows)]
            windows: None,
        }
    }

    fn set_active(&mut self, active: bool, mouse: &sdl2::mouse::MouseUtil) {
        if self.active != active {
            self.active = active;
            if !cfg!(windows) {
                mouse.set_relative_mouse_mode(active);
                mouse.show_cursor(!active);
            }
            #[cfg(windows)]
            if !active {
                self.windows = None;
            }
            self.keys.clear();
            self.buttons = 0;
        }
    }

    fn start(
        &mut self,
        mouse: &sdl2::mouse::MouseUtil,
        _link: &Link,
        _placement: bool,
    ) -> Result<()> {
        #[cfg(windows)]
        {
            self.windows = Some(windows_input::WindowsInput::start(_link, _placement)?);
        }
        self.set_active(true, mouse);
        Ok(())
    }

    fn local(&mut self, mouse: &sdl2::mouse::MouseUtil, link: &Link) {
        self.set_active(false, mouse);
        self.local_requested = true;
        link.send(Command::Select {
            target: Target::Local,
        });
    }

    fn motion(&self, link: &Link, dx: i32, dy: i32, wheel: i32, pan: i32) {
        link.send(Command::Mouse {
            buttons: self.buttons,
            dx: dx.clamp(-100000, 100000),
            dy: dy.clamp(-100000, 100000),
            wheel: wheel.clamp(-100000, 100000),
            pan: pan.clamp(-100000, 100000),
        });
    }

    fn input(&mut self, link: &Link, event: Event, placement: bool) {
        match event {
            Event::KeyDown {
                scancode: Some(code),
                repeat: false,
                ..
            }
            | Event::KeyUp {
                scancode: Some(code),
                ..
            } => {
                let Ok(usage) = u8::try_from(code as i32) else {
                    return;
                };
                let changed = if matches!(event, Event::KeyDown { .. }) {
                    self.keys.insert(usage)
                } else {
                    self.keys.remove(&usage)
                };
                if changed {
                    link.send(Command::Key {
                        report: keyboard_report(self.keys.iter().copied(), placement),
                    });
                }
            }
            Event::MouseMotion { xrel, yrel, .. } if xrel != 0 || yrel != 0 => {
                self.motion(link, xrel, yrel, 0, 0)
            }
            Event::MouseWheel {
                x, y, direction, ..
            } => {
                let direction = if direction == MouseWheelDirection::Flipped {
                    -1
                } else {
                    1
                };
                self.motion(
                    link,
                    0,
                    0,
                    y.saturating_mul(direction),
                    x.saturating_mul(direction),
                );
            }
            Event::MouseButtonDown { mouse_btn, .. } | Event::MouseButtonUp { mouse_btn, .. } => {
                let button = match mouse_btn {
                    MouseButton::Left => 1,
                    MouseButton::Right => 2,
                    MouseButton::Middle => 4,
                    MouseButton::X1 => 8,
                    MouseButton::X2 => 16,
                    _ => return,
                };
                if matches!(event, Event::MouseButtonDown { .. }) {
                    self.buttons |= button;
                } else {
                    self.buttons &= !button;
                }
                self.motion(link, 0, 0, 0, 0);
            }
            _ => {}
        }
    }
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let smoke = first.as_deref().is_some_and(|arg| arg == "--smoke-test");
    let path = if first.as_deref().is_some_and(|arg| arg == "--config") {
        PathBuf::from(args.next().ok_or("--config needs a file path")?)
    } else if first.is_some() && !smoke {
        return Err("Usage: pi-bridge-desktop [--config FILE]".into());
    } else {
        client::default_config_path()?
    };
    if args.next().is_some() {
        return Err("Unexpected desktop argument".into());
    }

    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let mouse = sdl.mouse();
    let window = video
        .window("Pi Keyboard Bridge", SIZE.0, SIZE.1)
        .position_centered()
        .build()?;
    let mut canvas = window.into_canvas().software().build()?;
    let mut events = sdl.event_pump()?;
    if smoke {
        draw_settings(&mut canvas, &Settings::new(None, String::new()), false);
        draw_home(&mut canvas, &View::default(), false, false);
        return Ok(());
    }
    #[cfg(windows)]
    let tray = windows_tray::Tray::new().ok().filter(|_| {
        // SDL otherwise adds Quit after Close when this is the only visible window.
        sdl2::hint::set("SDL_QUIT_ON_LAST_WINDOW_CLOSE", "0")
    });
    #[cfg(windows)]
    let mut hidden = false;
    #[cfg(not(windows))]
    let hidden = false;

    let (mut config, mut settings) = match Config::load(&path) {
        Ok(config) => (Some(config), None),
        Err(error) => {
            let message = if client::is_missing(error.as_ref()) {
                "Pair this sender with your Pi.".into()
            } else {
                error.to_string()
            };
            (None, Some(Settings::new(None, message)))
        }
    };
    let mut link = config.clone().map(Link::start);
    let mut capture = Capture::new();
    let mut focused = canvas.window().has_input_focus();
    if settings.is_some() {
        video.text_input().start();
    } else {
        video.text_input().stop();
    }
    let mut last_draw = Instant::now() - protocol::HEARTBEAT;
    let mut capture_error = None;
    'app: loop {
        if link.as_ref().is_some_and(|link| link.stopped.load(Relaxed)) {
            capture.set_active(false, &mouse);
            link = config.clone().map(Link::start);
        }
        let snapshot = link.as_ref().map(Link::snapshot).unwrap_or_default();
        let ready = snapshot
            .last_status
            .is_some_and(|at| at.elapsed() < protocol::HEARTBEAT * 4)
            && snapshot
                .status
                .as_ref()
                .is_some_and(|status| status.connected && status.ready);
        let target = snapshot
            .status
            .as_ref()
            .map_or(Target::Local, |status| status.target);
        if target == Target::Local {
            capture.local_requested = false;
        }
        let can_capture = cfg!(windows) || focused;
        if !ready || target != Target::Usb || !can_capture || settings.is_some() {
            capture.set_active(false, &mouse);
        }
        let mut saved = None;

        for event in events.poll_iter() {
            match event {
                Event::Quit { .. } => break 'app,
                #[cfg(windows)]
                Event::Window {
                    win_event: WindowEvent::Close | WindowEvent::Minimized,
                    ..
                } if tray.is_some() => {
                    canvas.window_mut().hide();
                    hidden = true;
                    continue;
                }
                Event::Window {
                    win_event: WindowEvent::FocusLost,
                    ..
                } => {
                    focused = false;
                    if !cfg!(windows)
                        && (capture.active || target == Target::Usb)
                        && let Some(link) = &link
                    {
                        capture.local(&mouse, link);
                    }
                }
                Event::Window {
                    win_event: WindowEvent::FocusGained,
                    ..
                } => focused = true,
                _ => {}
            }
            if let Some(dialog) = &mut settings {
                if let Some(action) = dialog.change(&event, &video, config.as_ref()) {
                    if let Some(candidate) = action {
                        saved = Some(candidate);
                    } else {
                        settings = None;
                        video.text_input().stop();
                    }
                }
                continue;
            }
            let Some(link) = &link else {
                continue;
            };
            match event {
                Event::KeyDown {
                    scancode: Some(Scancode::F12 | Scancode::Escape),
                    ..
                } => capture.local(&mouse, link),
                Event::KeyDown {
                    scancode: Some(Scancode::Return),
                    repeat: false,
                    ..
                } if !capture.active && ready => {
                    capture.local_requested = false;
                    link.send(Command::Select {
                        target: Target::Usb,
                    });
                }
                Event::MouseButtonDown {
                    x,
                    y,
                    mouse_btn: MouseButton::Left,
                    ..
                } if !capture.active => {
                    if USE_USB.contains_point((x, y)) && ready {
                        capture.local_requested = false;
                        link.send(Command::Select {
                            target: Target::Usb,
                        });
                    } else if USE_LOCAL.contains_point((x, y)) {
                        capture.local(&mouse, link);
                    } else if SETTINGS.contains_point((x, y)) {
                        capture.local(&mouse, link);
                        settings = Some(Settings::new(config.as_ref(), String::new()));
                        video.text_input().start();
                    }
                }
                _ if capture.active && !cfg!(windows) => capture.input(
                    link,
                    event,
                    config
                        .as_ref()
                        .is_some_and(|config| config.mac_book_modifier_placement),
                ),
                _ => {}
            }
        }
        #[cfg(windows)]
        if let Some(tray) = &tray {
            for action in tray.actions() {
                match action {
                    windows_tray::Action::Open => {
                        let window = canvas.window_mut();
                        if hidden {
                            window.show();
                            window.restore();
                            hidden = false;
                        }
                        window.raise();
                    }
                    windows_tray::Action::UseLocal => {
                        if let Some(link) = &link {
                            capture.local(&mouse, link);
                        }
                    }
                    windows_tray::Action::Quit => break 'app,
                }
            }
        }
        saved = saved.or_else(|| settings.as_mut().and_then(Settings::result));
        if let Some(candidate) = saved {
            save_settings(&path, candidate, &mut config, &mut settings, &mut link);
            if settings.is_none() {
                video.text_input().stop();
            }
        }
        #[cfg(windows)]
        if windows_input::WindowsInput::returned()
            && let Some(link) = &link
        {
            capture.local(&mouse, link);
        }
        #[cfg(windows)]
        let inputs_idle = windows_input::WindowsInput::idle();
        #[cfg(not(windows))]
        let inputs_idle = events.keyboard_state().pressed_scancodes().next().is_none()
            && events
                .mouse_state()
                .pressed_mouse_buttons()
                .next()
                .is_none();
        if can_capture
            && !capture.active
            && !capture.local_requested
            && ready
            && target == Target::Usb
            && settings.is_none()
            && inputs_idle
            && let Some(link) = &link
        {
            let placement = config
                .as_ref()
                .is_some_and(|config| config.mac_book_modifier_placement);
            match capture.start(&mouse, link, placement) {
                Ok(()) => capture_error = None,
                Err(error) => {
                    capture_error = Some(format!("Capture unavailable: {error}"));
                    capture.local(&mouse, link);
                }
            }
        }
        if !hidden && last_draw.elapsed() >= Duration::from_millis(33) {
            if let Some(settings) = &settings {
                draw_settings(&mut canvas, settings, config.is_some());
            } else {
                let mut visible = snapshot;
                if let Some(error) = &capture_error {
                    visible.message.clone_from(error);
                }
                draw_home(&mut canvas, &visible, capture.active, ready);
            }
            last_draw = Instant::now();
        }
        thread::sleep(Duration::from_millis(5));
    }
    capture.set_active(false, &mouse);
    Ok(())
}

fn save_settings(
    path: &Path,
    candidate: Config,
    config: &mut Option<Config>,
    settings: &mut Option<Settings>,
    link: &mut Option<Link>,
) {
    match candidate.save(path) {
        Ok(()) => {
            *link = Some(Link::start(candidate.clone()));
            *config = Some(candidate);
            *settings = None;
        }
        Err(error) => {
            if let Some(settings) = settings {
                settings.message = format!("Could not save settings: {error}");
            }
        }
    }
}

fn text(canvas: &mut Canvas<Window>, x: i32, y: i32, value: &str, scale: u32, color: Color) {
    canvas.set_draw_color(color);
    let step = (8 * scale) as i32;
    for (index, letter) in value.chars().enumerate() {
        let left = x + step * index as i32;
        if left + step > SIZE.0 as i32 {
            break;
        }
        let glyph = BASIC_FONTS
            .get(letter)
            .or_else(|| BASIC_FONTS.get('?'))
            .unwrap_or_default();
        for (row, bits) in glyph.into_iter().enumerate() {
            for column in 0..8 {
                if bits & (1 << column) != 0 {
                    let _ = canvas.fill_rect(Rect::new(
                        left + column * scale as i32,
                        y + row as i32 * scale as i32,
                        scale,
                        scale,
                    ));
                }
            }
        }
    }
}

fn surface(canvas: &mut Canvas<Window>, rect: Rect, color: Color) {
    canvas.set_draw_color(color);
    let _ = canvas.fill_rect(rect);
}

fn button(canvas: &mut Canvas<Window>, area: Area, label: &str, enabled: bool) {
    let rect = area.rect();
    surface(
        canvas,
        rect,
        if enabled {
            Color::RGB(35, 65, 83)
        } else {
            Color::RGB(28, 40, 54)
        },
    );
    text(
        canvas,
        rect.x() + 12,
        rect.y() + 14,
        label,
        2,
        if enabled { FOREGROUND } else { SECONDARY },
    );
}

fn title(canvas: &mut Canvas<Window>, label: &str) {
    canvas.set_draw_color(BG);
    canvas.clear();
    text(canvas, 28, 28, label, 3, FOREGROUND);
}

fn draw_home(canvas: &mut Canvas<Window>, view: &View, active: bool, ready: bool) {
    title(canvas, "Pi Keyboard Bridge");
    text(
        canvas,
        28,
        84,
        if active { "USB TARGET" } else { "LOCAL" },
        2,
        ACCENT,
    );
    text(
        canvas,
        28,
        114,
        if ready {
            "USB is ready"
        } else {
            "Waiting for Pi and USB host"
        },
        1,
        SECONDARY,
    );
    button(canvas, USE_USB, "Use USB", ready);
    button(canvas, USE_LOCAL, "Use Local", true);
    button(canvas, SETTINGS, "Settings", true);
    text(canvas, 28, 239, &view.message, 1, FOREGROUND);
    text(
        canvas,
        28,
        275,
        if cfg!(windows) {
            "Return sends input to USB. Ctrl+Alt+F12 returns to Local."
        } else {
            "Return sends input to USB. Escape or F12 returns to Local."
        },
        1,
        SECONDARY,
    );
    text(
        canvas,
        28,
        298,
        if cfg!(windows) {
            "Forwarding continues when this window is in the background."
        } else {
            "Keep this window focused while forwarding."
        },
        1,
        SECONDARY,
    );
    canvas.present();
}

fn draw_settings(canvas: &mut Canvas<Window>, settings: &Settings, paired: bool) {
    title(canvas, "Bridge settings");
    text(
        canvas,
        28,
        91,
        "Pi address or auto for LAN discovery",
        1,
        SECONDARY,
    );
    text(
        canvas,
        28,
        169,
        "Pi setup code. Paste with Ctrl+V or Command+V.",
        1,
        SECONDARY,
    );
    let host: String = settings
        .host
        .chars()
        .rev()
        .take(72)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    for (area, field, value) in [
        (HOST, Field::Host, host),
        (CODE, Field::Code, "*".repeat(settings.code.len())),
    ] {
        let rect = area.rect();
        surface(
            canvas,
            rect,
            if field == settings.field {
                Color::RGB(35, 65, 83)
            } else {
                Color::RGB(28, 40, 54)
            },
        );
        text(canvas, rect.x() + 12, rect.y() + 16, &value, 1, FOREGROUND);
    }
    button(canvas, APPLY, "Pair with Pi", settings.pending.is_none());
    button(canvas, SAVE, "Save", paired && settings.pending.is_none());
    button(canvas, BACK, "Back", paired && settings.pending.is_none());
    text(
        canvas,
        28,
        331,
        if settings.placement {
            "[x] Use MacBook Option and Command placement"
        } else {
            "[ ] Use MacBook Option and Command placement"
        },
        1,
        ACCENT,
    );
    text(canvas, 28, 376, &settings.message, 1, SECONDARY);
    canvas.present();
}
