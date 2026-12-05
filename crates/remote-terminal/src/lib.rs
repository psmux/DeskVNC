#![forbid(unsafe_code)]

//! VT screen state for a remote PTY. Terminal display state owns no network.

pub use vt100::Color;

mod input;

const MAX_COLS: u16 = 300;
const MAX_ROWS: u16 = 160;
const MAX_SCROLLBACK: usize = 10_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub dim: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Run {
    pub style: Style,
    pub text: String,
    pub width: u16,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub cols: u16,
    pub rows: Vec<Vec<Run>>,
    pub cursor: Option<(u16, u16)>,
    pub scrollback: usize,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    pub text: String,
}

pub struct Terminal {
    parser: vt100::Parser,
    input_state: InputState,
}

#[derive(Clone, Copy, Default)]
enum InputState {
    #[default]
    Text,
    Escape,
    String {
        osc: bool,
        escaped: bool,
    },
}

impl Terminal {
    pub fn new(rows: u16, cols: u16, scrollback: usize) -> Self {
        let (rows, cols) = geometry(rows, cols);
        Self {
            parser: vt100::Parser::new(rows, cols, scrollback.min(MAX_SCROLLBACK)),
            input_state: InputState::Text,
        }
    }

    /// Process ordered PTY bytes. Control strings such as OSC are ignored:
    /// the native terminal has no title, hyperlink or clipboard authority,
    /// and an unterminated string must not accumulate in the parser.
    pub fn advance(&mut self, bytes: &[u8]) {
        let mut allowed = Vec::with_capacity(bytes.len().min(4096));
        for &byte in bytes {
            match self.input_state {
                InputState::Text if byte == 0x1b => self.input_state = InputState::Escape,
                InputState::Text => allowed.push(byte),
                InputState::Escape => match byte {
                    b']' | b'P' | b'^' | b'_' | b'X' => {
                        self.input_state = InputState::String {
                            osc: byte == b']',
                            escaped: false,
                        };
                    }
                    0x1b => allowed.push(0x1b),
                    _ => {
                        allowed.extend_from_slice(&[0x1b, byte]);
                        self.input_state = InputState::Text;
                    }
                },
                InputState::String { osc, escaped } => {
                    self.input_state = if (osc && byte == 0x07)
                        || (escaped && byte == b'\\')
                        || matches!(byte, 0x18 | 0x1a)
                    {
                        InputState::Text
                    } else {
                        InputState::String {
                            osc,
                            escaped: byte == 0x1b,
                        }
                    };
                }
            }
            if allowed.len() >= 4096 {
                self.parser.process(&allowed);
                allowed.clear();
            }
        }
        self.parser.process(&allowed);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) -> (u16, u16) {
        let size = geometry(rows, cols);
        self.parser.screen_mut().set_size(size.0, size.1);
        size
    }

    pub fn scroll(&mut self, delta: i32) {
        let screen = self.parser.screen_mut();
        screen.set_scrollback(screen.scrollback().saturating_add_signed(delta as isize));
    }

    pub fn frame(&self) -> Frame {
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let cursor =
            (!screen.hide_cursor() && screen.scrollback() == 0).then(|| screen.cursor_position());
        let rows = (0..rows)
            .map(|row| {
                let mut runs: Vec<Run> = Vec::new();
                for col in 0..cols {
                    let Some(cell) = screen.cell(row, col) else {
                        continue;
                    };
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let style = Style {
                        fg: cell.fgcolor(),
                        bg: cell.bgcolor(),
                        bold: cell.bold(),
                        dim: cell.dim(),
                        italic: cell.italic(),
                        underline: cell.underline(),
                        inverse: cell.inverse() ^ (cursor == Some((row, col))),
                    };
                    let contents = if cell.has_contents() {
                        cell.contents()
                    } else {
                        " "
                    };
                    let width = if cell.is_wide() { 2 } else { 1 };
                    if let Some(run) = runs.last_mut().filter(|run| run.style == style) {
                        run.text.push_str(contents);
                        run.width += width;
                    } else {
                        runs.push(Run {
                            style,
                            width,
                            text: contents.to_owned(),
                        });
                    }
                }
                runs
            })
            .collect();
        Frame {
            cols,
            rows,
            cursor,
            scrollback: screen.scrollback(),
            application_cursor: screen.application_cursor(),
            bracketed_paste: screen.bracketed_paste(),
            text: screen.contents(),
        }
    }
}

fn geometry(rows: u16, cols: u16) -> (u16, u16) {
    (rows.clamp(1, MAX_ROWS), cols.clamp(1, MAX_COLS))
}
