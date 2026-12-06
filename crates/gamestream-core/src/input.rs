//! Translate shared desktop input into Sunshine's ordered control messages.
use anyhow::Result;
use remote_core::{keys::NAMED_KEYS, ClientCommand};
use starfire_core::input::{self, MouseButton};

pub(crate) struct Input {
    size: (i16, i16),
    view_only: bool,
    position: Option<(i16, i16)>,
    buttons: u16,
    keys: Vec<u16>,
}

impl Input {
    pub fn new(size: (u16, u16), view_only: bool) -> Self {
        Self {
            size: (size.0 as i16, size.1 as i16),
            view_only,
            position: None,
            buttons: 0,
            keys: Vec::new(),
        }
    }

    pub fn apply(
        &mut self,
        cmd: ClientCommand,
        mut send: impl FnMut(Vec<u8>) -> Result<()>,
    ) -> Result<()> {
        match cmd {
            ClientCommand::SetViewOnly(locked) => {
                self.view_only = locked;
                if locked {
                    self.release(&mut send)?;
                }
            }
            ClientCommand::ReleaseAllKeys => self.release(&mut send)?,
            ClientCommand::Pointer { x, y, button_mask } if !self.view_only => {
                let (w, h) = self.size;
                let point = (x.min((w - 1) as u16) as i16, y.min((h - 1) as u16) as i16);
                if self.position != Some(point) {
                    send(input::mouse_move_abs(point.0, point.1, w - 1, h - 1))?;
                    self.position = Some(point);
                }
                let pressed = button_mask & !self.buttons;
                self.set_buttons(button_mask, &mut send)?;
                for (mask, amount) in [(8, 120), (16, -120), (32, -120), (64, 120)] {
                    if pressed & mask != 0 {
                        send(if mask < 32 {
                            input::scroll_vertical(amount)
                        } else {
                            input::scroll_horizontal(amount)
                        })?;
                    }
                }
            }
            ClientCommand::Key {
                keysym,
                keycode,
                down,
            } if !self.view_only => {
                let sym = keycode
                    .and_then(|scan| NAMED_KEYS.iter().find(|k| scan != 0 && k.scancode == scan))
                    .map_or(keysym, |k| k.keysym);
                if let Some(vk) = virtual_key(sym) {
                    if down {
                        if !self.keys.contains(&vk) {
                            self.keys.push(vk);
                        }
                    } else if let Some(index) = self.keys.iter().position(|k| *k == vk) {
                        self.keys.remove(index);
                    } else {
                        return Ok(());
                    }
                    send(input::key(vk, self.modifiers(), down))?;
                } else if down && self.modifiers() & !1 == 0 {
                    // Local-layout text with no Windows virtual key, e.g.
                    // Cyrillic. Text events carry one UTF-8 scalar, on press.
                    let scalar = match keysym {
                        0xa0..=0xff => Some(keysym),
                        0x0100_0000..=0x0110_ffff => Some(keysym - 0x0100_0000),
                        _ => None,
                    };
                    if let Some(ch) = scalar
                        .and_then(char::from_u32)
                        .filter(|ch| !ch.is_control())
                    {
                        let mut utf8 = [0; 4];
                        let text = ch.encode_utf8(&mut utf8).as_bytes();
                        let mut packet = input::CTRL_TYPE_INPUT.to_le_bytes().to_vec();
                        packet.extend_from_slice(&(4 + text.len() as u32).to_be_bytes());
                        packet.extend_from_slice(&0x17u32.to_le_bytes());
                        packet.extend_from_slice(text);
                        send(packet)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn set_buttons(
        &mut self,
        mask: u16,
        send: &mut impl FnMut(Vec<u8>) -> Result<()>,
    ) -> Result<()> {
        for (bit, button) in [
            (1, MouseButton::Left),
            (2, MouseButton::Middle),
            (4, MouseButton::Right),
        ] {
            if (self.buttons ^ mask) & bit != 0 {
                send(input::mouse_button(button, mask & bit != 0))?;
            }
        }
        self.buttons = mask;
        Ok(())
    }

    fn release(&mut self, send: &mut impl FnMut(Vec<u8>) -> Result<()>) -> Result<()> {
        while let Some(vk) = self.keys.pop() {
            send(input::key(vk, self.modifiers(), false))?;
        }
        self.position = None;
        self.set_buttons(0, send)
    }

    fn modifiers(&self) -> u8 {
        self.keys.iter().fold(0, |mask, vk| {
            mask | match vk {
                0xa0 | 0xa1 => 1,
                0xa2 | 0xa3 => 2,
                0xa4 | 0xa5 => 4,
                0x5b | 0x5c => 8,
                _ => 0,
            }
        })
    }
}

/// NV_KEYBOARD_PACKET carries a Windows virtual key in the low byte.
fn virtual_key(sym: u32) -> Option<u16> {
    let vk = match sym {
        0x61..=0x7a => sym - 32,
        0x30..=0x39 | 0x41..=0x5a | 0x20 => sym,
        0xffbe..=0xffd5 => sym - 0xffbe + 0x70, // F1..F24
        0xffaa..=0xffaf => sym - 0xffaa + 0x6a,
        0xffb0..=0xffb9 => sym - 0xffb0 + 0x60,
        0xff08 => 8,
        0xff09 | 0xfe20 => 9,
        0xff0d | 0xff8d => 13,
        0xff13 => 19,
        0xff1b => 27,
        0xff50 => 0x24,
        0xff51..=0xff54 => sym - 0xff51 + 0x25,
        0xff55 => 0x21,
        0xff56 => 0x22,
        0xff57 => 0x23,
        0xff61 => 0x2c,
        0xff63 => 0x2d,
        0xffff => 0x2e,
        0xff67 => 0x5d,
        0xff7f => 0x90,
        0xff14 => 0x91,
        0xffe5 => 0x14,
        0xffe1..=0xffe4 => sym - 0xffe1 + 0xa0,
        0xffe9..=0xffea => sym - 0xffe9 + 0xa4,
        0xffeb | 0xffe7 => 0x5b,
        0xffec | 0xffe8 => 0x5c,
        0x3b | 0x3a => 0xba,
        0x3d | 0x2b => 0xbb,
        0x2c | 0x3c => 0xbc,
        0x2d | 0x5f => 0xbd,
        0x2e | 0x3e => 0xbe,
        0x2f | 0x3f => 0xbf,
        0x60 | 0x7e => 0xc0,
        0x5b | 0x7b => 0xdb,
        0x5c | 0x7c => 0xdc,
        0x5d | 0x7d => 0xdd,
        0x27 | 0x22 => 0xde,
        0x21 => 0x31,
        0x40 => 0x32,
        0x23 => 0x33,
        0x24 => 0x34,
        0x25 => 0x35,
        0x5e => 0x36,
        0x26 => 0x37,
        0x2a => 0x38,
        0x28 => 0x39,
        0x29 => 0x30,
        _ => return None,
    };
    Some(vk as u16)
}
