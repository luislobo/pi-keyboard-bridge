use pi_bridge::protocol::Result;
use std::io::Cursor;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

pub enum Action {
    Open,
    UseLocal,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    open: MenuItem,
    local: MenuItem,
    quit: MenuItem,
}

impl Tray {
    pub fn new() -> Result<Self> {
        let menu = Menu::new();
        let open = MenuItem::new("Open Pi Keyboard Bridge", true, None);
        let local = MenuItem::new("Use Local", true, None);
        let quit = MenuItem::new("Quit", true, None);
        menu.append_items(&[&open, &local, &PredefinedMenuItem::separator(), &quit])?;
        let icon = TrayIconBuilder::new()
            .with_icon(bridge_icon()?)
            .with_tooltip("Pi Keyboard Bridge by lobo.ar")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self {
            icon,
            open,
            local,
            quit,
        })
    }

    pub fn actions(&self) -> impl Iterator<Item = Action> + '_ {
        let clicks = TrayIconEvent::receiver()
            .try_iter()
            .filter_map(|event| match event {
                TrayIconEvent::Click {
                    id,
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } if id == *self.icon.id() => Some(Action::Open),
                _ => None,
            });
        let choices = MenuEvent::receiver().try_iter().filter_map(|event| {
            if event.id == *self.open.id() {
                Some(Action::Open)
            } else if event.id == *self.local.id() {
                Some(Action::UseLocal)
            } else if event.id == *self.quit.id() {
                Some(Action::Quit)
            } else {
                None
            }
        });
        clicks.chain(choices)
    }
}

fn bridge_icon() -> Result<Icon> {
    let decoder = png::Decoder::new(Cursor::new(include_bytes!("lobo-ar.png")));
    let mut reader = decoder.read_info()?;
    let mut pixels = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("Invalid lobo.ar icon size")?
    ];
    let frame = reader.next_frame(&mut pixels)?;
    if frame.color_type != png::ColorType::Rgba || frame.bit_depth != png::BitDepth::Eight {
        return Err("Expected an 8-bit RGBA lobo.ar icon".into());
    }
    pixels.truncate(frame.buffer_size());
    Ok(Icon::from_rgba(pixels, frame.width, frame.height)?)
}
