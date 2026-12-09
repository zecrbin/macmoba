use crate::{
    pane::Pane,
    surface::{row_bounds, shifted},
};
use gpui::{Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window};
use mobamac_term::InputEvent;
use std::ops::Range;

#[derive(Default)]
pub struct Composition {
    pub text: String,
    selection: Range<usize>,
}

// Cocoa reports UTF-16 offsets. Snap offsets inside a surrogate pair to
// scalar boundaries before slicing Rust strings.
fn ranges(text: &str, range: Range<usize>) -> (Range<usize>, Range<usize>) {
    let mut utf16 = 0;
    let mut start = (0, 0);
    let mut end = (text.len(), text.encode_utf16().count());
    for (byte, scalar) in text
        .char_indices()
        .chain(std::iter::once((text.len(), '\0')))
    {
        if utf16 <= range.start {
            start = (byte, utf16);
        }
        if utf16 >= range.end.max(range.start) {
            end = (byte, utf16);
            break;
        }
        utf16 += scalar.len_utf16();
    }
    (start.0..end.0, start.1..end.1)
}

impl Composition {
    fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> usize {
        let (bytes, units) = ranges(&self.text, range.unwrap_or(0..usize::MAX));
        self.text.replace_range(bytes, text);
        units.start
    }
}

impl EntityInputHandler for Pane {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (bytes, units) = ranges(&self.composition.text, range);
        *adjusted = Some(units);
        Some(self.composition.text[bytes].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.composition.selection.clone(),
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.composition.text.is_empty()).then(|| 0..self.composition.text.encode_utf16().count())
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.composition = Composition::default();
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composition.replace(range, text);
        let commit = std::mem::take(&mut self.composition).text;
        self.send(InputEvent::Text(commit), cx);
        cx.notify();
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cursor_activity(cx);
        let start = self.composition.replace(range, text);
        let n = text.encode_utf16().count();
        let (_, range) = ranges(text, selected.unwrap_or(n..n));
        self.composition.selection = start + range.start..start + range.end;
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.cursor.map(|(col, row)| {
            row_bounds(
                shifted(element, self.shift),
                col,
                row as i32,
                1,
                self.line_height,
            )
        })
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[test]
fn cocoa_offsets_preserve_surrogate_pairs() {
    let mut mark = Composition::default();
    mark.replace(None, "写😀字");
    assert_eq!(ranges(&mark.text, 2..3).1, 1..3);
    mark.replace(Some(1..3), "汉");
    assert_eq!(mark.text, "写汉字");
}
