use font8x8::{BASIC_FONTS, UnicodeFonts};
use pi_bridge::protocol::Result;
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
            .with_tooltip("Pi Keyboard Bridge")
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
                } if &id == self.icon.id() => Some(Action::Open),
                _ => None,
            });
        let choices = MenuEvent::receiver().try_iter().filter_map(|event| {
            if &event.id == self.open.id() {
                Some(Action::Open)
            } else if &event.id == self.local.id() {
                Some(Action::UseLocal)
            } else if &event.id == self.quit.id() {
                Some(Action::Quit)
            } else {
                None
            }
        });
        clicks.chain(choices)
    }
}

fn bridge_icon() -> Result<Icon> {
    const SIZE: usize = 32;
    let glyph = BASIC_FONTS.get('P').expect("Basic font includes P");
    let mut pixels = [0; SIZE * SIZE * 4];
    for y in 2..SIZE - 2 {
        for x in 2..SIZE - 2 {
            let on = (8..24).contains(&x)
                && (8..24).contains(&y)
                && glyph[(y - 8) / 2] & (1 << ((x - 8) / 2)) != 0;
            let color = if on {
                [118, 231, 200, 255]
            } else {
                [16, 24, 39, 255]
            };
            let start = (y * SIZE + x) * 4;
            pixels[start..start + 4].copy_from_slice(&color);
        }
    }
    Ok(Icon::from_rgba(pixels.to_vec(), SIZE as u32, SIZE as u32)?)
}
