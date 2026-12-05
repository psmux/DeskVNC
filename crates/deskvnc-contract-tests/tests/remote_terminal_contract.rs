use remote_terminal::{Color, Terminal};

#[test]
fn split_escape_sequences_apply_color_and_terminal_modes() {
    let mut terminal = Terminal::new(4, 20, 10);
    terminal.advance(b"before \x1b[3");
    terminal.advance(b"1mred\x1b[0m\x1b[?1h\x1b[?2004h");
    let frame = terminal.frame();
    assert_eq!(frame.text.trim(), "before red");
    assert!(frame.application_cursor);
    assert!(frame.bracketed_paste);
    assert!(frame.rows[0]
        .iter()
        .any(|run| run.text == "red" && run.style.fg == Color::Idx(1)));
}

#[test]
fn open_ended_control_strings_are_ignored_across_chunks() {
    let mut terminal = Terminal::new(4, 20, 10);
    terminal.advance(b"ok\x1b");
    terminal.advance(b"]52;c;");
    for _ in 0..32 {
        terminal.advance(&[b'x'; 4096]);
    }
    assert_eq!(terminal.frame().text.trim(), "ok");
    terminal.advance(b"\x1b");
    terminal.advance(b"\\rest");
    assert_eq!(terminal.frame().text.trim(), "okrest");
}

#[test]
fn scrollback_and_resize_report_the_current_view() {
    let mut terminal = Terminal::new(2, 20, 10);
    terminal.advance(b"one\r\ntwo\r\nthree");
    assert_eq!(terminal.frame().text.trim(), "two\nthree");
    terminal.scroll(1);
    let frame = terminal.frame();
    assert_eq!(frame.scrollback, 1);
    assert!(frame.text.starts_with("one"));
    assert_eq!(frame.cursor, None);
    assert_eq!(terminal.resize(0, u16::MAX), (1, 300));
}

#[test]
fn keyboard_and_paste_follow_terminal_modes() {
    let mut terminal = Terminal::new(4, 20, 10);
    let frame = terminal.frame();
    assert_eq!(
        frame.key("up", None, false, false, false).unwrap(),
        b"\x1b[A"
    );
    assert_eq!(
        frame.key("c", Some("c"), true, false, false).unwrap(),
        b"\x03"
    );
    assert_eq!(
        frame.key("z", Some("z"), false, true, false).unwrap(),
        b"\x1bz"
    );
    assert_eq!(frame.paste("line\nnext"), b"line\rnext");
    terminal.advance(b"\x1b[?1h\x1b[?2004h");
    let frame = terminal.frame();
    assert_eq!(
        frame.key("up", None, false, false, false).unwrap(),
        b"\x1bOA"
    );
    assert_eq!(frame.paste("a\x1b[201~\nb"), b"\x1b[200~a[201~\nb\x1b[201~");
}
