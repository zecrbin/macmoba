use mobamac_term::{Arrow, CwdEvent, InputEvent, LocalPty, OscSniffer, Side, Terminal};
use std::{
    io::Read,
    sync::mpsc,
    time::{Duration, Instant},
};

#[test]
fn osc_boundaries_and_host() {
    let data = b"\x1b]7;file://HOST/a%FF%20b\x1b\\\x1b]133;A\x07\x1b]7;file://guest/tmp\x07";
    for split in 0..=data.len() {
        let mut parser = OscSniffer::new("host");
        let mut events = parser.feed(&data[..split]);
        events.extend(parser.feed(&data[split..]));
        assert!(
            matches!(&events[..], [CwdEvent::Directory(path), CwdEvent::Prompt('A'), CwdEvent::ForeignHost(host)] if path.as_bytes()==b"/a\xff b" && host=="guest")
        );
    }
}

#[test]
fn osc_rejects_invalid_and_recovers() {
    let mut parser = OscSniffer::new("host");
    for data in [
        b"\x1b]7;file://host/%00\x07".as_slice(),
        b"\x1b]7;file://host/%xz\x07",
        b"\x1b]7;https://host/path\x07",
    ] {
        assert!(parser.feed(data).is_empty());
    }
    let mut input = b"\x1b]7;file://host/".to_vec();
    input.extend(std::iter::repeat_n(b'x', 13000));
    input.extend(b"\x07\x1b]133;D;0\x07");
    assert_eq!(parser.feed(&input), vec![CwdEvent::Prompt('D')]);
}

#[test]
fn terminal_modes_and_damage() {
    let mut term = Terminal::new(30, 10, "local");
    assert_eq!(term.encode(&InputEvent::Arrow(Arrow::Up)), b"\x1b[A");
    assert_eq!(
        term.encode(&InputEvent::Paste("好".into())),
        "好".as_bytes()
    );
    term.feed(b"\x1b[?1h\x1b[?2004h");
    assert_eq!(term.encode(&InputEvent::Arrow(Arrow::Up)), b"\x1bOA");
    assert_eq!(
        term.encode(&InputEvent::Paste("好".into())),
        "\x1b[200~好\x1b[201~".as_bytes()
    );
    assert_eq!(term.frame().rows.len(), 10);
    term.feed(b"A");
    let frame = term.frame();
    assert_eq!(frame.cursor, Some((1, 0)));
    assert_eq!(frame.rows.len(), 1);
    assert_eq!(frame.rows[0].1[0].text, "A");
}

#[test]
fn zsh_executes_in_resized_pty() {
    let mut shell = LocalPty::spawn_clean(40, 12).unwrap();
    shell.resize(73, 19).unwrap();
    let mut reader = shell.reader().unwrap();
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut buf = [0; 4096];
        let mut capture = String::new();
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            capture.push_str(&String::from_utf8_lossy(&buf[..n]));
            if capture.contains("verified_19 73") {
                let _ = tx.send(());
                break;
            }
        }
    });
    shell
        .write(b"printf 'verified_%s\\n' \"$(stty size)\"; exit\r")
        .unwrap();
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    worker.join().unwrap();
}

#[test]
fn large_parse_baseline() {
    let mib: usize = std::env::var("MOBAMAC_PARSE_MIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    assert!(mib > 0);
    let mut term = Terminal::new(200, 60, "local");
    let mut block = vec![b'x'; 65536];
    for line in block.chunks_mut(128) {
        line[126] = b'\r';
        line[127] = b'\n';
    }
    let start = Instant::now();
    for _ in 0..mib * 16 {
        term.feed(&block);
    }
    let seconds = start.elapsed().as_secs_f64();
    term.feed(b"done");
    assert_eq!(term.frame().rows.last().unwrap().1[0].text, "d");
    eprintln!(
        "parse {mib} MiB in {seconds:.3} s = {:.2} MiB/s (200x60, 64 KiB chunks)",
        mib as f64 / seconds
    );
}

#[test]
fn selection_extracts_drag_word_and_line_from_scrollback() {
    let mut t = Terminal::new(20, 2, "local");
    t.feed("one 好\r\ntwo\r\nthree".as_bytes());
    t.scroll(1);
    t.start_selection(0, 0, Side::Left, 1);
    t.extend_selection(2, 0, Side::Right);
    assert_eq!(t.selected_text().as_deref(), Some("one"));
    t.start_selection(1, 0, Side::Right, 2);
    assert_eq!(t.selected_text().as_deref(), Some("one"));
    t.start_selection(0, 0, Side::Right, 3);
    assert_eq!(t.selected_text().unwrap().trim_end(), "one 好");
    assert_eq!(t.frame().rows[0].1[0].text, "o");
}

#[test]
fn terminal_cell_renders_truecolor_and_indexed_background() {
    let mut t = Terminal::new(20, 2, "local");
    t.feed(b"\x1b[38;2;17;34;51;48;5;196mA");
    let cell = &t.frame().rows[0].1[0];
    assert_eq!((cell.fg, cell.bg), (0x112233, 0xff0000));
}
