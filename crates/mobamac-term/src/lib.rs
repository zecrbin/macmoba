mod osc;
mod pty;

pub use alacritty_terminal::index::Side;
use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point},
    selection::{Selection, SelectionType},
    term::{TermDamage, TermMode, cell::Flags, color::Colors},
    vte::ansi::{Color, NamedColor, Processor, Rgb},
};
pub use mobamac_core::{Arrow, CwdEvent, InputEvent};
pub use osc::OscSniffer;
pub use pty::LocalPty;
use std::sync::mpsc::{self, Receiver, Sender};

struct Size {
    cols: u16,
    rows: u16,
}
impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.cols.max(2).into()
    }
    fn screen_lines(&self) -> usize {
        self.rows.max(1).into()
    }
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
}
struct Responses(Sender<String>);
impl EventListener for Responses {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            let _ = self.0.send(text);
        }
    }
}

#[derive(Debug, Hash, Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub fg: u32,
    pub bg: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub wide_spacer: bool,
}
pub struct Frame {
    pub rows: Vec<(usize, Vec<Cell>)>,
    /// (column, row) in the visible grid.
    pub cursor: Option<(usize, usize)>,
}

pub struct Terminal {
    term: Term<Responses>,
    parser: Processor,
    sniffer: OscSniffer,
    repaint: bool,
    replies: Receiver<String>,
}

impl Terminal {
    pub fn new(cols: u16, rows: u16, host: &str) -> Self {
        let (tx, replies) = mpsc::channel();
        Self {
            term: Term::new(Default::default(), &Size { cols, rows }, Responses(tx)),
            parser: Processor::new(),
            repaint: true,
            sniffer: OscSniffer::new(host),
            replies,
        }
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<CwdEvent> {
        let events = self.sniffer.feed(bytes);
        self.parser.advance(&mut self.term, bytes);
        events
    }
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.term.resize(Size { cols, rows });
    }
    pub fn drain_replies(&mut self) -> Vec<String> {
        self.replies.try_iter().collect()
    }
    pub fn encode(&self, event: &InputEvent) -> Vec<u8> {
        encode(event, *self.term.mode())
    }
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn clear(&mut self) {
        self.term.selection = None;
        self.bottom();
        use alacritty_terminal::vte::ansi::{ClearMode, Handler};
        self.term.clear_screen(ClearMode::All);
        self.term.clear_screen(ClearMode::Saved);
        self.term.goto(0, 0);
    }

    fn selection_endpoint(&self, col: usize, row: usize, side: Side) -> (Point, Side) {
        let grid = self.term.grid();
        let columns = grid.columns();
        let (col, side) = if col >= columns {
            (columns - 1, Side::Right)
        } else {
            (col, side)
        };
        let point = Point::new(
            Line(row.min(grid.screen_lines() - 1) as i32 - grid.display_offset() as i32),
            Column(col),
        );
        (point, side)
    }

    pub fn start_selection(&mut self, col: usize, row: usize, side: Side, clicks: usize) {
        let kind = match clicks {
            1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let (point, side) = self.selection_endpoint(col, row, side);
        self.term.selection = Some(Selection::new(kind, point, side));
        self.repaint = true;
    }

    pub fn extend_selection(&mut self, col: usize, row: usize, side: Side) {
        let (point, side) = self.selection_endpoint(col, row, side);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, side);
            self.repaint = true;
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        self.term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    pub fn frame(&mut self) -> Frame {
        if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|t| t <= std::time::Instant::now())
        {
            self.parser.stop_sync(&mut self.term);
        }
        let height = self.term.screen_lines();
        let dirty: Vec<_> = if std::mem::take(&mut self.repaint) {
            (0..height).collect()
        } else {
            match self.term.damage() {
                TermDamage::Full => (0..height).collect(),
                TermDamage::Partial(lines) => lines.map(|l| l.line).collect(),
            }
        };
        self.term.reset_damage();
        let grid = self.term.grid();
        let selected = self
            .term
            .selection
            .as_ref()
            .and_then(|s| s.to_range(&self.term));
        let rows = dirty
            .into_iter()
            .map(|row| {
                let y = Line(row as i32 - grid.display_offset() as i32);
                let line = &grid[y];
                let cells = (0..grid.columns())
                    .map(|col| {
                        let c = &line[Column(col)];
                        let mut text = c.c.to_string();
                        if let Some(chars) = c.zerowidth() {
                            text.extend(chars);
                        }
                        if c.flags.contains(Flags::HIDDEN) {
                            text = " ".into();
                        }
                        let (mut fg, mut bg) = (
                            color(c.fg, self.term.colors()),
                            color(c.bg, self.term.colors()),
                        );
                        if c.flags.contains(Flags::INVERSE) {
                            std::mem::swap(&mut fg, &mut bg);
                        }
                        if selected.is_some_and(|s| s.contains(Point::new(y, Column(col)))) {
                            bg = 0x365980;
                            fg = 0xffffff;
                        }
                        Cell {
                            text,
                            fg,
                            bg,
                            bold: c.flags.contains(Flags::BOLD),
                            italic: c.flags.contains(Flags::ITALIC),
                            underline: c.flags.intersects(Flags::ALL_UNDERLINES),
                            wide_spacer: c.flags.intersects(
                                Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER,
                            ),
                        }
                    })
                    .collect();
                (row, cells)
            })
            .collect();
        let p = grid.cursor.point;
        Frame {
            rows,
            cursor: self
                .term
                .mode()
                .contains(TermMode::SHOW_CURSOR)
                .then_some((p.column.0, p.line.0 as usize + grid.display_offset()))
                .filter(|(_, row)| *row < height),
        }
    }
}

fn color(c: Color, colors: &Colors) -> u32 {
    let rgb = |v: Rgb| u32::from_be_bytes([0, v.r, v.g, v.b]);
    let index = match c {
        Color::Spec(v) => return rgb(v),
        Color::Named(v) => v as usize,
        Color::Indexed(i) => i.into(),
    };
    if let Some(v) = colors[index] {
        return rgb(v);
    }
    const ANSI: [u32; 16] = [
        0x252b35, 0xe18189, 0x98bd80, 0xd6b57e, 0x76a9db, 0xba92ce, 0x77b9bd, 0xb8c1ce, 0x647082,
        0xf19ca2, 0xb0ce99, 0xe6c998, 0x97bfe7, 0xcda9df, 0x98cdd0, 0xe4e9f0,
    ];
    match index {
        0..16 => ANSI[index],
        16..232 => {
            let i = index - 16;
            let levels = [0, 95, 135, 175, 215, 255];
            u32::from_be_bytes([0, levels[i / 36], levels[i / 6 % 6], levels[i % 6]])
        }
        232..256 => {
            let v = (8 + (index - 232) * 10) as u8;
            u32::from_be_bytes([0, v, v, v])
        }
        i if i == NamedColor::Background as usize => 0x14181f,
        _ => 0xd2d7df,
    }
}

pub fn encode(event: &InputEvent, mode: TermMode) -> Vec<u8> {
    match event {
        InputEvent::Arrow(dir) => vec![
            0x1b,
            if mode.contains(TermMode::APP_CURSOR) {
                b'O'
            } else {
                b'['
            },
            match dir {
                Arrow::Up => b'A',
                Arrow::Down => b'B',
                Arrow::Right => b'C',
                Arrow::Left => b'D',
            },
        ],
        InputEvent::Text(text) => text.as_bytes().to_vec(),
        InputEvent::Paste(text) if mode.contains(TermMode::BRACKETED_PASTE) => {
            let mut bytes = b"\x1b[200~".to_vec();
            bytes.extend(text.bytes().filter(|b| *b != 0x1b));
            bytes.extend(b"\x1b[201~");
            bytes
        }
        InputEvent::Paste(text) => text.as_bytes().to_vec(),
        InputEvent::Enter => vec![b'\r'],
        InputEvent::BackTab => b"\x1b[Z".to_vec(),
        InputEvent::Tab => vec![b'\t'],
        InputEvent::Escape => vec![0x1b],
        InputEvent::Backspace => vec![0x7f],
        InputEvent::Ctrl('?') => vec![0x7f],
        InputEvent::Ctrl(' ') => vec![0],
        InputEvent::Ctrl(ch) if ('@'..='_').contains(&ch.to_ascii_uppercase()) => {
            vec![ch.to_ascii_uppercase() as u8 & 31]
        }
        InputEvent::Ctrl(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Side, Terminal};

    #[test]
    fn reverse_selection_includes_first_cell_when_ending_on_its_left() {
        let mut terminal = Terminal::new(8, 1, "local");
        terminal.feed(b"(hello)");
        terminal.start_selection(6, 0, Side::Right, 1);
        terminal.extend_selection(0, 0, Side::Left);
        assert_eq!(terminal.selected_text().as_deref(), Some("(hello)"));

        terminal.extend_selection(0, 0, Side::Right);
        assert_eq!(terminal.selected_text().as_deref(), Some("hello)"));
    }

    #[test]
    fn multiline_selection_clamps_past_the_right_edge_in_both_directions() {
        let mut terminal = Terminal::new(5, 2, "local");
        terminal.feed(b"(abc)\r\n(def)");
        terminal.start_selection(0, 0, Side::Left, 1);
        terminal.extend_selection(5, 1, Side::Left);
        assert_eq!(terminal.selected_text().as_deref(), Some("(abc)\n(def)"));

        terminal.start_selection(5, 1, Side::Left, 1);
        terminal.extend_selection(0, 0, Side::Left);
        assert_eq!(terminal.selected_text().as_deref(), Some("(abc)\n(def)"));
    }
}
