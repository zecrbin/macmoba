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

pub fn cell_at(
    area: Bounds<Pixels>,
    position: Point<Pixels>,
    line_height: f32,
) -> (usize, usize, Side) {
    let delta = position - area.origin;
    let x = (f32::from(delta.x) - INSET).max(0.);
    let col = (x / WIDTH) as usize;
    let row = ((f32::from(delta.y) - INSET) / line_height) as usize;
    let side = if x - col as f32 * WIDTH >= WIDTH / 2. {
        Side::Right
    } else {
        Side::Left
    };
    (col, row, side)
}

pub fn shifted(mut area: Bounds<Pixels>, delta: f32) -> Bounds<Pixels> {
    area.origin.y += px(delta);
    area
}

#[cfg(test)]
pub fn cell_bounds(area: Bounds<Pixels>, col: usize, row: usize, count: usize) -> Bounds<Pixels> {
    row_bounds(area, col, row as i32, count, HEIGHT)
}

pub fn row_bounds(
    area: Bounds<Pixels>,
    col: usize,
    row: i32,
    count: usize,
    line_height: f32,
) -> Bounds<Pixels> {
    Bounds::new(
        area.origin
            + point(
                px(INSET + col as f32 * WIDTH),
                px(INSET + row as f32 * line_height),
            ),
        size(px(WIDTH * count as f32), px(line_height)),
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
            if group[0].bg != 0x14181f {
                backgrounds.push((col..col + group.len(), group[0].bg));
            }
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
        let line_height = f32::from(window.line_height()).max(1.);
        let dims = (
            ((f32::from(bounds.size.width) - 2. * INSET) / WIDTH).max(2.) as u16,
            ((f32::from(bounds.size.height) - 2. * INSET) / line_height).max(1.) as u16,
        );
        self.0.update(cx, |pane, cx| {
            pane.area = bounds;
            if pane.line_height != line_height {
                pane.shift = 0.;
            }
            pane.line_height = line_height;
            let mut terminal = pane.terminal.lock().unwrap();
            if dims != pane.dimensions {
                pane.dimensions = dims;
                terminal.resize(dims.0, dims.1);
                pane.resize_transport(dims.0, dims.1);
                pane.frame.rows.clear();
                pane.frame.rows.shrink_to_fit();
            }
            pane.metrics = terminal.scroll_metrics();
            let (offset, history) = pane.metrics;
            if offset == 0 {
                pane.shift = 0.;
            }
            if history == 0 {
                pane.scrollbar.hide();
            }
            let count = terminal.update_frame(&mut pane.frame, true);
            drop(terminal);
            let last_visible = dims.1 as usize - 1 + usize::from(pane.shift < 0.);
            let cursor = pane.frame.cursor.filter(|(_, row)| *row <= last_visible);
            if pane.cursor != cursor {
                pane.cursor_activity(cx);
            }
            pane.cursor = cursor;
            let first = if offset < history { -1 } else { 0 };
            let last = dims.1 as i32 - i32::from(offset == 0);
            if count > 0 {
                pane.rows.retain(|row, _| {
                    (pane.row_origin + first as i64..=pane.row_origin + last as i64).contains(row)
                });
            }
            for (row, cells) in &pane.frame.rows[..count] {
                let mut hasher = DefaultHasher::new();
                cells.hash(&mut hasher);
                let hash = hasher.finish();
                let key = pane.row_origin + i64::from(*row);
                if pane.rows.get(&key).is_none_or(|r| r.hash != hash) {
                    pane.rows.insert(key, CachedRow::new(hash, cells, window));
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
            window.paint_quad(fill(bounds, rgb(0x14181f)));
            let viewport = Bounds::new(
                bounds.origin + point(px(INSET), px(INSET)),
                size(
                    px(WIDTH * pane.dimensions.0 as f32),
                    px(pane.line_height * pane.dimensions.1 as f32),
                ),
            )
            .intersect(&bounds);
            window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
                let bounds = shifted(bounds, pane.shift);
                for (&key, line) in &pane.rows {
                    let row = (key - pane.row_origin) as i32;
                    for (run, color) in &line.backgrounds {
                        window.paint_quad(fill(
                            row_bounds(bounds, run.start, row, run.len(), pane.line_height),
                            rgb(*color),
                        ));
                    }
                    for (col, text) in &line.spans {
                        let _ = text.paint(
                            row_bounds(bounds, *col, row, 1, pane.line_height).origin,
                            px(pane.line_height),
                            window,
                            cx,
                        );
                    }
                }
                if let Some((col, row)) = pane.cursor {
                    let mut rect = row_bounds(bounds, col, row as i32, 1, pane.line_height);
                    if pane.composition.text.is_empty()
                        || !window.is_window_active()
                        || !pane.focus.is_focused(window)
                    {
                        let alpha = pane.cursor_alpha(window, cx);
                        rect.origin.y += px(1.);
                        rect.size.height -= px(2.);
                        rect.size.width = px(2.);
                        window.paint_quad(quad(
                            rect,
                            px(1.),
                            hsla(0.45, 0.5, 0.75, alpha),
                            px(0.),
                            transparent_black(),
                            BorderStyle::Solid,
                        ));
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
                        let _ = line.paint(rect.origin, px(pane.line_height), window, cx);
                    }
                }
            });
            if window.is_window_active() && pane.focus.is_focused(window) {
                let (offset, history) = pane.metrics;
                pane.scrollbar.paint(
                    bounds,
                    pane.dimensions.1 as usize,
                    offset as f32 + pane.shift / pane.line_height,
                    history,
                    window,
                );
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{WIDTH, cell_at, row_bounds, shifted};
    use gpui::{Bounds, point, px, size};
    use mobamac_term::Side;

    #[test]
    fn point_maps_to_the_same_shifted_cell_as_the_painter() {
        let area = Bounds::new(point(px(11.), px(23.)), size(px(200.), px(98.)));
        let area = shifted(area, -7.);
        for row in 0..4 {
            let rect = row_bounds(area, 2, row, 1, 18.);
            let left = rect.origin + point(px(0.1), px(0.1));
            let right = rect.origin + point(px(WIDTH - 0.1), px(17.9));
            assert_eq!(cell_at(area, left, 18.), (2, row as usize, Side::Left));
            assert_eq!(cell_at(area, right, 18.), (2, row as usize, Side::Right));
        }
    }
}
