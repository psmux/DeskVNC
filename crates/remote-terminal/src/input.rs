use crate::Frame;

impl Frame {
    /// Encode a keyboard action from the focused terminal.
    pub fn key(
        &self,
        key: &str,
        text: Option<&str>,
        control: bool,
        alt: bool,
        shift: bool,
    ) -> Option<Vec<u8>> {
        let sequence = match key {
            "enter" | "return" => "\r",
            "escape" => "\x1b",
            "backspace" => "\x7f",
            "tab" if shift => "\x1b[Z",
            "tab" => "\t",
            "up" if self.application_cursor => "\x1bOA",
            "down" if self.application_cursor => "\x1bOB",
            "right" if self.application_cursor => "\x1bOC",
            "left" if self.application_cursor => "\x1bOD",
            "up" => "\x1b[A",
            "down" => "\x1b[B",
            "right" => "\x1b[C",
            "left" => "\x1b[D",
            "home" => "\x1b[H",
            "end" => "\x1b[F",
            "insert" => "\x1b[2~",
            "delete" => "\x1b[3~",
            "pageup" => "\x1b[5~",
            "pagedown" => "\x1b[6~",
            "f1" => "\x1bOP",
            "f2" => "\x1bOQ",
            "f3" => "\x1bOR",
            "f4" => "\x1bOS",
            "f5" => "\x1b[15~",
            "f6" => "\x1b[17~",
            "f7" => "\x1b[18~",
            "f8" => "\x1b[19~",
            "f10" => "\x1b[21~",
            "f11" => "\x1b[23~",
            _ if control && key.len() == 1 => {
                let byte = key.as_bytes()[0].to_ascii_uppercase();
                if matches!(byte, b'@'..=b'_') {
                    let mut encoded = Vec::with_capacity(2);
                    if alt {
                        encoded.push(0x1b);
                    }
                    encoded.push(byte & 0x1f);
                    return Some(encoded);
                }
                return None;
            }
            _ => text.or_else(|| (key.chars().count() == 1).then_some(key))?,
        };
        let mut encoded = Vec::with_capacity(sequence.len() + usize::from(alt));
        if alt {
            encoded.push(0x1b);
        }
        encoded.extend_from_slice(sequence.as_bytes());
        Some(encoded)
    }

    /// Paste text without allowing its contents to escape bracketed paste.
    pub fn paste(&self, text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        if self.bracketed_paste {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        for &byte in text.as_bytes() {
            match byte {
                b'\n' if !self.bracketed_paste => bytes.push(b'\r'),
                b'\r' | b'\n' | b'\t' | 0x20..=0x7e | 0x80..=0xff => bytes.push(byte),
                _ => {}
            }
        }
        if self.bracketed_paste {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        bytes
    }
}
