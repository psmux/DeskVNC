use gpui::{
    canvas, div, prelude::*, px, rgb, AnyElement, ClipboardItem, Context, FontWeight, Keystroke,
    ScrollDelta,
};
use remote_core::ClientCommand;
use remote_terminal::Color;

use super::Library;
use crate::viewer::Viewer;

impl Library {
    pub(super) fn terminal_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        let Some(viewer) = self.viewer() else { return };
        let Some(frame) = &viewer.presentation.terminal else {
            return;
        };
        let modifiers = key.modifiers;
        let clipboard_shortcut = modifiers.platform || modifiers.control && modifiers.shift;
        let data = match key.key.as_str() {
            "c" if clipboard_shortcut => {
                cx.write_to_clipboard(ClipboardItem::new_string(frame.text.clone()));
                None
            }
            "v" if clipboard_shortcut => cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .map(|text| frame.paste(&text)),
            _ if modifiers.platform => None,
            _ => frame.key(
                &key.key,
                key.key_char.as_deref(),
                modifiers.control,
                modifiers.alt,
                modifiers.shift,
            ),
        };
        if let Some(data) = data {
            let result = if data.len() > 1024 * 1024 {
                Err(anyhow::anyhow!("Terminal paste exceeds 1 MiB"))
            } else {
                viewer.command(ClientCommand::TerminalInput(data.into()))
            };
            if result.is_err() {
                self.set_result(result, cx);
            }
        }
    }

    pub(super) fn terminal_surface(
        &self,
        viewer: &Viewer,
        interactive: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let font = viewer.terminal_font;
        let cell_width = px((font * 0.62).ceil());
        let line_height = px((font * 1.35).ceil());
        let layout = viewer.terminal_layout.clone();
        let background = 0x11151c;
        let foreground = 0xe7ebf3;
        let surface = div()
            .id("ssh-terminal")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(background))
            .child(
                canvas(
                    move |bounds, _, _| {
                        let width: f32 = ((bounds.size.width - px(16.)) / cell_width).floor();
                        let height: f32 = ((bounds.size.height - px(16.)) / line_height).floor();
                        if let Some(layout) = &layout {
                            if width >= 2. && height >= 2. {
                                layout.send_if_modified(|previous| {
                                    let next = (height as u16, width as u16);
                                    if *previous == next {
                                        return false;
                                    }
                                    *previous = next;
                                    true
                                });
                            }
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .p_2()
                    .font_family(if cfg!(target_os = "macos") {
                        "Menlo"
                    } else if cfg!(windows) {
                        "Consolas"
                    } else {
                        "monospace"
                    })
                    .text_size(px(font))
                    .line_height(line_height)
                    .children(viewer.presentation.terminal.iter().flat_map(|frame| {
                        frame.rows.iter().map(|row| {
                            div().flex().h(line_height).children(row.iter().map(|run| {
                                let mut fg = terminal_color(run.style.fg, foreground);
                                let mut bg = terminal_color(run.style.bg, background);
                                if run.style.inverse {
                                    std::mem::swap(&mut fg, &mut bg);
                                }
                                div()
                                    .w(cell_width * f32::from(run.width))
                                    .flex_shrink_0()
                                    .overflow_hidden()
                                    .bg(rgb(bg))
                                    .text_color(rgb(fg))
                                    .whitespace_nowrap()
                                    .when(run.style.bold, |span| span.font_weight(FontWeight::BOLD))
                                    .when(run.style.italic, |span| span.italic())
                                    .when(run.style.underline, |span| span.underline())
                                    .when(run.style.dim, |span| span.opacity(0.7))
                                    .child(run.text.clone())
                            }))
                        })
                    })),
            );
        surface
            .when(interactive, |surface| {
                surface.on_scroll_wheel(cx.listener(
                    move |this, event: &gpui::ScrollWheelEvent, _, cx| {
                        let lines = match event.delta {
                            ScrollDelta::Lines(point) => point.y,
                            ScrollDelta::Pixels(point) => {
                                f32::from(point.y) / f32::from(line_height)
                            }
                        };
                        if let Some(viewer) = this.viewer() {
                            viewer.scroll_terminal(lines.round().clamp(-160., 160.) as i32);
                            cx.stop_propagation();
                        }
                    },
                ))
            })
            .into_any_element()
    }
}

fn terminal_color(color: Color, default: u32) -> u32 {
    const ANSI: [u32; 16] = [
        0x15191e, 0xcb6068, 0x83ba76, 0xd9b96b, 0x689bea, 0xc98ce8, 0x5cbcbc, 0xd3d9e3, 0x657185,
        0xf48691, 0x9add8a, 0xf0d68e, 0x9ac4ff, 0xe7a6fd, 0x75e1e1, 0xffffff,
    ];
    let pack = |r: u8, g: u8, b: u8| u32::from_be_bytes([0, r, g, b]);
    match color {
        Color::Default => default,
        Color::Rgb(r, g, b) => pack(r, g, b),
        Color::Idx(index @ 0..=15) => ANSI[index as usize],
        Color::Idx(index @ 16..=231) => {
            let index = index - 16;
            let component = |value| [0, 95, 135, 175, 215, 255][value as usize];
            pack(
                component(index / 36),
                component(index / 6 % 6),
                component(index % 6),
            )
        }
        Color::Idx(index) => {
            let level = 8 + (index - 232) * 10;
            pack(level, level, level)
        }
    }
}
