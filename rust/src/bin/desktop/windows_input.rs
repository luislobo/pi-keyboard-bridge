use super::{Link, View};
use pi_bridge::{
    keyboard_report,
    protocol::{Command, HEARTBEAT, Result, Target},
};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::SyncSender,
    },
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::GetAsyncKeyState,
        WindowsAndMessaging::{
            CallNextHookEx, GetCursorPos, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED,
            LLKHF_UP, LLMHF_INJECTED, MSLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx,
            WH_KEYBOARD_LL, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
            WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN,
            WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
        },
    },
};

thread_local! {
    static CAPTURE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub struct WindowsInput {
    keyboard: HHOOK,
    mouse: HHOOK,
}

struct State {
    commands: SyncSender<Command>,
    view: Arc<Mutex<View>>,
    stopped: Arc<AtomicBool>,
    returned: bool,
    anchor: POINT,
    keys: BTreeSet<u8>,
    buttons: u8,
    wheel: i32,
    pan: i32,
    placement: bool,
}

impl State {
    fn fresh(&self) -> bool {
        !self.returned
            && !self.stopped.load(Relaxed)
            && self.view.lock().is_ok_and(|view| {
                view.status
                    .as_ref()
                    .is_some_and(|status| status.ready && status.target == Target::Usb)
                    && view
                        .last_status
                        .is_some_and(|at| at.elapsed() < HEARTBEAT * 4)
            })
    }

    fn send(&self, command: Command) -> bool {
        if self.commands.try_send(command).is_ok() {
            true
        } else {
            self.stopped.store(true, Relaxed);
            false
        }
    }
}

impl WindowsInput {
    pub fn idle() -> bool {
        // The high bit reports a currently held physical key or mouse button.
        (1..=254).all(|key| unsafe { GetAsyncKeyState(key) } >= 0)
    }

    pub fn start(link: &Link, placement: bool) -> Result<Self> {
        let mut anchor = POINT { x: 0, y: 0 };
        // Install the hooks on the thread that owns the SDL message pump.
        let hooks = unsafe {
            if GetCursorPos(&mut anchor) == 0 {
                return Err(io::Error::last_os_error().into());
            }
            let module = GetModuleHandleW(std::ptr::null());
            let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_event), module, 0);
            if keyboard.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_event), module, 0);
            if mouse.is_null() {
                let error = io::Error::last_os_error();
                UnhookWindowsHookEx(keyboard);
                return Err(error.into());
            }
            Self { keyboard, mouse }
        };
        CAPTURE.with(|capture| {
            *capture.borrow_mut() = Some(State {
                commands: link.commands.clone(),
                view: Arc::clone(&link.view),
                stopped: Arc::clone(&link.stopped),
                returned: false,
                anchor,
                keys: BTreeSet::new(),
                buttons: 0,
                wheel: 0,
                pan: 0,
                placement,
            })
        });
        Ok(hooks)
    }

    pub fn returned() -> bool {
        CAPTURE.with(|capture| {
            capture
                .borrow()
                .as_ref()
                .is_some_and(|state| state.returned)
        })
    }
}

impl Drop for WindowsInput {
    fn drop(&mut self) {
        CAPTURE.with(|capture| capture.borrow_mut().take());
        // The handles were obtained on this thread and are owned by this instance.
        unsafe {
            UnhookWindowsHookEx(self.mouse);
            UnhookWindowsHookEx(self.keyboard);
        }
    }
}

unsafe extern "system" fn keyboard_event(code: i32, message: WPARAM, event: LPARAM) -> LRESULT {
    if code >= 0 {
        // Windows provides a KBDLLHOOKSTRUCT pointer for a low-level keyboard notification.
        let event = unsafe { &*(event as *const KBDLLHOOKSTRUCT) };
        if event.flags & LLKHF_INJECTED == 0
            && CAPTURE.with(|capture| {
                let mut capture = capture.borrow_mut();
                let Some(state) = capture.as_mut().filter(|state| state.fresh()) else {
                    return false;
                };
                let usage = usage(
                    event.scanCode as usize,
                    event.flags & LLKHF_EXTENDED != 0,
                    event.vkCode,
                );
                let down = event.flags & LLKHF_UP == 0;
                if down
                    && usage == 0x45
                    && (state.keys.contains(&0xe0) || state.keys.contains(&0xe4))
                    && (state.keys.contains(&0xe2) || state.keys.contains(&0xe6))
                {
                    state.returned = true;
                    state.send(Command::Select {
                        target: Target::Local,
                    });
                    return true;
                }
                let changed = if usage == 0 {
                    false
                } else if down {
                    state.keys.insert(usage)
                } else {
                    state.keys.remove(&usage)
                };
                if changed {
                    return state.send(Command::Key {
                        report: keyboard_report(state.keys.iter().copied(), state.placement),
                    });
                }
                true
            })
        {
            return 1;
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, message, event) }
}

unsafe extern "system" fn mouse_event(code: i32, message: WPARAM, event: LPARAM) -> LRESULT {
    if code >= 0 {
        // Windows provides an MSLLHOOKSTRUCT pointer for a low-level mouse notification.
        let event = unsafe { &*(event as *const MSLLHOOKSTRUCT) };
        if event.flags & LLMHF_INJECTED == 0
            && CAPTURE.with(|capture| {
                let mut capture = capture.borrow_mut();
                let Some(state) = capture.as_mut().filter(|state| state.fresh()) else {
                    return false;
                };
                let (mut dx, mut dy, mut wheel, mut pan) = (0, 0, 0, 0);
                let high = (event.mouseData >> 16) as u16;
                let extra = if high == 1 { 8 } else { 16 };
                match message as u32 {
                    WM_MOUSEMOVE => {
                        dx = (event.pt.x - state.anchor.x).clamp(-100000, 100000);
                        dy = (event.pt.y - state.anchor.y).clamp(-100000, 100000);
                        if dx == 0 && dy == 0 {
                            return true;
                        }
                    }
                    WM_LBUTTONDOWN => state.buttons |= 1,
                    WM_LBUTTONUP => state.buttons &= !1,
                    WM_RBUTTONDOWN => state.buttons |= 2,
                    WM_RBUTTONUP => state.buttons &= !2,
                    WM_MBUTTONDOWN => state.buttons |= 4,
                    WM_MBUTTONUP => state.buttons &= !4,
                    WM_XBUTTONDOWN => state.buttons |= extra,
                    WM_XBUTTONUP => state.buttons &= !extra,
                    WM_MOUSEWHEEL => {
                        state.wheel += i32::from(high as i16);
                        wheel = state.wheel / 120;
                        state.wheel %= 120;
                    }
                    WM_MOUSEHWHEEL => {
                        state.pan += i32::from(high as i16);
                        pan = state.pan / 120;
                        state.pan %= 120;
                    }
                    _ => return false,
                }
                state.send(Command::Mouse {
                    buttons: state.buttons,
                    dx,
                    dy,
                    wheel,
                    pan,
                })
            })
        {
            return 1;
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, message, event) }
}

fn usage(scan: usize, extended: bool, vk: u32) -> u8 {
    const STANDARD: [u8; 89] = [
        0, 0x29, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e, 0x2a,
        0x2b, 0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30, 0x28, 0xe0,
        0x04, 0x16, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34, 0x35, 0xe1, 0x31, 0x1d,
        0x1b, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0xe5, 0x55, 0xe2, 0x2c, 0x39, 0x3a,
        0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42, 0x43, 0x53, 0x47, 0x5f, 0x60, 0x61, 0x56,
        0x5c, 0x5d, 0x5e, 0x57, 0x59, 0x5a, 0x5b, 0x62, 0x63, 0, 0, 0x64, 0x44, 0x45,
    ];
    const EXTENDED: [u8; 94] = [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x58,
        0xe4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x54, 0, 0x46,
        0xe6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x4a, 0x52, 0x4b, 0, 0x50, 0, 0x4f, 0,
        0x4d, 0x51, 0x4e, 0x49, 0x4c, 0, 0, 0, 0, 0, 0, 0, 0xe3, 0xe7, 0x65,
    ];
    if vk == 0x13 {
        return 0x48;
    }
    let table: &[u8] = if extended { &EXTENDED } else { &STANDARD };
    table.get(scan).copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_scancodes_map_to_usb_usages() {
        assert_eq!(usage(0x1e, false, 0x41), 4);
        assert_eq!(usage(0x38, false, 0xa4), 0xe2);
        assert_eq!(usage(0x38, true, 0xa5), 0xe6);
        assert_eq!(usage(0x5b, true, 0x5b), 0xe3);
        assert_eq!(usage(0x58, false, 0x7b), 0x45);
        assert_eq!(usage(0, false, 0x13), 0x48);
    }
}
