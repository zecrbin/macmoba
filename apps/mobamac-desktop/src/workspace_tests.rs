#[cfg(test)]
mod tests {
    use crate::{Workspace, bind_keys};
    use gpui::TestAppContext;
    #[gpui::test]
    fn split_routes_input_to_an_independent_shell(cx: &mut TestAppContext) {
        use std::time::{Duration, Instant};

        cx.update(|cx| {
            gpui_component::init(cx);
            bind_keys(cx)
        });
        let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::new(None, window, cx));
        cx.simulate_keystrokes("cmd-d");
        let panes = cx.update(|_, cx| {
            let v = workspace.read(cx);
            let tab = &v.tabs[0];
            vec![
                v.slots[&tab.layout.first()].pane.clone(),
                v.slots[&tab.focused].pane.clone(),
            ]
        });
        assert_eq!(panes.len(), 2);

        // Zsh expands braces, so echoing back the command cannot satisfy the assertion.
        cx.simulate_keystrokes("e c h o space m o b a m a c { 1 , 2 } enter");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            let found = cx.update(|window, cx| {
                window.refresh();
                panes
                    .iter()
                    .map(|p| {
                        p.read(cx)
                            .rows
                            .values()
                            .any(|r| r.text().contains("mobamac1 mobamac2"))
                    })
                    .collect::<Vec<_>>()
            });
            assert!(!found[0], "output leaked into the first pane");
            if found[1] {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "command output missing from shaped rows"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let closing = panes[1].downgrade();
        drop(panes);
        cx.simulate_keystrokes("cmd-w");
        assert_eq!(cx.update(|_, cx| workspace.read(cx).slots.len()), 1);
        assert!(closing.upgrade().is_none(), "closed pane still retained");
    }
}
#[gpui::test]
fn tab_shortcuts_preserve_nested_split_focus(cx: &mut gpui::TestAppContext) {
    use crate::{Workspace, bind_keys};
    cx.update(|cx| {
        gpui_component::init(cx);
        bind_keys(cx)
    });
    let (workspace, cx) = cx.add_window_view(|w, c| Workspace::new(None, w, c));
    cx.simulate_keystrokes("cmd-d cmd-shift-d");
    let last = cx.update(|_, c| {
        let view = workspace.read(c);
        assert_eq!(view.slots.len(), 3);
        view.active().unwrap()
    });
    cx.simulate_keystrokes("cmd-t cmd-1");
    cx.update(|_, c| {
        let view = workspace.read(c);
        assert_eq!(view.tabs.len(), 2);
        assert_eq!(view.active(), Some(last));
    });
    cx.simulate_keystrokes("cmd-w cmd-2");
    cx.update(|_, c| {
        let view = workspace.read(c);
        assert_eq!(view.selected, 1);
        assert!(!view.slots.contains_key(&last));
    });
}

#[gpui::test]
fn tab_drag_keeps_split_focus_and_separates_click_targets(cx: &mut gpui::TestAppContext) {
    use crate::{Workspace, bind_keys};
    use gpui::{Modifiers, MouseButton, point, px};
    cx.update(|c| {
        gpui_component::init(c);
        bind_keys(c);
    });
    let (view, cx) = cx.add_window_view(|w, c| Workspace::new(None, w, c));
    cx.simulate_keystrokes("cmd-t cmd-d");
    let (first, focused) = cx.update(|_, c| {
        let v = view.read(c);
        (v.tabs[0].id, v.active().unwrap())
    });
    let left = MouseButton::Left;
    let mods = Modifiers::none();
    let source = cx.debug_bounds("tab-0").unwrap().center();
    let target = cx.debug_bounds("tab-1").unwrap().center();
    let outside = |x| point(x, source.y + px(110.));
    cx.simulate_mouse_down(source, left, mods);
    cx.simulate_mouse_move(outside(source.x + px(3.)), left, mods);
    cx.update(|_, c| {
        assert_eq!(view.read(c).tabs[0].id, first);
        assert_eq!(view.read(c).active(), Some(focused));
    });
    cx.simulate_mouse_up(source, left, mods);
    assert_eq!(cx.update(|_, c| view.read(c).active()), Some(first));
    cx.simulate_keystrokes("cmd-2");

    cx.simulate_mouse_down(source, left, mods);
    let before = target.x - px(2.);
    cx.simulate_mouse_move(outside(before), left, mods);
    assert_eq!(cx.update(|_, c| view.read(c).tabs[0].id), first);
    let after = target.x + px(2.);
    cx.simulate_mouse_move(outside(after), left, mods);
    let visual = cx.debug_bounds("tab-1").unwrap().center();
    assert!((visual.x - target.x).abs() <= px(1.));
    assert!((visual.y - source.y).abs() <= px(3.));
    cx.update(|w, c| {
        let v = view.read(c);
        assert_eq!(v.tabs[1].id, first);
        assert_eq!(v.selected, 0);
        assert_eq!(v.active(), Some(focused));
        assert!(v.slots[&focused].pane.read(c).focus.is_focused(w));
        assert!(!c.has_active_drag());
    });
    cx.simulate_mouse_move(outside(source.x), left, mods);
    assert_eq!(cx.update(|_, c| view.read(c).tabs[0].id), first);
    cx.simulate_mouse_move(outside(after), left, mods);
    cx.simulate_keystrokes("escape");
    cx.simulate_mouse_up(outside(after), left, mods);
    cx.update(|_, c| {
        assert!(view.read(c).tab_press.is_none());
        assert_eq!(view.read(c).tabs[0].id, first);
    });
    cx.simulate_mouse_down(source, left, mods);
    cx.simulate_mouse_move(outside(after), left, mods);
    cx.simulate_mouse_up(outside(after), left, mods);
    cx.update(|_, c| {
        assert!(view.read(c).tab_press.is_none());
        assert_eq!(view.read(c).tabs[1].id, first);
    });
    let close = cx.debug_bounds("close-tab-1").unwrap().center();
    cx.simulate_mouse_down(close, left, mods);
    assert!(cx.update(|_, c| view.read(c).tab_press.is_none()));
    cx.simulate_mouse_up(close, left, mods);
    cx.update(|_, c| {
        let v = view.read(c);
        assert_eq!(v.tabs.len(), 1);
        assert_eq!(v.active(), Some(focused));
    });
}

#[gpui::test]
fn unequal_width_tabs_keep_the_pointer_anchor_across_a_swap(cx: &mut gpui::TestAppContext) {
    use crate::{Workspace, bind_keys};
    use gpui::{Modifiers, MouseButton, point, px};
    cx.update(|c| {
        gpui_component::init(c);
        bind_keys(c);
    });
    let (view, cx) = cx.add_window_view(|w, c| Workspace::new(None, w, c));
    cx.simulate_keystrokes("cmd-t cmd-t");
    cx.update(|w, c| {
        w.activate_window();
        view.update(c, |v, c| {
            let id = v.tabs[1].focused;
            v.slots.get_mut(&id).unwrap().host = "Development environment".into();
            c.notify();
        });
    });
    cx.run_until_parked();
    let first = cx.debug_bounds("tab-0").unwrap();
    let neighbor = cx.debug_bounds("tab-1").unwrap();
    assert!(neighbor.size.width > first.size.width + px(40.));
    let grab = px(12.);
    let start = point(first.left() + grab, first.center().y);
    let cross = neighbor.center().x - first.size.width * 0.5 + grab;
    let outside = |x| point(x, start.y + px(90.));
    let left = MouseButton::Left;
    let mods = Modifiers::none();
    cx.simulate_mouse_down(start, left, mods);
    for (x, selector) in [
        (cross - px(2.), "tab-0"),
        (cross + px(2.), "tab-1"),
        (cross + px(10.), "tab-1"),
    ] {
        cx.simulate_mouse_move(outside(x), left, mods);
        let visual = cx.debug_bounds(selector).unwrap();
        assert_eq!(visual.size.width, first.size.width);
        assert!((visual.left() + grab - x).abs() <= px(1.));
        assert!((visual.center().y - start.y).abs() <= px(3.));
    }
    cx.simulate_mouse_up(outside(cross + px(10.)), left, mods);
    cx.update(|_, c| assert!(view.read(c).tab_press.is_none()));
}

#[gpui::test]
fn reordered_tabs_follow_all_number_shortcuts(cx: &mut gpui::TestAppContext) {
    use crate::{Workspace, bind_keys};
    cx.update(|c| {
        gpui_component::init(c);
        bind_keys(c);
    });
    let (view, cx) = cx.add_window_view(|w, c| Workspace::new(None, w, c));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-t cmd-t cmd-t cmd-t cmd-t cmd-t cmd-t cmd-t");
    let mut expected = cx.update(|_, c| view.read(c).tabs.iter().map(|t| t.id).collect::<Vec<_>>());
    let source = cx.debug_bounds("tab-2").unwrap().center();
    let target = cx.debug_bounds("tab-0").unwrap().center();
    let left = gpui::MouseButton::Left;
    let mods = gpui::Modifiers::none();
    cx.simulate_mouse_down(source, left, mods);
    cx.simulate_mouse_move(target, left, mods);
    expected[..3].rotate_right(1);
    cx.update(|_, c| {
        let v = view.read(c);
        assert_eq!(v.tabs[0].id, expected[0]);
        assert!(v.tab_press.is_some());
    });
    cx.deactivate_window();
    assert!(cx.update(|_, c| view.read(c).tab_press.is_none()));
    for (index, id) in expected.into_iter().enumerate() {
        cx.simulate_keystrokes(&format!("cmd-{}", index + 1));
        assert_eq!(cx.update(|_, c| view.read(c).active()), Some(id));
    }
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn mac_window_requires_explicit_drag(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let options = crate::window_options(cx);
        assert!(options.titlebar.unwrap().appears_transparent);
        assert!(
            !options.is_movable,
            "AppKit can claim a tab press before GPUI"
        );
    });
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn titlebar_edges_route_window_gestures_and_exclude_controls(cx: &mut gpui::TestAppContext) {
    use crate::{Workspace, titlebar::Gesture};
    use gpui::{prelude::*, *};
    use std::{cell::RefCell, rc::Rc};

    struct Strip {
        workspace: Entity<Workspace>,
        gestures: Rc<RefCell<Vec<Gesture>>>,
    }
    impl Render for Strip {
        fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
            let gestures = self.gestures.clone();
            self.workspace.update(c, |view, c| {
                view.tab_bar(w, c, move |gesture, _, _| {
                    gestures.borrow_mut().push(gesture)
                })
            })
        }
    }

    cx.update(gpui_component::init);
    let gestures = Rc::new(RefCell::new(Vec::new()));
    let (_, cx) = cx.add_window_view(|w, c| Strip {
        workspace: c.new(|c| Workspace::new(None, w, c)),
        gestures: gestures.clone(),
    });
    let left = cx.debug_bounds("titlebar-left").unwrap();
    let right = cx.debug_bounds("titlebar-right").unwrap();
    let tab = cx.debug_bounds("tab-0").unwrap();
    assert!(left.right() <= tab.left() && right.left() >= tab.right());
    for position in [
        point(left.left() + px(1.), left.center().y),
        point(right.right() - px(1.), right.center().y),
        tab.center(),
        cx.debug_bounds("close-tab-0").unwrap().center(),
        cx.debug_bounds("add-tab").unwrap().center(),
        cx.debug_bounds("sidebar-toggle").unwrap().center(),
    ] {
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_mouse_up(
                point(px(50.), px(80.)),
                MouseButton::Left,
                Modifiers::none(),
            );
        }
    }
    assert_eq!(
        *gestures.borrow(),
        [
            Gesture::Move,
            Gesture::DoubleClick,
            Gesture::Move,
            Gesture::DoubleClick
        ]
    );
}
