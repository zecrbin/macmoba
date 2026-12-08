use crate::pane::Pane;
use gpui::{prelude::*, *};
use mobamac_term::{Cell, Side};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};

const WIDTH: f32 = 8.5;
pub const HEIGHT: f32 = 20.;
const INSET: f32 = 6.;

pub fn cell_at(area: Bounds<Pixels>, position: Point<Pixels>) -> (usize, usize, Side) {
    let delta = position - area.origin;
    let x = (f32::from(delta.x) - INSET).max(0.);
    let col = (x / WIDTH) as usize;
    let row = ((f32::from(delta.y) - INSET) / HEIGHT) as usize;
    let side = if x - col as f32 * WIDTH >= WIDTH / 2. {
        Side::Right
    } else {
        Side::Left
    };
    (col, row, side)
}

pub fn cell_bounds(area: Bounds<Pixels>, col: usize, row: usize, count: usize) -> Bounds<Pixels> {
    Bounds::new(
        area.origin
            + point(
                px(INSET + col as f32 * WIDTH),
                px(INSET + row as f32 * HEIGHT),
            ),
        size(px(WIDTH * count as f32), px(HEIGHT)),
    )
}

pub struct CachedRow {
    hash: u64,
    backgrounds: Vec<(Range<usize>, u32)>,
    spans: Vec<(usize, ShapedLine)>,
}

// Relative sRGB luminance. Compute once per shaped style run.
fn foreground(fg: u32, bg: u32) -> u32 {
    fn luminance(rgb: u32) -> f32 {
        let linear = |shift: u32| {
            let value = ((rgb >> shift) & 255) as f32 / 255.;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    }
    let background = luminance(bg);
    if background > 0.35 {
        let ink = luminance(fg);
        if (ink.max(background) + 0.05) / (ink.min(background) + 0.05) < 4.5 {
            return 0x14181f;
        }
    }
    fg
}

fn shape(
    text: String,
    color: u32,
    bold: bool,
    italic: bool,
    underline: bool,
    window: &Window,
) -> ShapedLine {
    let mut face = font("Menlo");
    if bold {
        face.weight = FontWeight::BOLD;
    }
    if italic {
        face.style = FontStyle::Italic;
    }
    let run = TextRun {
        len: text.len(),
        font: face,
        color: rgb(color).into(),
        background_color: None,
        underline: underline.then_some(UnderlineStyle {
            thickness: px(1.),
            color: None,
            wavy: false,
        }),
        strikethrough: None,
    };
    let force_width = text.is_ascii().then(|| px(WIDTH));
    window
        .text_system()
        .shape_line(text.into(), px(14.), &[run], force_width)
}

impl CachedRow {
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.spans
            .iter()
            .map(|(_, line)| line.text.as_ref())
            .collect()
    }

    fn new(hash: u64, cells: &[Cell], window: &Window) -> Self {
        let mut backgrounds = Vec::new();
        let mut col = 0;
        for group in cells.chunk_by(|a, b| a.bg == b.bg) {
            backgrounds.push((col..col + group.len(), group[0].bg));
            col += group.len();
        }
        // Shape adjacent ASCII cells together. Start a new span for wide or
        // combining cells so fallback-font metrics never shift later columns.
        let mut spans = Vec::new();
        let mut col = 0;
        for group in cells.chunk_by(|a, b| {
            a.fg == b.fg
                && a.bg == b.bg
                && a.bold == b.bold
                && a.italic == b.italic
                && a.underline == b.underline
                && !a.wide_spacer
                && !b.wide_spacer
                && a.text.len() == 1
                && b.text.len() == 1
        }) {
            let first = &group[0];
            if !first.wide_spacer {
                let text: String = group.iter().map(|c| c.text.as_str()).collect();
                if first.underline || !text.trim().is_empty() {
                    spans.push((
                        col,
                        shape(
                            text,
                            foreground(first.fg, first.bg),
                            first.bold,
                            first.italic,
                            first.underline,
                            window,
                        ),
                    ));
                }
            }
            col += group.len();
        }
        Self {
            hash,
            backgrounds,
            spans,
        }
    }
}

pub struct TerminalSurface(pub Entity<Pane>);
impl IntoElement for TerminalSurface {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}
impl Element for TerminalSurface {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let dims = (
            ((f32::from(bounds.size.width) - 2. * INSET) / WIDTH).max(2.) as u16,
            ((f32::from(bounds.size.height) - 2. * INSET) / HEIGHT).max(1.) as u16,
        );
        self.0.update(cx, |pane, _| {
            pane.area = bounds;
            let mut terminal = pane.terminal.lock().unwrap();
            if dims != pane.dimensions {
                pane.dimensions = dims;
                terminal.resize(dims.0, dims.1);
                pane.resize_transport(dims.0, dims.1);
                pane.rows.retain(|row, _| *row < dims.1 as usize);
            }
            let frame = terminal.frame();
            drop(terminal);
            pane.cursor = frame.cursor;
            for (row, cells) in frame.rows {
                let mut hasher = DefaultHasher::new();
                cells.hash(&mut hasher);
                let hash = hasher.finish();
                if pane.rows.get(&row).is_none_or(|r| r.hash != hash) {
                    pane.rows.insert(row, CachedRow::new(hash, &cells, window));
                }
            }
        });
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.update(cx, |pane, cx| {
            window.handle_input(
                &pane.focus,
                ElementInputHandler::new(bounds, cx.entity()),
                cx,
            );
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.paint_quad(fill(bounds, rgb(0x14181f)));
                for (&row, line) in &pane.rows {
                    for (run, color) in &line.backgrounds {
                        window.paint_quad(fill(
                            cell_bounds(bounds, run.start, row, run.len()),
                            rgb(*color),
                        ));
                    }
                    for (col, text) in &line.spans {
                        let _ = text.paint(
                            cell_bounds(bounds, *col, row, 1).origin,
                            px(HEIGHT),
                            window,
                            cx,
                        );
                    }
                }
                if let Some((col, row)) = pane.cursor.filter(|_| pane.focus.is_focused(window)) {
                    let mut rect = cell_bounds(bounds, col, row, 1);
                    if pane.composition.text.is_empty() {
                        rect.size.width = px(2.);
                        window.paint_quad(fill(rect, rgb(0x74d8bb)));
                    } else {
                        let line = shape(
                            pane.composition.text.replace(['\r', '\n'], " "),
                            0xffffff,
                            false,
                            false,
                            true,
                            window,
                        );
                        rect.size.width = line.width;
                        window.paint_quad(fill(rect, rgb(0x263f4a)));
                        let _ = line.paint(rect.origin, px(HEIGHT), window, cx);
                    }
                }
            });
        });
    }
}
