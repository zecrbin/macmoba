use crate::{
    ime::Composition,
    surface::{CachedRow, TerminalSurface},
};
use gpui::{prelude::*, *};
use mobamac_term::{Arrow, InputEvent, LocalPty, Terminal};
use std::{
    collections::BTreeMap,
    io::Read,
    sync::{Arc, Mutex},
    thread,
};

pub struct Pane {
    pub focus: FocusHandle,
    pub pty: LocalPty,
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
        let host = std::process::Command::new("/bin/hostname").output()?;
        let terminal = Arc::new(Mutex::new(Terminal::new(
            80,
            24,
            String::from_utf8_lossy(&host.stdout).trim(),
        )));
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
                while updates.recv().await.is_ok() {
                    if entity
                        .update(cx, |view: &mut Self, cx| {
                            let replies = view.terminal.lock().unwrap().drain_replies();
                            for response in replies {
                                if let Err(error) = view.pty.write(response.as_bytes()) {
                                    view.status = Some(error.to_string());
                                    break;
                                }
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
            Self {
                focus: cx.focus_handle(),
                pty,
                terminal,
                dimensions: (80, 24),
                rows: BTreeMap::new(),
                cursor: None,
                composition: Composition::default(),
                status: None,
            }
        }))
    }

    pub fn send(&mut self, event: InputEvent, cx: &mut Context<Self>) {
        let bytes = self.terminal.lock().unwrap().encode(&event);
        if let Err(e) = self.pty.write(&bytes) {
            self.status = Some(e.to_string());
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.composition.text.is_empty() {
            return;
        }
        let k = &event.keystroke;
        let key = k.key.as_str();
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
                "tab" => Some(InputEvent::Tab),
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
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, w, _| w.focus(&view.focus)),
            )
            .on_key_down(cx.listener(Self::key))
            .when_some(self.status.clone(), |d, s| {
                d.child(div().text_sm().child(s))
            })
            .child(TerminalSurface(cx.entity()))
    }
}
