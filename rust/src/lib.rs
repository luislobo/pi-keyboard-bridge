#[cfg(feature = "client")]
pub mod client;
pub mod protocol;
#[cfg(feature = "client")]
pub use client::{Config, probe};

/// Apply the MacBook placement setting to a USB HID modifier byte.
pub fn map_modifiers(modifiers: u8, macbook_placement: bool) -> u8 {
    if !macbook_placement {
        return modifiers;
    }
    const ALT: u8 = 0b0100_0100;
    const GUI: u8 = 0b1000_1000;
    (modifiers & !(ALT | GUI)) | ((modifiers & ALT) << 1) | ((modifiers & GUI) >> 1)
}

pub fn keyboard_report(keys: impl IntoIterator<Item = u8>, macbook_placement: bool) -> [u8; 8] {
    let mut pressed = [false; 102];
    let mut report = [0; 8];
    for key in keys {
        match key {
            4..=101 => pressed[key as usize] = true,
            224..=231 => report[0] |= 1 << (key - 224),
            _ => {}
        }
    }
    report[0] = map_modifiers(report[0], macbook_placement);
    let mut ordinary = pressed.into_iter().enumerate().filter(|(_, down)| *down);
    for slot in &mut report[2..] {
        if let Some((key, _)) = ordinary.next() {
            *slot = key as u8;
        }
    }
    if ordinary.next().is_some() {
        report[2..].fill(1);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_chords_rollover_and_release() {
        assert_eq!(
            keyboard_report([4, 4, 225, 226, 231], true),
            [0x4a, 0, 4, 0, 0, 0, 0, 0]
        );
        assert_eq!(keyboard_report(4..11, false), [0, 0, 1, 1, 1, 1, 1, 1]);
        assert_eq!(keyboard_report([], true), [0; 8]);
        for modifiers in 0..=255 {
            assert_eq!(map_modifiers(modifiers, false), modifiers);
            assert_eq!(
                map_modifiers(map_modifiers(modifiers, true), true),
                modifiers
            );
        }
    }
}
