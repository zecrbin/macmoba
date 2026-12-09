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
