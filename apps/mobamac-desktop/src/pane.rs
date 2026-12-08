use crate::{
    ime::Composition,
    surface::{CachedRow, TerminalSurface, cell_at},
};
use gpui::{prelude::*, *};
use mobamac_term::{Arrow, CwdEvent, InputEvent, LocalPty, Terminal};
use std::{
    collections::BTreeMap,
    io::Read,
    sync::{Arc, Mutex},
    thread,
};

pub struct Pane {
    pub focus: FocusHandle,
    write: Box<dyn Fn(Vec<u8>)>,
    resize: Box<dyn Fn(u16, u16)>,
    pub area: Bounds<Pixels>,
    wheel_remainder: f32,
    pub terminal: Arc<Mutex<Terminal>>,
    pub dimensions: (u16, u16),
    pub rows: BTreeMap<usize, CachedRow>,
    pub cursor: Option<(usize, usize)>,
    pub composition: Composition,
    pub status: Option<String>,
}

impl Pane {
    pub fn open(cx: &mut App) -> anyhow::Result<Entity<Self>> {
        #[cfg(test)]
        let pty = LocalPty::spawn_clean(80, 24)?;
        #[cfg(not(test))]
        let pty = LocalPty::spawn(80, 24)?;
        let mut reader = pty.reader()?;
        enum LocalCommand {
            Write(Vec<u8>),
            Resize(u16, u16),
        }
        let (commands, incoming) = std::sync::mpsc::channel();
        let resizes = commands.clone();
        let (errors, problems) = async_channel::bounded(1);
        thread::Builder::new()
            .name("mobamac-pty-input".into())
            .spawn(move || {
                let mut pty = pty;
                for command in incoming {
                    let result = match command {
                        LocalCommand::Write(data) => pty.write(&data).map_err(anyhow::Error::from),
                        LocalCommand::Resize(cols, rows) => pty.resize(cols, rows),
                    };
                    if let Err(error) = result {
                        let _ = errors.try_send(error.to_string());
                    }
                }
            })?;
        let terminal = Arc::new(Mutex::new(Terminal::new(80, 24, "localhost")));
        let parser = terminal.clone();
        let (wake, updates) = async_channel::bounded(1);
        let worker = thread::Builder::new()
            .name("mobamac-pty".into())
            .spawn(move || {
                let mut buffer = [0; 32768];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(n) => {
                            parser.lock().unwrap().feed(&buffer[..n]);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(e),
                    }
                    if wake.try_send(()).is_err() && wake.is_closed() {
                        break;
                    }
                }
                Ok(())
            })?;
        Ok(cx.new(|cx| {
            cx.spawn(async move |entity, cx| {
                while let Ok(message) = problems.recv().await {
                    if entity
                        .update(cx, |view: &mut Self, cx| {
                            view.status = Some(message);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            cx.spawn(async move |entity, cx| {
                while updates.recv().await.is_ok() {
                    if entity
                        .update(cx, |view: &mut Self, cx| {
                            let replies = view.terminal.lock().unwrap().drain_replies();
                            for response in replies {
                                (view.write)(response.into_bytes());
                            }
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                let message = match worker.join() {
                    Ok(Ok(())) => "Zsh 已退出".into(),
                    Ok(Err(e)) => format!("PTY 已关闭 · {e}"),
                    Err(_) => "PTY 读取线程异常退出".into(),
                };
                let _ = entity.update(cx, |view, cx| {
                    view.status = Some(message);
                    cx.notify();
                });
            })
            .detach();
            Self::new(
                terminal,
                move |data| {
                    let _ = commands.send(LocalCommand::Write(data));
                },
                move |cols, rows| {
                    let _ = resizes.send(LocalCommand::Resize(cols, rows));
                },
                cx,
            )
        }))
    }

    fn new(
        terminal: Arc<Mutex<Terminal>>,
        write: impl Fn(Vec<u8>) + 'static,
        resize: impl Fn(u16, u16) + 'static,
        cx: &Context<Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle(),
            terminal,
            write: Box::new(write),
            resize: Box::new(resize),
            area: Bounds::default(),
            wheel_remainder: 0.,
            dimensions: (80, 24),
            rows: BTreeMap::new(),
            cursor: None,
            composition: Composition::default(),
            status: None,
        }
    }

    pub fn open_remote(
        host: &str,
        write: impl Fn(Vec<u8>) + 'static,
        resize: impl Fn(u16, u16) + 'static,
        cx: &mut App,
    ) -> Entity<Self> {
        let terminal = Arc::new(Mutex::new(Terminal::new(80, 24, host)));
        cx.new(|cx| Self::new(terminal, write, resize, cx))
    }

    pub fn feed(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> Option<String> {
        let mut terminal = self.terminal.lock().unwrap();
        let cwd = terminal
            .feed(bytes)
            .into_iter()
            .rev()
            .find_map(|e| match e {
                CwdEvent::Directory(path) => {
                    std::str::from_utf8(path.as_bytes()).ok().map(str::to_owned)
                }
                _ => None,
            });
        for reply in terminal.drain_replies() {
            (self.write)(reply.into_bytes());
        }
        cx.notify();
        cwd
    }

    pub fn resize_transport(&self, cols: u16, rows: u16) {
        (self.resize)(cols, rows);
    }

    pub fn send(&mut self, event: InputEvent, cx: &mut Context<Self>) {
        let mut terminal = self.terminal.lock().unwrap();
        terminal.bottom();
        (self.write)(terminal.encode(&event));
        cx.notify();
    }

    fn copy(&self, cx: &mut App) -> bool {
        if let Some(text) = self.terminal.lock().unwrap().selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            true
        } else {
            false
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.composition.text.is_empty() {
            return;
        }
        let k = &event.keystroke;
        let key = k.key.as_str();
        if k.modifiers.platform && key == "c" {
            self.copy(cx);
            cx.stop_propagation();
            return;
        }
        if k.modifiers.platform && key == "k" {
            self.terminal.lock().unwrap().clear();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let input = if k.modifiers.platform && key == "v" {
            cx.read_from_clipboard()
                .and_then(|c| c.text())
                .map(InputEvent::Paste)
        } else if k.modifiers.platform {
            None
        } else if k.modifiers.control && key.len() == 1 {
            key.chars().next().map(InputEvent::Ctrl)
        } else {
            match key {
                "enter" => Some(InputEvent::Enter),

                "escape" => Some(InputEvent::Escape),
                "backspace" => Some(InputEvent::Backspace),
                "up" => Some(InputEvent::Arrow(Arrow::Up)),
                "down" => Some(InputEvent::Arrow(Arrow::Down)),
                "left" => Some(InputEvent::Arrow(Arrow::Left)),
                "right" => Some(InputEvent::Arrow(Arrow::Right)),
                _ => None,
            }
        };
        if let Some(input) = input {
            self.send(input, cx);
            cx.stop_propagation();
        }
    }
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .key_context("MobaTerminal")
            .on_action(cx.listener(|p, _: &crate::SendTab, _, cx| {
                p.send(InputEvent::Tab, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|p, _: &crate::SendBackTab, _, cx| {
                p.send(InputEvent::BackTab, cx);
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, w, cx| {
                    w.focus(&view.focus);
                    let (col, row, side) = cell_at(view.area, event.position);
                    view.terminal.lock().unwrap().start_selection(
                        col,
                        row,
                        side,
                        event.click_count,
                    );
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    let (col, row, side) = cell_at(view.area, event.position);
                    view.terminal
                        .lock()
                        .unwrap()
                        .extend_selection(col, row, side);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, _, w, cx| {
                    w.focus(&view.focus);
                    if !view.copy(cx)
                        && let Some(text) = cx.read_from_clipboard().and_then(|clip| clip.text())
                    {
                        view.send(InputEvent::Paste(text), cx);
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(|view, event: &ScrollWheelEvent, _, cx| {
                view.wheel_remainder +=
                    f32::from(event.delta.pixel_delta(px(crate::surface::HEIGHT)).y)
                        / crate::surface::HEIGHT;
                let lines = view.wheel_remainder.trunc() as i32;
                if lines != 0 {
                    view.wheel_remainder -= lines as f32;
                    view.terminal.lock().unwrap().scroll(lines);
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::key))
            .when_some(self.status.clone(), |d, s| {
                d.child(div().text_sm().child(s))
            })
            .child(TerminalSurface(cx.entity()))
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Mutex, Pane, Terminal};
    use gpui::{Modifiers, MouseButton, MouseDownEvent, TestAppContext, VisualTestContext};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[gpui::test]
    fn root_routes_shell_keys_without_moving_focus(cx: &mut TestAppContext) {
        use gpui::AppContext;
        cx.update(|c| {
            gpui_component::init(c);
            crate::bind_keys(c);
        });
        let writes = Rc::new(RefCell::new(Vec::new()));
        let sink = writes.clone();
        let mut handle = None;
        let (_, cx) = cx.add_window_view(|w, c| {
            let pane = c.new(|c| {
                Pane::new(
                    Arc::new(Mutex::new(Terminal::new(80, 24, "host"))),
                    move |bytes| sink.borrow_mut().extend(bytes),
                    |_, _| (),
                    c,
                )
            });
            let focus = pane.read(c).focus.clone();
            let root = gpui_component::Root::new(pane, w, c);
            w.focus(&focus);
            handle = Some(focus);
            root
        });
        let focus = handle.unwrap();
        for (key, bytes) in [
            ("tab", b"\t".as_slice()),
            ("shift-tab", b"\x1b[Z"),
            ("enter", b"\r"),
            ("backspace", b"\x7f"),
            ("escape", b"\x1b"),
            ("up", b"\x1b[A"),
            ("down", b"\x1b[B"),
            ("right", b"\x1b[C"),
            ("left", b"\x1b[D"),
            ("ctrl-c", b"\x03"),
            ("ctrl-d", b"\x04"),
            ("ctrl-r", b"\x12"),
            ("ctrl-l", b"\x0c"),
        ] {
            cx.simulate_keystrokes(key);
            assert_eq!(writes.take(), bytes, "{key}");
            assert!(cx.update(|w, _| focus.is_focused(w)), "{key}");
        }
    }

    #[gpui::test]
    fn reverse_drag_includes_first_cell_at_left_half_and_inset(cx: &mut TestAppContext) {
        let terminal = Arc::new(Mutex::new(Terminal::new(80, 24, "host")));
        let (pane, cx) = cx.add_window_view(|_, cx| {
            let mut pane = Pane::new(terminal.clone(), |_| (), |_, _| (), cx);
            pane.feed(b"(hello)", cx);
            pane
        });
        let (first, last) = cx.update(|_, cx| {
            let area = pane.read(cx).area;
            (
                crate::surface::cell_bounds(area, 0, 0, 1),
                crate::surface::cell_bounds(area, 6, 0, 1),
            )
        });
        let start = last.center() + gpui::point(last.size.width / 4., gpui::px(0.));
        for (target, x) in [
            (
                "first cell's left half",
                first.origin.x + first.size.width / 4.,
            ),
            ("first cell's left edge", first.origin.x),
            ("left inset", first.origin.x - gpui::px(2.)),
        ] {
            let end = gpui::point(x, first.center().y);
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
            assert_eq!(
                terminal.lock().unwrap().selected_text().as_deref(),
                Some("(hello)"),
                "{target}"
            );
        }
    }

    #[gpui::test]
    fn terminal_mouse_copy_and_paste_route_to_focused_transport(cx: &mut TestAppContext) {
        let writes = Rc::new(RefCell::new(Vec::<Vec<u8>>::new()));
        let sink = writes.clone();
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let mut pane = Pane::new(
                Arc::new(Mutex::new(Terminal::new(80, 24, "host"))),
                move |data| sink.borrow_mut().push(data),
                |_, _| (),
                cx,
            );
            window.focus(&pane.focus);
            pane.feed(b"hello world\x1b[?2004h", cx);
            pane
        });
        let cell = |col, cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::surface::cell_bounds(pane.read(cx).area, col, 0, 1))
        };
        let first = cell(0, cx);
        let first = first.center() - gpui::point(first.size.width / 4., gpui::px(0.));
        let last = cell(4, cx).center();
        cx.simulate_mouse_down(first, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(last, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(last, MouseButton::Left, Modifiers::default());
        cx.simulate_keystrokes("cmd-c cmd-v ctrl-c");
        assert_eq!(
            writes.borrow().as_slice(),
            &[b"\x1b[200~hello\x1b[201~".to_vec(), vec![3]]
        );
        let word = cell(7, cx).center();
        cx.simulate_event(MouseDownEvent {
            position: word,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_down(last, MouseButton::Right, Modifiers::default());
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().unwrap().text().unwrap()),
            "world"
        );
        cx.simulate_keystrokes("cmd-k");
        assert!(cx.update(|_, cx| {
            pane.read(cx)
                .rows
                .values()
                .all(|r| r.text().trim().is_empty())
        }));
    }
}
