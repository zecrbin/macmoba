use super::*;
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub(super) struct TabTrack {
    slot: Rc<Cell<Bounds<Pixels>>>,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    painted_offset: Cell<Pixels>,
    slide: Option<(Instant, Pixels)>,
    returning: bool,
}

impl TabTrack {
    fn offset(&self, w: &Window) -> Pixels {
        self.slide.map_or(px(0.), |(start, from)| {
            from * (1. - entrance(start, if self.returning { 100 } else { 120 }, w))
        })
    }

    fn shift(&mut self, offset: Pixels, returning: bool) {
        self.slide = Some((Instant::now(), offset));
        self.returning = returning;
    }
}

#[derive(Clone, Copy)]
pub(super) struct Press {
    id: EntityId,
    original: usize,
    start: Pixels,
    grab: Pixels,
    left: Pixels,
    dragging: bool,
}

impl Workspace {
    fn press_tab(&mut self, id: EntityId, x: Pixels) {
        let Some(original) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let track = &self.tabs[original].track;
        let left = track.slot.get().left() + track.painted_offset.get();
        self.tab_press = Some(Press {
            id,
            original,
            start: x,
            grab: x - left,
            left,
            dragging: false,
        });
    }

    fn move_tab(&mut self, x: Pixels) -> bool {
        let Some(mut p) = self.tab_press else {
            return false;
        };
        if !p.dragging && (x - p.start).abs() <= px(4.) {
            return false;
        }
        let mut i = self.tabs.iter().position(|t| t.id == p.id).unwrap();
        if !p.dragging {
            self.tabs[i].track.slide = None;
            p.dragging = true;
        }
        let slot = self.tabs[i].track.slot.get();
        let viewport = self.tabs[i].track.viewport.get();
        let first = self.tabs[0].track.slot.get().left();
        let min = first.max(viewport.left());
        let end = self.tabs.last().unwrap().track.slot.get().right();
        let max = end.min(viewport.right()) - slot.size.width;
        p.left = (x - p.grab).clamp(min, max.max(min));
        let center = p.left + slot.size.width * 0.5;
        let active = self.tabs[self.selected].id;
        loop {
            let next = if i > 0
                && (center <= self.tabs[i - 1].track.slot.get().center().x || p.left == first)
            {
                i - 1
            } else if i + 1 < self.tabs.len()
                && (center >= self.tabs[i + 1].track.slot.get().center().x
                    || p.left + slot.size.width == end)
            {
                i + 1
            } else {
                break;
            };
            // Update logical slots now: several crossings can occur before the next prepaint.
            let mut a = self.tabs[i].track.slot.get();
            let neighbor = &mut self.tabs[next].track;
            let mut b = neighbor.slot.get();
            let visual = b.left() + neighbor.painted_offset.get();
            let left = a.left().min(b.left());
            let right = a.right().max(b.right());
            if next > i {
                b.origin.x = left;
                a.origin.x = right - a.size.width;
            } else {
                a.origin.x = left;
                b.origin.x = right - b.size.width;
            }
            neighbor.shift(visual - b.left(), false);
            neighbor.painted_offset.set(visual - b.left());
            neighbor.slot.set(b);
            self.tabs[i].track.slot.set(a);
            self.tabs.swap(i, next);
            i = next;
        }
        self.selected = self.tabs.iter().position(|t| t.id == active).unwrap();
        self.tab_press = Some(p);
        true
    }

    pub(super) fn cancel_tab_press(&mut self) -> bool {
        let Some(p) = self.tab_press.take() else {
            return false;
        };
        let active = self.tabs[self.selected].id;
        let i = self.tabs.iter().position(|t| t.id == p.id).unwrap();
        let tab = self.tabs.remove(i);
        self.tabs.insert(p.original, tab);
        self.selected = self.tabs.iter().position(|t| t.id == active).unwrap();
        for tab in &mut self.tabs {
            tab.track.slide = None;
        }
        true
    }

    fn tab_pointer_events(&self, c: &Context<Self>) -> impl IntoElement {
        let view = c.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, w, _| {
                let moved = view.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, c| {
                    if phase.capture() && e.pressed_button == Some(MouseButton::Left) {
                        let _ = moved.update(c, |v, c| {
                            if v.move_tab(e.position.x) {
                                c.notify();
                                c.stop_propagation();
                            }
                        });
                    }
                });
                w.on_mouse_event(move |e: &MouseUpEvent, phase, w, c| {
                    if phase.capture() && e.button == MouseButton::Left {
                        let _ = view.update(c, |v, c| {
                            let Some(p) = v.tab_press.take() else { return };
                            let i = v.tabs.iter().position(|t| t.id == p.id).unwrap();
                            let track = &mut v.tabs[i].track;
                            let mut pressed_bounds = track.slot.get();
                            if p.dragging {
                                track.shift(p.left - pressed_bounds.left(), true);
                            } else {
                                pressed_bounds.origin.x = p.left;
                                if pressed_bounds.contains(&e.position) {
                                    v.select(i, w, c);
                                }
                            }
                            c.stop_propagation();
                            c.notify();
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }
    pub(super) fn tab_bar(
        &self,
        w: &mut Window,
        c: &Context<Self>,
        handle: impl Fn(titlebar::Gesture, &mut Window, &mut App) + 'static,
    ) -> Div {
        let mut bar = row()
            .id("tabs")
            .overflow_x_scroll()
            .min_w_0()
            .h_full()
            .child(
                button("◧", c, |v, _, _| {
                    v.sidebar_visible = !v.sidebar_visible;
                    v.sidebar_slide.set(v.sidebar_visible);
                })
                .block_mouse_except_scroll()
                .debug_selector(|| "sidebar-toggle".into()),
            );
        for (i, t) in self.tabs.iter().enumerate() {
            let highlight = t.highlight.value(w);
            let entry = entrance(t.opened, 160, w);
            let id = t.id;
            let title = SharedString::from(self.slots[&t.focused].host.clone());
            let drag = self.tab_press.filter(|p| p.id == id && p.dragging);
            let bounds = t.track.slot.get();
            let offset = drag.map_or_else(|| t.track.offset(w), |p| p.left - bounds.left());
            t.track.painted_offset.set(offset);
            let raised = drag.is_some()
                || (self.tab_press.is_none() && t.track.returning && offset != px(0.));
            let tab = row()
                .id(("tab", id))
                .block_mouse_except_scroll()
                .debug_selector(move || format!("tab-{i}"))
                .px_2()
                .h(px(31.))
                .rounded_t_md()
                .border_t_2()
                .border_color(tint(0x232a34, 0x3b82f6, highlight))
                .bg(if raised {
                    rgb(0x384452)
                } else {
                    tint(0x222832, 0x2a3240, highlight)
                })
                .relative()
                .left(offset)
                .top(if raised {
                    px(0.)
                } else {
                    px(3. * (1. - entry))
                })
                .opacity(entry)
                .cursor_pointer()
                .when_else(
                    t.layout
                        .any_pane(&|id| self.remote(id).is_some_and(remote::Remote::connecting)),
                    |tab| tab.child(chrome::SpinnerIcon::new("tab-spinner")),
                    |tab| {
                        tab.child(div().size(px(6.)).rounded_full().bg(rgb(
                            if self.remote(t.focused).is_some_and(|r| r.disconnected) {
                                0xee796e
                            } else {
                                0x78bc96
                            },
                        )))
                    },
                )
                .child(title)
                .child(
                    button("×", c, move |v, w, c| v.close_tab(i, w, c))
                        .debug_selector(move || format!("close-tab-{i}"))
                        .on_mouse_down(MouseButton::Left, |_, _, c| c.stop_propagation()),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    c.listener(move |v, e: &MouseDownEvent, _, c| {
                        v.press_tab(id, e.position.x);
                        c.stop_propagation();
                        c.notify();
                    }),
                );
            let slot = t.track.slot.clone();
            let viewport = t.track.viewport.clone();
            let measure = canvas(
                move |bounds, w, _| {
                    slot.set(bounds);
                    viewport.set(w.content_mask().bounds);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full();
            bar = bar.child(
                div()
                    .relative()
                    .flex_none()
                    .child(measure)
                    .child(if raised {
                        deferred(tab).into_any_element()
                    } else {
                        tab.into_any_element()
                    }),
            );
        }
        let bar = bar.child(
            button("+", c, |v, w, c| v.local(None, w, c))
                .block_mouse_except_scroll()
                .debug_selector(|| "add-tab".into()),
        );
        titlebar::frame(bar, handle).child(self.tab_pointer_events(c))
    }
}
