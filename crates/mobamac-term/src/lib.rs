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

#[derive(Default, Debug, Hash, Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub fg: u32,
    pub bg: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub wide_spacer: bool,
}
#[derive(Default)]
pub struct Frame<R = usize> {
    pub rows: Vec<(R, Vec<Cell>)>,
    /// (column, row) in the visible grid.
    pub cursor: Option<(usize, usize)>,
}

pub struct Terminal {
    term: Term<Responses>,
    parser: Processor,
    sniffer: OscSniffer,
    repaint: bool,
    replies: Receiver<String>,
    changed: bool,
    dirty: Vec<i32>,
}

impl Terminal {
    pub fn new(cols: u16, rows: u16, host: &str) -> Self {
        let (tx, replies) = mpsc::channel();
        Self {
            term: Term::new(
                alacritty_terminal::term::Config {
                    scrolling_history: 4000,
                    ..Default::default()
                },
                &Size { cols, rows },
                Responses(tx),
            ),
            parser: Processor::new(),
            repaint: true,
            changed: true,
            dirty: Vec::new(),
            sniffer: OscSniffer::new(host),
            replies,
        }
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<CwdEvent> {
        self.changed = true;
        let events = self.sniffer.feed(bytes);
        self.parser.advance(&mut self.term, bytes);
        events
    }
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.changed = true;
        self.term.resize(Size { cols, rows });
    }
    pub fn drain_replies(&mut self) -> Vec<String> {
        self.replies.try_iter().collect()
    }
    pub fn encode(&self, event: &InputEvent) -> Vec<u8> {
        encode(event, *self.term.mode())
    }
    pub fn scroll_metrics(&self) -> (usize, usize) {
        let grid = self.term.grid();
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            (0, 0)
        } else {
            (grid.display_offset(), grid.history_size())
        }
    }
    pub fn scroll(&mut self, lines: i32) {
        self.changed = true;
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn bottom(&mut self) {
        self.changed = true;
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
            Line(
                row.min(grid.screen_lines() - 1 + usize::from(grid.display_offset() > 0)) as i32
                    - grid.display_offset() as i32,
            ),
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
        let mut frame = Frame::default();
        self.update_frame(&mut frame, false);
        Frame {
            rows: frame
                .rows
                .into_iter()
                .map(|(row, cells)| (row as usize, cells))
                .collect(),
            cursor: frame.cursor,
        }
    }

    /// Reuse the previous snapshot storage. An unchanged viewport needs no row work.
    pub fn update_frame(&mut self, frame: &mut Frame<i32>, buffered: bool) -> usize {
        if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|t| t <= std::time::Instant::now())
        {
            self.parser.stop_sync(&mut self.term);
            self.changed = true;
        }
        let height = self.term.screen_lines();
        let grid = self.term.grid();
        let p = grid.cursor.point;
        frame.cursor = self
            .term
            .mode()
            .contains(TermMode::SHOW_CURSOR)
            .then_some((p.column.0, p.line.0 as usize + grid.display_offset()))
            .filter(|(_, row)| *row < height + usize::from(buffered && grid.display_offset() > 0));
        if !self.repaint && !self.changed {
            return 0;
        }
        self.changed = false;
        self.dirty.clear();
        let full = if std::mem::take(&mut self.repaint) {
            true
        } else {
            match self.term.damage() {
                TermDamage::Full => true,
                TermDamage::Partial(lines) => {
                    self.dirty.extend(lines.map(|line| line.line as i32));
                    false
                }
            }
        };
        if full {
            self.dirty.extend(0..height as i32);
        }
        let (offset, history) = self.scroll_metrics();
        if buffered && history > 0 {
            if offset < history {
                self.dirty.push(-1);
            }
            if offset > 0 {
                self.dirty.push(height as i32);
            }
        }
        self.term.reset_damage();
        let grid = self.term.grid();
        let selected = self
            .term
            .selection
            .as_ref()
            .and_then(|s| s.to_range(&self.term));
        for (index, &row) in self.dirty.iter().enumerate() {
            if frame.rows.len() == index {
                frame.rows.push((row, Vec::new()));
            }
            let (cached_row, cells) = &mut frame.rows[index];
            *cached_row = row;
            let y = Line(row - grid.display_offset() as i32);
            let line = &grid[y];
            cells.resize_with(grid.columns(), Cell::default);
            for (col, cell) in cells.iter_mut().enumerate() {
                let c = &line[Column(col)];
                let text = &mut cell.text;
                text.clear();
                text.push(c.c);
                if let Some(chars) = c.zerowidth() {
                    text.extend(chars);
                }
                if c.flags.contains(Flags::HIDDEN) {
                    text.clear();
                    text.push(' ');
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
                cell.fg = fg;
                cell.bg = bg;
                cell.bold = c.flags.contains(Flags::BOLD);
                cell.italic = c.flags.contains(Flags::ITALIC);
                cell.underline = c.flags.intersects(Flags::ALL_UNDERLINES);
                cell.wide_spacer = c
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
            }
        }
        self.dirty.len()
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
    use super::{Frame, Side, Terminal};

    #[test]
    fn history_stays_bounded_under_sustained_output() {
        let mut term = Terminal::new(4, 2, "localhost");
        term.feed(&b"log\r\n".repeat(4500));
        term.scroll(i32::MAX);
        assert_eq!(term.scroll_metrics(), (4000, 4000));
    }

    #[test]
    fn buffered_viewport_tracks_grid_edges_and_skips_unchanged_content() {
        let mut term = Terminal::new(4, 2, "localhost");
        term.feed(b"a\r\nb\r\nc\r\nd");
        term.scroll(1);
        let mut frame = Frame::default();
        let count = term.update_frame(&mut frame, true);
        let mut rows: Vec<_> = frame.rows[..count]
            .iter()
            .map(|(row, cells)| (*row, cells[0].text.as_str()))
            .collect();
        rows.sort_unstable();
        assert_eq!(rows, [(-1, "a"), (0, "b"), (1, "c"), (2, "d")]);
        assert_eq!(term.update_frame(&mut frame, true), 0);
        term.start_selection(0, 2, Side::Left, 1);
        term.extend_selection(0, 2, Side::Right);
        assert_eq!(term.selected_text().as_deref(), Some("d"));
        term.feed(b"\x1b[?1049h");
        assert_eq!(term.scroll_metrics(), (0, 0));
        assert_eq!(term.update_frame(&mut frame, true), 2);
    }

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
