use super::{
    ACCENT, Area, FOREGROUND, SECONDARY, button, clipboard_shortcut,
    install::{InstallOptions, SshDetails, Update},
    surface, text, title,
};
use pi_bridge::{
    client::{self, Config},
    protocol::{Result, SetupCode},
};
use sdl2::{
    VideoSubsystem, event::Event, keyboard::Keycode, mouse::MouseButton, pixels::Color,
    render::Canvas, video::Window,
};
use std::{
    sync::mpsc::{self, Receiver},
    thread,
};

const PAIR_COMMAND: &str = "sudo /opt/pi-kvm/bin/pi-bridge-pi pair";
const IMAGER_URL: &str = "https://www.raspberrypi.com/software/";
const LAYOUT: Area = Area(28, 191, 648, 42);
const PRIMARY: Area = Area(28, 318, 220, 44);
const ADDRESS: Area = Area(260, 318, 220, 44);
const SECONDARY_ACTION: Area = Area(492, 318, 184, 44);
const COPY_COMMAND: Area = Area(546, 156, 130, 44);
const PASTE: Area = Area(546, 245, 130, 44);
const CODE: Area = Area(28, 245, 506, 44);
const HOST: Area = Area(28, 167, 648, 42);
const PAIR_ADDRESS: Area = Area(486, 83, 190, 37);
const INSTALL_FIELDS: [Area; 4] = [
    Area(28, 145, 295, 42),
    Area(335, 145, 225, 42),
    Area(572, 145, 104, 42),
    Area(28, 220, 648, 42),
];
const HEADLESS: Area = Area(28, 272, 310, 34);
const USB_MODE: Area = Area(350, 272, 326, 34);
const NEW_PI: Area = Area(28, 164, 207, 44);
const PAIR_ONLY: Area = Area(28, 232, 207, 44);

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainPage {
    Paired,
    Pair,
}

enum Page {
    Welcome,
    NewPi,
    Main(MainPage),
    Address { from: MainPage, draft: String },
    Install(InstallForm),
}

struct InstallForm {
    fresh: bool,
    fields: [String; 4],
    active: usize,
    options: InstallOptions,
}

impl InstallForm {
    fn new(host: &str, fresh: bool) -> Self {
        let host = if host.eq_ignore_ascii_case("auto") {
            "raspberrypi.local"
        } else {
            host
        };
        Self {
            fresh,
            fields: [host.into(), String::new(), "22".into(), String::new()],
            active: 0,
            options: InstallOptions {
                prepare_usb: fresh,
                ..InstallOptions::default()
            },
        }
    }

    fn start(&self) -> Result<Receiver<Update>> {
        let [host, user, port, key] = &self.fields;
        SshDetails {
            host,
            user,
            port,
            key,
        }
        .start(self.options)
    }

    fn draw(&self, canvas: &mut Canvas<Window>, working: bool) {
        title(canvas, "Install on Pi");
        text(
            canvas,
            28,
            91,
            "The Pi downloads and verifies the receiver before installing it.",
            1,
            SECONDARY,
        );
        text(
            canvas,
            28,
            111,
            "SSH setup installs, reboots, and pairs the Pi automatically.",
            1,
            SECONDARY,
        );
        for (index, label) in [
            "Pi IP or hostname",
            "SSH username",
            "SSH port",
            "SSH private key file (optional)",
        ]
        .into_iter()
        .enumerate()
        {
            let area = INSTALL_FIELDS[index];
            let rect = area.rect();
            text(canvas, rect.x(), rect.y() - 15, label, 1, SECONDARY);
            let value = &self.fields[index];
            let capacity = (rect.width() as usize - 24) / 8;
            let start = value
                .char_indices()
                .rev()
                .nth(capacity - 1)
                .map_or(0, |(index, _)| index);
            let color = if self.active == index {
                Color::RGB(35, 65, 83)
            } else {
                Color::RGB(28, 40, 54)
            };
            surface(canvas, rect, color);
            text(
                canvas,
                rect.x() + 12,
                rect.y() + 17,
                &value[start..],
                1,
                FOREGROUND,
            );
        }
        for (area, enabled, label) in [
            (
                HEADLESS,
                self.options.headless,
                "No Waveshare screen or joystick",
            ),
            (USB_MODE, self.options.prepare_usb, "Enable USB device mode"),
        ] {
            let rect = area.rect();
            surface(canvas, rect, Color::RGB(28, 40, 54));
            let check = if enabled { "[x]" } else { "[ ]" };
            text(
                canvas,
                rect.x() + 7,
                rect.y() + 13,
                &format!("{check} {label}"),
                1,
                FOREGROUND,
            );
        }
        button(canvas, PRIMARY, "Install SSH", !working);
        button(canvas, ADDRESS, "Copy command", !working);
        button(canvas, SECONDARY_ACTION, "Back", !working);
    }
}

pub enum Action {
    Close,
    Save(Config),
}

pub struct Settings {
    page: Page,
    host: String,
    code: String,
    placement: bool,
    message: String,
    pending: Option<Receiver<Result<Config>>>,
    installing: Option<Receiver<Update>>,
    verified_install: bool,
    save_retry: Option<Config>,
}

impl Settings {
    pub fn new(config: Option<&Config>, message: String) -> Self {
        let page = if config.is_some() {
            Page::Main(MainPage::Paired)
        } else {
            Page::Welcome
        };
        Self {
            page,
            host: config.map_or_else(|| "auto".into(), |config| config.host.clone()),
            code: String::new(),
            placement: config.is_some_and(|config| config.mac_book_modifier_placement),
            message,
            pending: None,
            installing: None,
            verified_install: false,
            save_retry: None,
        }
    }

    pub fn show_install(&mut self, fresh: bool) {
        self.page = Page::Install(InstallForm::new(&self.host, fresh));
        self.message = "OpenSSH prompts for credentials in the terminal.".into();
    }

    pub fn show_new_pi(&mut self) {
        self.page = Page::NewPi;
        self.message.clear();
    }

    fn input(&mut self) -> Option<(&mut String, usize)> {
        match &mut self.page {
            Page::Main(MainPage::Pair) if self.save_retry.is_none() => Some((&mut self.code, 96)),
            Page::Address { draft, .. } => Some((draft, 253)),
            Page::Install(form) => Some((
                &mut form.fields[form.active],
                [253, 32, 5, 1024][form.active],
            )),
            _ => None,
        }
    }

    fn append(&mut self, text: &str) {
        let installer = matches!(&self.page, Page::Install(_));
        if let Some((input, limit)) = self.input() {
            let remaining = limit.saturating_sub(input.len());
            input.extend(
                text.chars()
                    .filter(|c| {
                        if installer {
                            !c.is_control()
                        } else {
                            c.is_ascii_graphic()
                        }
                    })
                    .take(remaining),
            );
            self.message.clear();
        }
    }

    fn paste(&mut self, video: &VideoSubsystem) {
        match video.clipboard().clipboard_text() {
            Ok(value) if !value.trim().is_empty() => {
                if let Some((input, _)) = self.input() {
                    input.clear();
                }
                self.append(value.trim());
            }
            _ => {
                self.message = "The clipboard is empty or unavailable. Copy the text first.".into()
            }
        }
    }

    fn start_pair(&mut self) -> Option<Action> {
        if let Some(config) = self.save_retry.take() {
            return Some(Action::Save(config));
        }
        if SetupCode::decode(&self.code).is_err() {
            self.message =
                "Paste the full setup code printed on the Pi. It starts with PIKB1.".into();
            return None;
        }
        let (sender, result) = mpsc::sync_channel(1);
        let host = self.host.clone();
        let code = std::mem::take(&mut self.code);
        thread::spawn(move || {
            let _ = sender.send(client::pair(&host, &code));
        });
        self.pending = Some(result);
        self.message = "Pairing with Pi...".into();
        None
    }

    fn finish(&mut self, config: Option<&Config>) -> Option<Action> {
        match &self.page {
            Page::Main(MainPage::Pair) => self.start_pair(),
            Page::Main(MainPage::Paired) => {
                let config = config?;
                if config.mac_book_modifier_placement == self.placement && config.host == self.host
                {
                    return Some(Action::Close);
                }
                let mut config = config.clone();
                config.host.clone_from(&self.host);
                config.mac_book_modifier_placement = self.placement;
                Some(Action::Save(config))
            }
            Page::Address { from, draft } => {
                let host = draft.trim();
                self.host = if host.is_empty() {
                    "auto".into()
                } else {
                    host.to_owned()
                };
                let from = *from;
                self.open(from);
                if from == MainPage::Paired {
                    self.finish(config)
                } else {
                    None
                }
            }
            // Start the installer only through the dedicated button.
            Page::Welcome | Page::NewPi | Page::Install(_) => None,
        }
    }

    fn open(&mut self, page: MainPage) {
        self.page = Page::Main(page);
        self.message.clear();
    }

    fn back(&mut self, config: Option<&Config>) -> Option<Action> {
        match &self.page {
            Page::Welcome if config.is_some() => {
                self.open(MainPage::Paired);
                None
            }
            Page::Welcome => None,
            Page::NewPi => {
                self.page = Page::Welcome;
                self.message.clear();
                None
            }
            Page::Main(MainPage::Paired) => Some(Action::Close),
            Page::Main(MainPage::Pair) => {
                self.code.clear();
                self.save_retry = None;
                self.verified_install = false;
                if let Some(config) = config {
                    self.host.clone_from(&config.host);
                }
                self.page = Page::Welcome;
                self.message.clear();
                None
            }
            Page::Address { from, .. } => {
                self.open(*from);
                None
            }
            Page::Install(form) => {
                if form.fresh {
                    self.show_new_pi();
                } else {
                    self.open(MainPage::Pair);
                }
                None
            }
        }
    }

    fn click(
        &mut self,
        point: (i32, i32),
        video: &VideoSubsystem,
        config: Option<&Config>,
    ) -> Option<Action> {
        if matches!(self.page, Page::Welcome) {
            if NEW_PI.contains_point(point) {
                self.show_new_pi();
            } else if PAIR_ONLY.contains_point(point) {
                self.open(MainPage::Pair);
            } else if SECONDARY_ACTION.contains_point(point) {
                return self.back(config);
            }
            return None;
        }
        if matches!(self.page, Page::NewPi) {
            if PRIMARY.contains_point(point) {
                self.show_install(true);
            } else if ADDRESS.contains_point(point) {
                self.message = if video.clipboard().set_clipboard_text(IMAGER_URL).is_ok() {
                    "Raspberry Pi Imager link copied.".into()
                } else {
                    "Open raspberrypi.com/software to get Raspberry Pi Imager.".into()
                };
            } else if SECONDARY_ACTION.contains_point(point) {
                return self.back(config);
            }
            return None;
        }
        if let Page::Install(form) = &mut self.page {
            let reboot = form.options.prepare_usb;
            if PRIMARY.contains_point(point) {
                match form.start() {
                    Ok(updates) => {
                        self.installing = Some(updates);
                        self.message = "Looking for the Pi over SSH...".into();
                    }
                    Err(error) => self.message = format!("Could not start SSH. {error}"),
                }
            } else if ADDRESS.contains_point(point) {
                if video
                    .clipboard()
                    .set_clipboard_text(&form.options.command())
                    .is_ok()
                {
                    self.code.clear();
                    self.open(MainPage::Pair);
                    self.message =
                        "Install command copied. Run it on the Pi, then paste its setup code."
                            .into();
                    if reboot {
                        self.message
                            .push_str(" Reboot the Pi after pairing to enable USB mode.");
                    }
                } else {
                    self.message =
                        "Clipboard unavailable. Use Install SSH or try copying again.".into();
                }
            } else if SECONDARY_ACTION.contains_point(point) {
                return self.back(config);
            } else if HEADLESS.contains_point(point) {
                form.options.headless = !form.options.headless;
            } else if USB_MODE.contains_point(point) {
                form.options.prepare_usb = !form.options.prepare_usb;
            } else if let Some(index) = INSTALL_FIELDS
                .iter()
                .position(|area| area.contains_point(point))
            {
                form.active = index;
            }
            return None;
        }
        if PRIMARY.contains_point(point) {
            return self.finish(config);
        }
        match &self.page {
            Page::Main(page)
                if self.save_retry.is_none()
                    && ((*page == MainPage::Paired && ADDRESS.contains_point(point))
                        || (*page == MainPage::Pair && PAIR_ADDRESS.contains_point(point))) =>
            {
                self.page = Page::Address {
                    from: *page,
                    draft: self.host.clone(),
                };
                self.message.clear();
            }
            Page::Main(MainPage::Paired) if SECONDARY_ACTION.contains_point(point) => {
                self.page = Page::Welcome;
                self.message.clear();
            }
            Page::Main(MainPage::Pair)
                if self.save_retry.is_none() && ADDRESS.contains_point(point) =>
            {
                self.show_install(false);
            }
            Page::Main(MainPage::Paired) if LAYOUT.contains_point(point) => {
                self.placement = !self.placement;
            }
            Page::Main(MainPage::Pair)
                if self.save_retry.is_none() && PASTE.contains_point(point) =>
            {
                self.paste(video);
            }
            Page::Main(MainPage::Pair)
                if self.save_retry.is_none() && COPY_COMMAND.contains_point(point) =>
            {
                self.message = if video.clipboard().set_clipboard_text(PAIR_COMMAND).is_ok() {
                    "Command copied. Run it on the Pi.".into()
                } else {
                    "Could not copy. Type the command in your Pi terminal.".into()
                };
            }
            _ if SECONDARY_ACTION.contains_point(point) => return self.back(config),
            _ => {}
        }
        None
    }

    pub fn change(
        &mut self,
        event: &Event,
        video: &VideoSubsystem,
        config: Option<&Config>,
    ) -> Option<Action> {
        if self.pending.is_some() || self.is_installing() {
            return None;
        }
        match *event {
            Event::MouseButtonDown {
                mouse_btn: MouseButton::Left,
                x,
                y,
                ..
            } => self.click((x, y), video, config),
            Event::KeyDown {
                keycode: Some(Keycode::Escape),
                repeat: false,
                ..
            } => self.back(config),
            Event::KeyDown {
                keycode: Some(Keycode::Return),
                repeat: false,
                ..
            } => self.finish(config),
            Event::KeyDown {
                keycode: Some(Keycode::Tab),
                keymod,
                repeat: false,
                ..
            } => {
                if let Page::Install(form) = &mut self.page {
                    let step = if keymod
                        .intersects(sdl2::keyboard::Mod::LSHIFTMOD | sdl2::keyboard::Mod::RSHIFTMOD)
                    {
                        3
                    } else {
                        1
                    };
                    form.active = (form.active + step) % INSTALL_FIELDS.len();
                }
                None
            }
            Event::KeyDown {
                keycode: Some(Keycode::Backspace),
                ..
            } => {
                if let Some((input, _)) = self.input() {
                    input.pop();
                }
                None
            }
            Event::KeyDown {
                keycode: Some(Keycode::A),
                keymod,
                ..
            } if clipboard_shortcut(keymod) => {
                if let Some((input, _)) = self.input() {
                    input.clear();
                }
                None
            }
            Event::KeyDown {
                keycode: Some(Keycode::V),
                keymod,
                ..
            } if clipboard_shortcut(keymod) => {
                if self.input().is_some() {
                    self.paste(video);
                }
                None
            }
            Event::TextInput { ref text, .. } => {
                self.append(text);
                None
            }
            _ => None,
        }
    }

    pub fn result(&mut self) -> Option<Config> {
        if let Some(installing) = &self.installing {
            match installing.try_recv() {
                Ok(Update::Progress(message)) => self.message = message,
                Ok(Update::Finished(result)) => {
                    self.installing = None;
                    match result {
                        Ok(mut config) => {
                            config.mac_book_modifier_placement = self.placement;
                            self.open(MainPage::Pair);
                            self.verified_install = true;
                            return Some(config);
                        }
                        Err(error) => self.message = error.to_string(),
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.installing = None;
                    self.message =
                        "Setup stopped. Check whether the Pi is online before retrying.".into();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
            return None;
        }
        let pending = self.pending.as_ref()?;
        let config = match pending.try_recv() {
            Ok(Ok(mut config)) => {
                config.mac_book_modifier_placement = self.placement;
                Some(config)
            }
            Ok(Err(error)) => {
                self.message = error.to_string();
                None
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.message = "Pairing stopped. Generate a new setup code and try again.".into();
                None
            }
            Err(mpsc::TryRecvError::Empty) => return None,
        };
        self.pending = None;
        config
    }

    pub fn is_installing(&self) -> bool {
        self.installing.is_some()
    }

    pub fn verified_install(&self) -> bool {
        self.verified_install
    }

    pub fn save_failed(&mut self, config: Config, error: &dyn std::error::Error) {
        if matches!(self.page, Page::Main(MainPage::Pair)) {
            self.save_retry = Some(config);
        }
        self.message = format!("Could not save settings. {error}");
    }

    pub fn draw(&self, canvas: &mut Canvas<Window>, paired: bool, connected: bool) {
        match &self.page {
            Page::Welcome => {
                title(canvas, "Set up your Pi");
                let status = if paired { "Pi paired" } else { "Pi not paired" };
                text(canvas, 28, 94, status, 2, ACCENT);
                button(canvas, NEW_PI, "New Pi", true);
                text(
                    canvas,
                    251,
                    181,
                    "Prepare a microSD card and install the receiver.",
                    1,
                    FOREGROUND,
                );
                button(canvas, PAIR_ONLY, "Pair only", true);
                text(
                    canvas,
                    251,
                    249,
                    "Use a setup code from a Pi with the receiver installed.",
                    1,
                    FOREGROUND,
                );
                if paired {
                    button(canvas, SECONDARY_ACTION, "Back", true);
                }
            }
            Page::NewPi => {
                title(canvas, "Set up a new Pi");
                text(
                    canvas,
                    28,
                    93,
                    "1. Write Raspberry Pi OS Lite (32-bit) to a microSD card in Imager.",
                    1,
                    FOREGROUND,
                );
                text(
                    canvas,
                    28,
                    116,
                    "   Choose your Pi Zero W and the correct card. Writing erases the card.",
                    1,
                    SECONDARY,
                );
                text(
                    canvas,
                    28,
                    160,
                    "2. In Imager, enter a hostname, username, password, and 2.4 GHz Wi-Fi.",
                    1,
                    FOREGROUND,
                );
                text(
                    canvas,
                    28,
                    183,
                    "   Enable SSH before writing the card.",
                    1,
                    SECONDARY,
                );
                text(
                    canvas,
                    28,
                    225,
                    "3. Insert the card, power the Pi, and wait for it to join Wi-Fi.",
                    1,
                    FOREGROUND,
                );
                text(
                    canvas,
                    28,
                    248,
                    "   Then continue to download and install the receiver on the Pi.",
                    1,
                    SECONDARY,
                );
                button(canvas, PRIMARY, "Continue", true);
                button(canvas, ADDRESS, "Copy link", true);
                button(canvas, SECONDARY_ACTION, "Back", true);
            }
            Page::Main(MainPage::Paired) => {
                title(canvas, "Settings");
                text(canvas, 28, 96, "Pi paired", 2, ACCENT);
                let status = if connected {
                    "Connected to your Pi."
                } else {
                    "Pairing saved. Waiting for the Pi to connect."
                };
                text(canvas, 28, 128, status, 1, SECONDARY);
                text(canvas, 28, 173, "Keyboard", 1, SECONDARY);
                surface(canvas, LAYOUT.rect(), Color::RGB(28, 40, 54));
                let label = if self.placement {
                    "[x] MacBook Option and Command placement"
                } else {
                    "[ ] MacBook Option and Command placement"
                };
                text(canvas, 41, 208, label, 1, FOREGROUND);
                text(
                    canvas,
                    28,
                    251,
                    "On a PC keyboard, this makes Alt beside Space act as Command.",
                    1,
                    SECONDARY,
                );
                button(canvas, PRIMARY, "Done", true);
                button(canvas, ADDRESS, "Pi address", true);
                button(canvas, SECONDARY_ACTION, "Pair again", true);
            }
            Page::Main(MainPage::Pair) => {
                title(canvas, "Pair with Pi");
                let label = if paired {
                    "Replace the saved pairing"
                } else {
                    "Pi not paired"
                };
                text(canvas, 28, 90, label, 2, ACCENT);
                if self.save_retry.is_some() {
                    text(
                        canvas,
                        28,
                        151,
                        "The Pi accepted the setup code.",
                        1,
                        FOREGROUND,
                    );
                    text(
                        canvas,
                        28,
                        176,
                        "Choose Retry save to finish pairing on this computer.",
                        1,
                        SECONDARY,
                    );
                    button(canvas, PRIMARY, "Retry save", true);
                } else {
                    text(
                        canvas,
                        28,
                        136,
                        "1. Run this command in a terminal on the Pi.",
                        1,
                        SECONDARY,
                    );
                    text_box(canvas, Area(28, 156, 506, 44), PAIR_COMMAND);
                    button(canvas, COPY_COMMAND, "Copy", self.pending.is_none());
                    text(
                        canvas,
                        28,
                        225,
                        "2. Paste the setup code from the Pi, then choose Pair with Pi.",
                        1,
                        SECONDARY,
                    );
                    let value = if self.code.is_empty() {
                        "Setup code".into()
                    } else {
                        "*".repeat(self.code.len().min(60))
                    };
                    text_box(canvas, CODE, &value);
                    button(canvas, PASTE, "Paste", self.pending.is_none());
                    button(canvas, PRIMARY, "Pair with Pi", self.pending.is_none());
                    button(canvas, PAIR_ADDRESS, "Pi address", self.pending.is_none());
                    button(canvas, ADDRESS, "Install Pi", self.pending.is_none());
                }
                button(canvas, SECONDARY_ACTION, "Back", self.pending.is_none());
            }
            Page::Address { from, draft } => {
                title(canvas, "Pi address");
                text(
                    canvas,
                    28,
                    100,
                    "Use auto to find the Pi on your network.",
                    2,
                    FOREGROUND,
                );
                text(
                    canvas,
                    28,
                    136,
                    "If discovery is unavailable, enter the Pi's IP address or hostname.",
                    1,
                    SECONDARY,
                );
                let start = draft
                    .char_indices()
                    .rev()
                    .nth(76)
                    .map_or(0, |(index, _)| index);
                let value = &draft[start..];
                text_box(canvas, HOST, value);
                let label = if *from == MainPage::Paired {
                    "Save address"
                } else {
                    "Use address"
                };
                button(canvas, PRIMARY, label, true);
                button(canvas, SECONDARY_ACTION, "Back", true);
            }
            Page::Install(form) => form.draw(canvas, self.is_installing()),
        }
        // Long network or filesystem details wrap within the settings window.
        for (row, line) in wrap_status(&self.message).iter().enumerate() {
            text(canvas, 28, 378 + row as i32 * 13, line, 1, SECONDARY);
        }
        canvas.present();
    }
}

fn text_box(canvas: &mut Canvas<Window>, area: Area, value: &str) {
    let rect = area.rect();
    surface(canvas, rect, Color::RGB(35, 65, 83));
    text(canvas, rect.x() + 12, rect.y() + 17, value, 1, FOREGROUND);
}

fn wrap_status(message: &str) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in message.split_whitespace() {
        let line = lines.last_mut().unwrap();
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > 80 {
            if lines.len() == 3 {
                break;
            }
            lines.push(word.into());
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_pairing_starts_on_overview_and_done_without_changes_closes() -> Result<()> {
        let data = serde_json::json!({"Host": "pi.local", "Token": "placeholder", "CertificateSha256": "11".repeat(32)});
        let config = Config::from_json(&serde_json::to_vec(&data)?)?;
        let mut settings = Settings::new(Some(&config), String::new());
        assert!(matches!(settings.page, Page::Main(MainPage::Paired)));
        assert!(matches!(
            settings.finish(Some(&config)),
            Some(Action::Close)
        ));
        settings.placement = true;
        assert!(
            matches!(settings.finish(Some(&config)), Some(Action::Save(config)) if config.mac_book_modifier_placement)
        );
        Ok(())
    }

    #[test]
    fn unpaired_starts_with_guidance_and_network_changes_do_not_start_pairing() {
        let mut settings = Settings::new(None, String::new());
        assert!(matches!(settings.page, Page::Welcome));
        settings.show_new_pi();
        assert!(matches!(settings.page, Page::NewPi));
        settings.show_install(true);
        assert!(matches!(&settings.page, Page::Install(form) if form.options.prepare_usb));
        assert!(settings.finish(None).is_none());
        assert!(settings.back(None).is_none());
        assert!(matches!(settings.page, Page::NewPi));
        settings.open(MainPage::Pair);
        assert!(settings.finish(None).is_none());
        assert!(settings.message.contains("full setup code"));
        assert!(settings.pending.is_none());
        settings.page = Page::Address {
            from: MainPage::Pair,
            draft: "pi.local".into(),
        };
        assert!(settings.finish(None).is_none());
        assert_eq!(settings.host, "pi.local");
        assert!(matches!(settings.page, Page::Main(MainPage::Pair)));
        assert!(settings.pending.is_none());
    }
}
