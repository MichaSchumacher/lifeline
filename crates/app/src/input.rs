//! Maus und Tastatur am Host einspielen (eigener Thread, weil enigo nicht
//! zwischen Threads wandern darf).

use std::sync::mpsc;

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use lifeline_protocol::session::{InputEvent, MonitorInfo, MouseButton};

pub struct Input {
    tx: mpsc::Sender<(InputEvent, Vec<MonitorInfo>)>,
}

impl Input {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel::<(InputEvent, Vec<MonitorInfo>)>();
        std::thread::Builder::new()
            .name("lifeline-input".into())
            .spawn(move || {
                crate::desk::follow();
                let mut enigo = match Enigo::new(&Settings::default()) {
                    Ok(e) => e,
                    Err(e) => {
                        eprintln!("Eingaben nicht möglich: {e}");
                        return;
                    }
                };
                while let Ok((ev, monitors)) = rx.recv() {
                    crate::desk::follow();
                    apply(&mut enigo, ev, &monitors);
                }
            })
            .expect("Eingabe-Thread");
        Input { tx }
    }

    pub fn send(&self, ev: InputEvent, monitors: Vec<MonitorInfo>) {
        let _ = self.tx.send((ev, monitors));
    }
}

fn apply(e: &mut Enigo, ev: InputEvent, monitors: &[MonitorInfo]) {
    match ev {
        InputEvent::MouseMove { monitor, x, y } => {
            let Some(m) = monitors.iter().find(|m| m.id == monitor).or_else(|| monitors.iter().find(|m| m.primary))
            else {
                return;
            };
            let px = m.x + (x.clamp(0.0, 1.0) * (m.width.saturating_sub(1)) as f32).round() as i32;
            let py = m.y + (y.clamp(0.0, 1.0) * (m.height.saturating_sub(1)) as f32).round() as i32;
            let _ = e.move_mouse(px, py, Coordinate::Abs);
        }
        InputEvent::MouseButton { button, down } => {
            let b = match button {
                MouseButton::Left => Button::Left,
                MouseButton::Right => Button::Right,
                MouseButton::Middle => Button::Middle,
            };
            let _ = e.button(b, if down { Direction::Press } else { Direction::Release });
        }
        InputEvent::Wheel { dx, dy } => {
            if dy != 0 {
                let _ = e.scroll(dy.clamp(-20, 20), Axis::Vertical);
            }
            if dx != 0 {
                let _ = e.scroll(dx.clamp(-20, 20), Axis::Horizontal);
            }
        }
        InputEvent::Key { code, down } => {
            if let Some(k) = key_for(&code) {
                let _ = e.key(k, if down { Direction::Press } else { Direction::Release });
            }
        }
        InputEvent::Text { text } => {
            let text: String = text.chars().filter(|c| !c.is_control()).take(1000).collect();
            if !text.is_empty() {
                let _ = e.text(&text);
            }
        }
        InputEvent::Special { name } => special(e, &name),
    }
}

/// Tastenkombinationen der Sondertasten-Leiste, die als Ganzes gedrückt werden
fn special(e: &mut Enigo, name: &str) {
    let combo: Vec<Key> = match name {
        // Copilot-Taste (Windows 11): Win + Umschalt + F23
        #[cfg(not(target_os = "macos"))]
        "copilot" => vec![Key::Meta, Key::Shift, Key::F23],
        // Startmenü / Spotlight
        "start" => {
            if cfg!(target_os = "macos") {
                vec![Key::Meta, Key::Space]
            } else {
                vec![Key::Meta]
            }
        }
        // Task-Manager bzw. „Sofort beenden“
        "taskmanager" => {
            if cfg!(target_os = "macos") {
                vec![Key::Meta, Key::Alt, Key::Escape]
            } else {
                vec![Key::Control, Key::Shift, Key::Escape]
            }
        }
        // Bildschirm sperren
        "lock" => {
            if cfg!(target_os = "macos") {
                vec![Key::Control, Key::Meta, Key::Unicode('q')]
            } else {
                vec![Key::Meta, Key::Unicode('l')]
            }
        }
        _ => return,
    };
    for k in &combo {
        let _ = e.key(*k, Direction::Press);
    }
    for k in combo.iter().rev() {
        let _ = e.key(*k, Direction::Release);
    }
}

/// `KeyboardEvent.code` → Taste. Zeichen ohne Modifikatoren kommen als `Text`.
fn key_for(code: &str) -> Option<Key> {
    // Zeichen nach Tastaturlayout des Supporters (z. B. Strg+Z auf deutscher Tastatur)
    if let Some(c) = code.strip_prefix("Char:") {
        let mut it = c.chars();
        let ch = it.next()?;
        return if it.next().is_none() { Some(Key::Unicode(ch.to_lowercase().next().unwrap_or(ch))) } else { None };
    }
    if let Some(c) = code.strip_prefix("Key") {
        let ch = c.chars().next()?.to_ascii_lowercase();
        return Some(Key::Unicode(ch));
    }
    if let Some(d) = code.strip_prefix("Digit") {
        return d.chars().next().map(Key::Unicode);
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        return f_key(n);
    }
    Some(match code {
        "Enter" | "NumpadEnter" => Key::Return,
        "Backspace" => Key::Backspace,
        "Tab" => Key::Tab,
        "Escape" => Key::Escape,
        "Space" => Key::Space,
        "Delete" => Key::Delete,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "ArrowUp" => Key::UpArrow,
        "ArrowDown" => Key::DownArrow,
        "ArrowLeft" => Key::LeftArrow,
        "ArrowRight" => Key::RightArrow,
        "CapsLock" => Key::CapsLock,
        "ShiftLeft" | "ShiftRight" => Key::Shift,
        "ControlLeft" | "ControlRight" => Key::Control,
        "AltLeft" => Key::Alt,
        // AltGr: unter Windows rechte Alt-Taste, sonst Alt/Option
        #[cfg(target_os = "windows")]
        "AltRight" => Key::RMenu,
        #[cfg(not(target_os = "windows"))]
        "AltRight" => Key::Alt,
        "MetaLeft" | "MetaRight" | "OSLeft" | "OSRight" => Key::Meta,
        #[cfg(not(target_os = "macos"))]
        "Insert" => Key::Insert,
        #[cfg(not(target_os = "macos"))]
        "PrintScreen" => Key::PrintScr,
        #[cfg(not(target_os = "macos"))]
        "NumLock" => Key::Numlock,
        #[cfg(not(target_os = "macos"))]
        "Pause" => Key::Pause,
        #[cfg(target_os = "windows")]
        "ContextMenu" => Key::Apps,
        "Minus" => Key::Unicode('-'),
        "Equal" => Key::Unicode('='),
        "BracketLeft" => Key::Unicode('['),
        "BracketRight" => Key::Unicode(']'),
        "Backslash" => Key::Unicode('\\'),
        "Semicolon" => Key::Unicode(';'),
        "Quote" => Key::Unicode('\''),
        "Comma" => Key::Unicode(','),
        "Period" => Key::Unicode('.'),
        "Slash" => Key::Unicode('/'),
        "Backquote" => Key::Unicode('`'),
        _ => return None,
    })
}

fn f_key(n: u8) -> Option<Key> {
    Some(match n {
        1 => Key::F1,
        2 => Key::F2,
        3 => Key::F3,
        4 => Key::F4,
        5 => Key::F5,
        6 => Key::F6,
        7 => Key::F7,
        8 => Key::F8,
        9 => Key::F9,
        10 => Key::F10,
        11 => Key::F11,
        12 => Key::F12,
        13 => Key::F13,
        14 => Key::F14,
        15 => Key::F15,
        16 => Key::F16,
        17 => Key::F17,
        18 => Key::F18,
        19 => Key::F19,
        20 => Key::F20,
        #[cfg(not(target_os = "macos"))]
        21 => Key::F21,
        #[cfg(not(target_os = "macos"))]
        22 => Key::F22,
        #[cfg(not(target_os = "macos"))]
        23 => Key::F23,
        #[cfg(not(target_os = "macos"))]
        24 => Key::F24,
        _ => return None,
    })
}
