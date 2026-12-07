use super::*;
use chrono::{DateTime, Local};
use engine::Command;

fn section() -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .px_2()
        .py_1()
}

fn title(name: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_sm()
        .child(name.into())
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
        div()
            .flex()
            .flex_col()
            .w(px(320.))
            .flex_shrink_0()
            .bg(rgb(0x20282e))
            .border_r_1()
            .border_color(rgb(0x38444b))
            .child(self.sessions_section(c))
            .child(self.files_section(c))
    }

    fn sessions_section(&self, c: &Context<Self>) -> Div {
        let header = row()
            .justify_between()
            .child(title("Sessions"))
            .child(button("搜索 ⌘O", c, |v, w, c| v.search(w, c)));
        let controls = row()
            .child(button("+ 新建会话", c, |v, w, c| v.edit(None, w, c)))
            .child(button("导入 ~/.ssh/config", c, |v, _, c| {
                v.update_profiles(c, |store| {
                    Ok(format!("已导入 {} 个会话", store.import_default()?))
                });
            }));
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
                    .h(px(24.))
                    .cursor_pointer()
                    .text_color(rgb(0xa3b8c2))
                    .child(format!("{}  {label}", if closed { "▸" } else { "▾" }))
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
        section().child(header).child(controls).child(list)
    }

    fn profile_row(&self, p: &Profile, c: &Context<Self>) -> Stateful<Div> {
        let open = p.clone();
        let connect = p.clone();
        let split = p.clone();
        let edit = p.clone();
        let delete = p.name.clone();
        row()
            .id(SharedString::from(format!("profile/{}", p.name)))
            .pl_2()
            .h(px(23.))
            .hover(|d| d.bg(rgb(0x2d3942)))
            .child(div().flex_1().min_w_0().truncate().child(p.name.clone()))
            .child(button("连接", c, move |v, w, c| {
                v.connect(connect.clone(), None, w, c)
            }))
            .child(button("分屏", c, move |v, w, c| {
                v.connect(split.clone(), Some(Axis::Horizontal), w, c)
            }))
            .child(button("编辑", c, move |v, w, c| {
                v.edit(Some(edit.clone()), w, c)
            }))
            .child(button("删除", c, move |v, w, c| {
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
        let area = section().border_t_1().border_color(rgb(0x38444b));
        let Some((id, r)) = self.active().and_then(|id| Some((id, self.remote(id)?))) else {
            return area.child(title("Files · 本地")).child(
                div()
                    .text_xs()
                    .text_color(rgb(0x9badb9))
                    .child("连接 SSH 后可浏览远端文件"),
            );
        };
        let area = area.child(title(format!("Files · {}", r.profile.host)));
        if r.disconnected {
            return area.child(div().text_xs().child("连接已断开"));
        }
        let base = r.path.clone();
        let area = area.on_drop(c.listener(move |v, paths: &ExternalPaths, _, _| {
            v.upload_paths(id, &base, paths.paths())
        }));
        let parent = remote::join(&r.path, "..");
        let base = r.path.clone();
        let nav = row()
            .child(button("↑", c, move |v, _, _| {
                v.list_path(id, parent.clone())
            }))
            .child(
                div()
                    .id("directory-path")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .cursor_text()
                    .child(r.path.clone())
                    .on_click(
                        c.listener(move |v, _, w, c| v.ask(dialogs::Request::Path(id), w, c)),
                    ),
            )
            .child(button("刷新", c, move |v, _, _| {
                v.list_path(id, base.clone())
            }));
        let actions = row()
            .child(button("上传", c, move |v, _, c| v.upload(id, c)))
            .child(button("新建目录", c, move |v, w, c| {
                v.ask(dialogs::Request::Mkdir(id), w, c)
            }))
            .child(button(
                if r.hidden {
                    "☑ 隐藏项"
                } else {
                    "☐ 隐藏项"
                },
                c,
                move |v, _, _| {
                    if let Some(r) = v.slots.get_mut(&id).and_then(|s| s.remote.as_mut()) {
                        r.hidden = !r.hidden;
                    }
                },
            ))
            .child(button(
                if r.follow { "☑ 跟随" } else { "☐ 跟随" },
                c,
                move |v, _, _| {
                    if let Some(r) = v.slots.get_mut(&id).and_then(|s| s.remote.as_mut()) {
                        r.follow = !r.follow;
                    }
                },
            ));
        let mut list = div()
            .id(("files-list", id.as_u64()))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for entry in r
            .entries
            .iter()
            .filter(|e| r.hidden || !e.name.starts_with('.'))
        {
            list = list.child(self.file_row(id, &r.path, entry, c));
        }
        area.child(nav).child(actions).child(list)
    }

    fn list_path(&self, id: EntityId, path: String) {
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
        let when = DateTime::from_timestamp(entry.mtime.into(), 0)
            .map(|t| t.with_timezone(&Local).format("%m-%d %H:%M").to_string())
            .unwrap_or_default();
        let mut line = row()
            .id(SharedString::from(format!("entry/{path}")))
            .h(px(23.))
            .hover(|d| d.bg(rgb(0x2d3942)))
            .child(div().flex_1().min_w_0().truncate().child(if directory {
                format!("▸ {name}")
            } else {
                name.clone()
            }))
            .child(div().text_color(rgb(0x99aab4)).child(if directory {
                String::new()
            } else {
                size_text(entry.size)
            }))
            .child(div().text_color(rgb(0x99aab4)).child(when));
        if directory {
            let dest = path.clone();
            line = line.on_click(c.listener(move |v, e: &ClickEvent, _, _| {
                if e.click_count() == 2 {
                    v.list_path(id, dest.clone())
                }
            }));
        } else {
            line = line.child(button("下载", c, move |v, _, c| {
                v.download(id, name.clone(), c)
            }));
        }
        line.child(button("删除", c, move |v, w, c| {
            v.delete_remote(id, path.clone(), directory, w, c)
        }))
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

    pub fn status_bar(&self, c: &Context<Self>) -> Div {
        let mut bar = row()
            .h(px(26.))
            .flex_shrink_0()
            .gap_2()
            .px_2()
            .bg(rgb(0x29353d));
        let Some((id, r)) = self.active().and_then(|id| Some((id, self.remote(id)?))) else {
            return bar.child(if self.message.is_empty() {
                "Local zsh".to_string()
            } else {
                self.message.clone()
            });
        };
        bar = bar
            .child(r.profile.host.clone())
            .child(div().flex_1().min_w_0().truncate().child(r.status.clone()));
        if !self.message.is_empty() {
            bar = bar.child(div().max_w(px(240.)).truncate().child(self.message.clone()));
        }
        if r.disconnected {
            let profile = r.profile.clone();
            return bar.child(button("重连", c, move |v, w, c| {
                v.connect(profile.clone(), Some(Axis::Horizontal), w, c);
                if v.active() != Some(id) {
                    v.close_pane(id, w, c);
                }
            }));
        }
        if let Some(m) = &r.metrics {
            let gib = 1024f64.powi(3);
            let pct = 100. * m.mem_used as f64 / m.mem_total as f64;
            bar = bar
                .child(utilization(format!("CPU {:.0}%", m.cpu), m.cpu))
                .child("·")
                .child(utilization(
                    format!(
                        "MEM {:.1}/{:.1}G ({pct:.0}%)",
                        m.mem_used as f64 / gib,
                        m.mem_total as f64 / gib
                    ),
                    pct,
                ))
                .child("·")
                .child(utilization(
                    format!("DISK {:.0}% / {:.1}G", m.disk, m.disk_total as f64 / gib),
                    m.disk,
                ));
        }
        bar
    }
}
