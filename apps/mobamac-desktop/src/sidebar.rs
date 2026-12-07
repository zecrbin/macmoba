use super::*;
use chrono::{DateTime, Local};
use engine::Command;
use gpui_component::{Sizable, input::Input, tooltip::Tooltip};

const EDGE: u32 = 0x2b3340;
const MUTED: u32 = 0x93a1b5;
const GREEN: u32 = 0x72c69b;
const GOLD: u32 = 0xd5ac69;
const BLUE: u32 = 0x83b5e6;

fn section() -> Div {
    div().flex().flex_col().min_h_0().overflow_hidden()
}

fn header() -> Div {
    row()
        .h(px(32.))
        .px_2()
        .gap_2()
        .flex_shrink_0()
        .bg(rgb(0x1b2028))
        .border_b_1()
        .border_color(rgb(EDGE))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(0xbdc8d7))
        .text_size(px(11.))
}

fn dot(color: u32) -> Div {
    div()
        .size(px(6.))
        .flex_shrink_0()
        .rounded_full()
        .bg(rgb(color))
}

fn folder() -> Div {
    div()
        .w(px(13.))
        .flex_shrink_0()
        .child(div().w(px(6.)).h(px(3.)).rounded_t_sm().bg(rgb(GOLD)))
        .child(div().h(px(8.)).rounded_sm().bg(rgb(GOLD)))
}

fn icon_button(
    label: &'static str,
    hint: &'static str,
    c: &Context<Workspace>,
    action: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Stateful<Div> {
    button(label, c, action)
        .w(px(21.))
        .h(px(20.))
        .p_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(0x212833))
        .border_1()
        .border_color(rgb(0x36404e))
        .rounded_sm()
        .tooltip(move |w, c| Tooltip::new(hint).build(w, c))
}

fn centered(message: impl Into<SharedString>) -> Div {
    section()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .px_3()
        .text_xs()
        .text_color(rgb(MUTED))
        .child(message.into())
}

fn size_text(bytes: u64) -> String {
    for (shift, unit) in [(30, "G"), (20, "M"), (10, "K")] {
        if bytes >= 1 << shift {
            return format!("{:.1}{unit}", bytes as f64 / (1u64 << shift) as f64);
        }
    }
    format!("{bytes} B")
}

fn utilization(label: String, percent: f64) -> Div {
    div()
        .flex_shrink_0()
        .px_2()
        .rounded_full()
        .bg(rgb(0x242b36))
        .font_family("Menlo")
        .text_size(px(10.))
        .text_color(rgb(if percent > 90. {
            0xff7d71
        } else if percent > 80. {
            0xffb568
        } else {
            0xbdd0cb
        }))
        .child(label)
}

impl Workspace {
    pub fn sidebar(&self, c: &Context<Self>) -> Div {
        section()
            .w(px(280.))
            .flex_shrink_0()
            .bg(rgb(0x181c23))
            .border_r_1()
            .border_color(rgb(EDGE))
            .child(self.sessions_section(c))
            .child(self.files_section(c))
    }

    fn sessions_section(&self, c: &Context<Self>) -> Div {
        let heading = header()
            .child(
                row()
                    .id("sessions-toggle")
                    .flex_1()
                    .cursor_pointer()
                    .child(if self.sessions_folded { "▸" } else { "▾" })
                    .child("SESSIONS")
                    .child(
                        div()
                            .px_1()
                            .rounded_sm()
                            .bg(rgb(EDGE))
                            .child(self.profiles.len().to_string()),
                    )
                    .on_click(c.listener(|v, _, _, c| {
                        v.sessions_folded = !v.sessions_folded;
                        c.notify()
                    })),
            )
            .child(icon_button("+", "新建会话", c, |v, w, c| {
                v.edit(None, w, c)
            }));
        if self.sessions_folded {
            return section().flex_shrink_0().child(heading);
        }
        let mut list = div()
            .id("sessions-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for profiles in self.profiles.chunk_by(|a, b| a.group == b.group) {
            let group = profiles[0].group.clone();
            let closed = self.collapsed.contains(&group);
            let label = if group.is_empty() {
                "未分组"
            } else {
                &group
            };
            list = list.child(
                row()
                    .id(SharedString::from(format!("group/{group}")))
                    .h(px(25.))
                    .px_2()
                    .gap_2()
                    .cursor_pointer()
                    .text_color(rgb(0xa3b8c2))
                    .child(if closed { "▸" } else { "▾" })
                    .child(folder())
                    .child(label.to_owned())
                    .on_click(c.listener(move |v, _, _, c| {
                        if !v.collapsed.remove(&group) {
                            v.collapsed.insert(group.clone());
                        }
                        c.notify()
                    })),
            );
            if !closed {
                for p in profiles {
                    list = list.child(self.profile_row(p, c));
                }
            }
        }
        if self.profiles.is_empty() {
            list = list.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无已保存的会话"),
            );
        }
        section().flex_1().child(heading).child(list)
    }

    fn profile_row(&self, p: &Profile, c: &Context<Self>) -> Stateful<Div> {
        let open = p.clone();
        let online = self
            .slots
            .values()
            .filter_map(|s| s.remote.as_ref())
            .any(|r| r.connected && r.profile.name == p.name);
        let split = p.clone();
        let edit = p.clone();
        let delete = p.name.clone();
        row()
            .id(SharedString::from(format!("profile/{}", p.name)))
            .mx_1()
            .px_1()
            .h(px(39.))
            .rounded_sm()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(0x252e3a)))
            .child(dot(if online { GREEN } else { 0x5c6777 }))
            .child(
                div()
                    .w(px(14.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .h(px(10.))
                            .border_1()
                            .border_color(rgb(BLUE))
                            .rounded_sm()
                            .bg(rgb(0x253646)),
                    )
                    .child(div().w(px(6.)).h(px(2.)).bg(rgb(BLUE))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xe3e9f2))
                            .child(p.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(10.))
                            .font_family("Menlo")
                            .text_color(rgb(MUTED))
                            .child(format!("{}@{}:{}", p.user, p.host, p.port)),
                    ),
            )
            .child(icon_button("◫", "分屏连接", c, move |v, w, c| {
                v.connect(split.clone(), Some(Axis::Horizontal), w, c)
            }))
            .child(icon_button("✎", "编辑会话", c, move |v, w, c| {
                v.edit(Some(edit.clone()), w, c)
            }))
            .child(icon_button("×", "删除会话", c, move |v, w, c| {
                v.delete_profile(delete.clone(), w, c)
            }))
            .on_click(c.listener(move |v, e: &ClickEvent, w, c| {
                if e.click_count() == 2 {
                    v.connect(open.clone(), None, w, c)
                }
            }))
    }

    fn delete_profile(&self, name: String, w: &mut Window, c: &mut Context<Self>) {
        let answer = w.prompt(
            PromptLevel::Warning,
            &format!("删除会话「{name}」？"),
            Some("此会话的保存凭证也将删除。"),
            &["取消", "删除"],
            c,
        );
        c.spawn(async move |v, c| {
            if answer.await == Ok(1) {
                let _ = v.update(c, |v, c| {
                    v.update_profiles(c, move |store| {
                        store.delete(&name)?;
                        Ok(format!("已删除会话 {name}"))
                    });
                });
            }
        })
        .detach();
    }

    fn files_section(&self, c: &Context<Self>) -> Div {
        let area = section().flex_1().border_t_1().border_color(rgb(EDGE));
        let Some((id, r)) = self.active().and_then(|id| Some((id, self.remote(id)?))) else {
            return area
                .child(header().child("FILES · 本地"))
                .child(centered("连接 SSH 后可浏览远端文件"));
        };
        let base = r.path.clone();
        let mut heading = header().child(
            div()
                .flex_1()
                .truncate()
                .child(format!("FILES · {}", r.profile.host)),
        );
        if r.connected {
            heading = heading.child(icon_button("↻", "刷新目录", c, move |v, _, _| {
                v.list_path(id, base.clone())
            }));
        }
        let area = area.child(heading);
        if r.disconnected {
            return area.child(centered(r.status.clone()));
        }
        if !r.connected {
            return area.child(centered("连接中…"));
        }
        let base = r.path.clone();
        let parent = remote::join(&r.path, "..");
        let nav = row()
            .mx_2()
            .mt_2()
            .p(px(2.))
            .rounded_md()
            .border_1()
            .border_color(rgb(EDGE))
            .bg(rgb(0x12161c))
            .child(icon_button("↑", "上一级目录", c, move |v, _, _| {
                v.list_path(id, parent.clone())
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&r.path_input).small().appearance(false)),
            );
        let actions = row()
            .px_2()
            .py_1()
            .child(button("上传", c, move |v, _, c| v.upload(id, c)))
            .child(button("新建", c, move |v, w, c| {
                v.ask(dialogs::Request::Mkdir(id), w, c)
            }))
            .child(
                button("隐藏", c, move |v, _, _| {
                    if let Some(r) = v.slots.get_mut(&id).and_then(|s| s.remote.as_mut()) {
                        r.hidden = !r.hidden;
                    }
                })
                .when(r.hidden, |b| b.bg(rgb(0x273e5a)).text_color(rgb(BLUE))),
            )
            .child(
                button("跟随", c, move |v, _, _| {
                    if let Some(r) = v.slots.get_mut(&id).and_then(|s| s.remote.as_mut()) {
                        r.set_follow(!r.follow);
                    }
                })
                .when(r.follow, |b| b.bg(rgb(0x203a31)).text_color(rgb(GREEN))),
            );
        let cols = row()
            .h(px(22.))
            .px_2()
            .bg(rgb(0x1b2028))
            .text_color(rgb(MUTED))
            .text_size(px(10.))
            .child(div().flex_1().child("名称"))
            .child(div().w(px(48.)).child("大小"))
            .child(div().w(px(46.)).child("操作"));
        let area = area.child(nav).child(actions).child(cols);
        if r.loading {
            return area.child(centered("加载中..."));
        }
        if let Some(error) = &r.files_error {
            let retry = r.requested_path.clone();
            return area.child(centered(error.clone()).child(button(
                "重试",
                c,
                move |v, _, _| v.list_path(id, retry.clone()),
            )));
        }
        let mut list = div()
            .id(("files-list", id.as_u64()))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let mut visible = r
            .entries
            .iter()
            .filter(|e| r.hidden || !e.name.starts_with('.'))
            .peekable();
        if visible.peek().is_none() {
            list = list.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("此目录没有可见文件"),
            );
        }
        for entry in visible {
            list = list.child(self.file_row(id, &r.path, entry, c));
        }
        area.child(
            div()
                .id(("file-drop", id.as_u64()))
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .border_1()
                .border_color(rgb(0x181c23))
                .drag_over::<ExternalPaths>(|s, _, _, _| {
                    s.border_dashed()
                        .border_color(rgb(0x3b82f6))
                        .bg(rgb(0x202e42))
                })
                .on_drop(c.listener(move |v, paths: &ExternalPaths, _, _| {
                    v.upload_paths(id, &base, paths.paths())
                }))
                .child(list),
        )
    }

    pub(super) fn list_path(&self, id: EntityId, path: String) {
        if let Some(r) = self.remote(id) {
            r.session.send(Command::List(path));
        }
    }

    fn file_row(
        &self,
        id: EntityId,
        base: &str,
        entry: &engine::Entry,
        c: &Context<Self>,
    ) -> Stateful<Div> {
        let path = remote::join(base, &entry.name);
        let directory = entry.directory;
        let name = entry.name.clone();
        let marker = if directory {
            folder()
        } else {
            div()
                .w(px(10.))
                .h(px(13.))
                .mx(px(1.5))
                .border_1()
                .rounded_sm()
                .border_color(rgb(BLUE))
                .bg(rgb(0x2d4357))
        };
        let mut actions = row().w(px(46.)).justify_end();
        if !directory {
            actions = actions.child(icon_button("↓", "下载文件", c, move |v, _, c| {
                v.download(id, name.clone(), c)
            }));
        }
        let modified = DateTime::from_timestamp(entry.mtime.into(), 0).map(|time| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        });
        let dest = path.clone();
        let line = row()
            .id(SharedString::from(format!("entry/{path}")))
            .px_2()
            .h(px(25.))
            .hover(|d| d.bg(rgb(0x252e3a)))
            .child(marker)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .id("entry-name")
                    .when_some(modified, |name, time| {
                        name.tooltip(move |w, c| {
                            Tooltip::new(format!("修改时间 {time}")).build(w, c)
                        })
                    })
                    .child(entry.name.clone()),
            )
            .child(
                div()
                    .w(px(48.))
                    .font_family("Menlo")
                    .text_size(px(10.))
                    .text_color(rgb(MUTED))
                    .child(if directory {
                        "—".into()
                    } else {
                        size_text(entry.size)
                    }),
            )
            .child(actions.child(icon_button(
                "×",
                "删除远端项目",
                c,
                move |v, w, c| v.delete_remote(id, path.clone(), directory, w, c),
            )));
        line.when(directory, |line| {
            line.cursor_pointer()
                .on_click(c.listener(move |v, e: &ClickEvent, _, _| {
                    if e.click_count() == 2 {
                        v.list_path(id, dest.clone());
                    }
                }))
        })
    }

    fn delete_remote(
        &self,
        id: EntityId,
        path: String,
        directory: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let answer = w.prompt(
            PromptLevel::Warning,
            "删除远端项目？",
            Some(&path),
            &["取消", "删除"],
            c,
        );
        c.spawn(async move |v, c| {
            if answer.await == Ok(1) {
                let _ = v.update(c, |v, _| {
                    if let Some(r) = v.remote(id) {
                        r.session.send(Command::Delete { path, directory });
                    }
                });
            }
        })
        .detach();
    }

    pub fn status_bar(&self, _c: &Context<Self>) -> Div {
        let mut bar = row()
            .h(px(26.))
            .flex_shrink_0()
            .gap_2()
            .px_2()
            .bg(rgb(0x1b2028))
            .border_t_1()
            .border_color(rgb(EDGE));
        let Some(r) = self.active().and_then(|id| self.remote(id)) else {
            return bar.child(dot(GREEN)).child("Local zsh").child(
                div()
                    .text_color(rgb(MUTED))
                    .truncate()
                    .child(self.message.clone()),
            );
        };
        bar = bar
            .child(dot(if r.connected {
                GREEN
            } else if r.disconnected {
                0xe8807a
            } else {
                GOLD
            }))
            .child(r.profile.host.clone())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(MUTED))
                    .child(if !self.message.is_empty() {
                        self.message.clone()
                    } else {
                        format!("{}  {}", r.status, r.path)
                    }),
            );
        if let Some(percent) = r.progress {
            bar = bar.child(
                row()
                    .flex_1()
                    .justify_center()
                    .child("SFTP")
                    .child(
                        div()
                            .w(px(78.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(rgb(EDGE))
                            .child(
                                div()
                                    .w(px(78. * percent as f32 / 100.))
                                    .h_full()
                                    .rounded_full()
                                    .bg(rgb(0x3b82f6)),
                            ),
                    )
                    .child(format!("{percent}%")),
            );
        }
        if let Some(m) = &r.metrics {
            let gib = 1024f64.powi(3);
            let pct = 100. * m.mem_used as f64 / m.mem_total as f64;
            bar = bar
                .child(utilization(format!("CPU {:.0}%", m.cpu), m.cpu))
                .child(utilization(
                    format!(
                        "MEM {:.1}/{:.1}G ({pct:.0}%)",
                        m.mem_used as f64 / gib,
                        m.mem_total as f64 / gib
                    ),
                    pct,
                ))
                .child(utilization(format!("DISK {:.0}%", m.disk), m.disk));
        }
        bar
    }
}
