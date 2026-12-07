mod ime;
mod pane;
mod surface;

use gpui::{prelude::*, *};
use pane::Pane;

actions!(mobamac, [ToggleSplit, Quit]);

struct Workspace {
    panes: Vec<Entity<Pane>>,
    sessions: bool,
    files: bool,
    message: Option<String>,
}

impl Workspace {
    fn split(&mut self, _: &ToggleSplit, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.len() == 2 {
            self.panes.pop();
        } else {
            match Pane::open(cx) {
                Ok(pane) => self.panes.push(pane),
                Err(error) => self.message = Some(error.to_string()),
            }
        }
        if let Some(pane) = self.panes.last() {
            window.focus(&pane.read(cx).focus);
        }
        cx.notify();
    }

    fn section(&self, sessions: bool, cx: &Context<Self>) -> impl IntoElement {
        let (title, open, entry) = if sessions {
            ("Sessions", self.sessions, "Local zsh")
        } else {
            ("Files", self.files, "尚未连接远程目录")
        };
        div()
            .when(open, |d| d.flex_1())
            .child(
                div()
                    .id(title)
                    .cursor_pointer()
                    .px_4()
                    .py_2()
                    .text_sm()
                    .child(format!("{}  {title}", if open { "▾" } else { "▸" }))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if sessions {
                            view.sessions = !view.sessions;
                        } else {
                            view.files = !view.files;
                        }
                        cx.notify();
                    })),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .px_6()
                        .text_sm()
                        .text_color(rgb(0xaab6c3))
                        .child(entry),
                )
            })
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x181d25))
            .text_color(rgb(0xe1e7ed))
            .on_action(cx.listener(Self::split))
            .child(
                div()
                    .h(px(40.))
                    .window_control_area(WindowControlArea::Drag)
                    .flex()
                    .items_center()
                    .pl(px(84.))
                    .bg(rgb(0x252d38))
                    .child(
                        div()
                            .px_4()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(0x384653))
                            .child("Local zsh"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(240.))
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .child(self.section(true, cx))
                            .child(self.section(false, cx)),
                    )
                    .children(self.panes.iter().cloned().map(|p| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .border_l_1()
                            .border_color(rgb(0x475365))
                            .child(p)
                    })),
            )
            .child(
                div().px_3().py_1().text_xs().bg(rgb(0x252d38)).child(
                    self.message
                        .clone()
                        .unwrap_or_else(|| "Local PTY   ·   UTF-8      ⌘D  分屏".into()),
                ),
            )
    }
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-d", ToggleSplit, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
}

fn main() {
    Application::new().run(|cx| {
        gpui_component::init(cx);
        bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1120.), px(720.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("MobaMac".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(14.))),
            }),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            let (panes, message) = match Pane::open(cx) {
                Ok(pane) => {
                    window.focus(&pane.read(cx).focus);
                    (vec![pane], None)
                }
                Err(error) => (vec![], Some(error.to_string())),
            };
            cx.new(|_| Workspace {
                panes,
                sessions: true,
                files: true,
                message,
            })
        })
        .expect("无法打开 MobaMac 窗口");
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::{Pane, Workspace, bind_keys};
    use gpui::TestAppContext;
    #[gpui::test]
    fn split_routes_input_to_an_independent_shell(cx: &mut TestAppContext) {
        use std::time::{Duration, Instant};

        cx.update(bind_keys);
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            let pane = Pane::open(cx).unwrap();
            window.focus(&pane.read(cx).focus);
            Workspace {
                panes: vec![pane],
                sessions: true,
                files: true,
                message: None,
            }
        });
        cx.simulate_keystrokes("cmd-d");
        let panes = cx.update(|_, cx| workspace.read(cx).panes.clone());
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
        cx.simulate_keystrokes("cmd-d");
        assert_eq!(cx.update(|_, cx| workspace.read(cx).panes.len()), 1);
    }
}
