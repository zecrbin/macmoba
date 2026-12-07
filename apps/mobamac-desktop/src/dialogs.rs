use super::{engine::Command, remote::join, *};
use gpui_component::{
    Sizable,
    input::{Input, InputEvent, InputState},
};
use mobamac_store::Auth;
use tokio::sync::oneshot;

pub(super) enum Request {
    Prompt {
        label: String,
        echo: bool,
        reply: oneshot::Sender<String>,
    },
    Mkdir(EntityId),
    Path(EntityId),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Method {
    Agent,
    Key,
    Password,
}

enum Kind {
    Search,
    Edit {
        original: Option<String>,
        method: Method,
    },
    Ask(Request),
}
struct Field {
    label: &'static str,
    state: Entity<InputState>,
    _subscription: Subscription,
}
pub(super) struct Dialog {
    title: String,
    kind: Kind,
    fields: Vec<Field>,
    error: String,
    saving: bool,
}
impl Dialog {
    fn new(title: impl Into<String>, kind: Kind) -> Self {
        Self {
            title: title.into(),
            kind,
            fields: vec![],
            error: String::new(),
            saving: false,
        }
    }
    fn field(
        &mut self,
        label: &'static str,
        value: String,
        placeholder: &'static str,
        masked: bool,
        w: &mut Window,
        c: &mut Context<Workspace>,
    ) {
        let state = c.new(|c| {
            InputState::new(w, c)
                .default_value(value)
                .placeholder(placeholder)
                .masked(masked)
        });
        let sub = c.subscribe_in(&state, w, |_, _, ev: &InputEvent, _, c| {
            if let InputEvent::Change = ev {
                c.notify()
            }
        });
        self.fields.push(Field {
            label,
            state,
            _subscription: sub,
        });
    }
    fn value(&self, label: &str, c: &App) -> String {
        self.fields
            .iter()
            .find(|f| f.label == label)
            .map(|f| f.state.read(c).value().to_string())
            .unwrap_or_default()
    }
    fn profile(&self, method: Method, c: &App) -> anyhow::Result<Profile> {
        let val = |label| self.value(label, c).trim().to_owned();
        let jump = val("跳板机");
        Ok(Profile {
            group: val("分组"),
            name: val("名称"),
            host: val("主机"),
            user: val("用户"),
            port: val("端口")
                .parse()
                .map_err(|_| anyhow::anyhow!("端口应为 1–65535 的整数"))?,
            auth: match method {
                Method::Agent => Auth::Agent,
                Method::Password => Auth::Password,
                Method::Key => Auth::PrivateKey(val("私钥路径")),
            },
            jump: (!jump.is_empty()).then_some(jump),
        })
    }
}
impl Workspace {
    fn show_dialog(&mut self, d: Dialog, w: &mut Window, c: &mut Context<Self>) {
        d.fields[0].state.update(c, |field, c| field.focus(w, c));
        self.dialog = Some(d);
        c.notify();
    }
    pub(super) fn search(&mut self, w: &mut Window, c: &mut Context<Self>) {
        let mut d = Dialog::new("快速连接", Kind::Search);
        d.field("搜索", String::new(), "会话名、主机或分组", false, w, c);
        self.show_dialog(d, w, c);
    }
    pub(super) fn edit(&mut self, profile: Option<Profile>, w: &mut Window, c: &mut Context<Self>) {
        let original = profile.as_ref().map(|p| p.name.clone());
        let p = profile.unwrap_or_default();
        let (method, key) = match p.auth {
            Auth::Agent => (Method::Agent, String::new()),
            Auth::Password => (Method::Password, String::new()),
            Auth::PrivateKey(path) => (Method::Key, path),
        };
        let title = if original.is_some() {
            "编辑会话"
        } else {
            "新建会话"
        };
        let mut d = Dialog::new(title, Kind::Edit { original, method });
        for (label, value, hint) in [
            ("名称", p.name, "会话名称"),
            ("分组", p.group, "可选"),
            ("主机", p.host, "主机名或 IP"),
            ("端口", p.port.to_string(), "22"),
            ("用户", p.user, "远程用户名"),
            (
                "跳板机",
                p.jump.unwrap_or_default(),
                "会话名或 host，多级用逗号分隔",
            ),
            ("私钥路径", key, "~/.ssh/id_ed25519"),
        ] {
            d.field(label, value, hint, false, w, c);
        }
        d.field("凭证", String::new(), "留空保留原凭证", true, w, c);
        self.show_dialog(d, w, c);
    }
    pub(super) fn ask(&mut self, request: Request, w: &mut Window, c: &mut Context<Self>) {
        if self.dialog.is_some() {
            self.queued.push_back(request);
            return;
        }
        let (title, masked, value) = match &request {
            Request::Prompt { label, echo, .. } => (label.clone(), !*echo, String::new()),
            Request::Mkdir(_) => ("新建远程目录".into(), false, String::new()),
            Request::Path(id) => {
                let Some(remote) = self.slots.get(id).and_then(|s| s.remote.as_ref()) else {
                    return;
                };
                ("跳转到远程目录".into(), false, remote.path.clone())
            }
        };
        let mut d = Dialog::new(title, Kind::Ask(request));
        d.field("输入", value, "", masked, w, c);
        self.show_dialog(d, w, c);
    }
    pub(super) fn dismiss(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.dialog.as_ref().is_some_and(|d| d.saving) {
            return;
        }
        self.dialog = None;
        if let Some(request) = self.queued.pop_front() {
            self.ask(request, w, c);
        } else if let Some(slot) = self.active().and_then(|id| self.slots.get(&id)) {
            w.focus(&slot.pane.read(c).focus);
        }
        c.notify();
    }
    fn matches<'a>(&'a self, d: &Dialog, c: &App) -> impl Iterator<Item = &'a Profile> {
        let q = d.value("搜索", c).to_lowercase();
        self.profiles.iter().filter(move |p| {
            [&p.name, &p.group, &p.host]
                .iter()
                .any(|s| s.to_lowercase().contains(&q))
        })
    }
    fn submit_dialog(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.dialog.as_ref().is_some_and(|d| d.saving) {
            return;
        }
        let Some(mut d) = self.dialog.take() else {
            return;
        };
        match &d.kind {
            Kind::Edit { original, method } => {
                let profile = match d.profile(*method, c) {
                    Ok(profile) => profile,
                    Err(e) => {
                        d.error = e.to_string();
                        self.dialog = Some(d);
                        c.notify();
                        return;
                    }
                };
                let original = original.clone();
                let secret = d.value("凭证", c);
                let task = self.store_task(c, move |store| {
                    store.save(
                        original.as_deref(),
                        profile,
                        (!secret.is_empty()).then_some(secret.as_str()),
                    )
                });
                d.saving = true;
                self.dialog = Some(d);
                c.notify();
                c.spawn_in(w, async move |weak, c| {
                    let result = task.await;
                    let _ = c.update(|w, c| {
                        weak.update(c, |v, c| {
                            if let Some(d) = v.dialog.as_mut() {
                                d.saving = false;
                            }
                            match result {
                                Ok(()) => {
                                    v.reload(c);
                                    v.dismiss(w, c);
                                }
                                Err(e) => {
                                    if let Some(d) = v.dialog.as_mut() {
                                        d.error = e.to_string();
                                    }
                                    c.notify();
                                }
                            }
                        })
                    });
                })
                .detach();
                return;
            }
            Kind::Search => {
                let found = self.matches(&d, c).next().cloned();
                if let Some(profile) = found {
                    self.dismiss(w, c);
                    self.connect(profile, None, w, c);
                    return;
                }
                d.error = "没有匹配的会话".into();
                self.dialog = Some(d);
                c.notify();
                return;
            }
            Kind::Ask(_) => {
                let value = d.value("输入", c);
                if let Kind::Ask(request) = d.kind {
                    match request {
                        Request::Prompt { reply, .. } => {
                            let _ = reply.send(value);
                        }
                        Request::Path(id) => {
                            if let Some(r) = self.slots.get(&id).and_then(|s| s.remote.as_ref()) {
                                r.session.send(Command::List(value));
                            }
                        }
                        Request::Mkdir(id) => {
                            if value.is_empty()
                                || value.contains('/')
                                || matches!(value.as_str(), "." | "..")
                            {
                                d.kind = Kind::Ask(Request::Mkdir(id));
                                d.error = "请输入单个目录名称".into();
                                self.dialog = Some(d);
                                c.notify();
                                return;
                            }
                            if let Some(r) = self.slots.get(&id).and_then(|s| s.remote.as_ref()) {
                                r.session.send(Command::Mkdir(join(&r.path, &value)));
                            }
                        }
                    }
                }
            }
        }
        self.dismiss(w, c);
    }
    pub(super) fn render_dialog(&self, c: &Context<Self>) -> impl IntoElement {
        let d = self.dialog.as_ref().unwrap();
        let mut panel = div()
            .id("dialog-scroll")
            .overflow_y_scroll()
            .w(px(480.))
            .max_h_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_md()
            .bg(rgb(0x252e35))
            .child(div().text_base().child(d.title.clone()));
        for f in &d.fields {
            let mut label = f.label;
            if let Kind::Edit { method, .. } = &d.kind {
                if f.label == "私钥路径" {
                    let mut options = row().gap_2();
                    for (auth, title) in [
                        (Method::Agent, "SSH Agent"),
                        (Method::Key, "私钥"),
                        (Method::Password, "密码"),
                    ] {
                        options = options.child(
                            button(title, c, move |v, _, _| {
                                if let Some(Dialog {
                                    kind: Kind::Edit { method, .. },
                                    ..
                                }) = &mut v.dialog
                                {
                                    *method = auth;
                                }
                            })
                            .bg(rgb(if auth == *method {
                                0x39705e
                            } else {
                                0x313a40
                            })),
                        );
                    }
                    panel = panel.child(
                        row()
                            .child(div().w(px(70.)).child("认证方式"))
                            .child(options),
                    );
                    if *method != Method::Key {
                        continue;
                    }
                }
                if f.label == "凭证" {
                    match method {
                        Method::Agent => continue,
                        Method::Key => label = "私钥口令",
                        Method::Password => label = "密码",
                    }
                }
            }
            panel = panel.child(
                row()
                    .flex_shrink_0()
                    .child(div().w(px(70.)).child(label))
                    .child(div().flex_1().min_w_0().child(Input::new(&f.state).small())),
            );
        }
        if matches!(d.kind, Kind::Search) {
            for (i, p) in self.matches(d, c).enumerate() {
                let profile = p.clone();
                panel = panel.child(
                    row()
                        .id(("result", i))
                        .px_2()
                        .py_1()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0x40535b)))
                        .child(format!("{}   {}@{}", p.name, p.user, p.host))
                        .on_click(c.listener(move |v, _, w, c| {
                            v.dismiss(w, c);
                            v.connect(profile.clone(), None, w, c)
                        })),
                );
            }
        }
        if d.saving {
            panel = panel.child("正在保存…");
        }
        if !d.error.is_empty() {
            panel = panel.child(div().text_color(rgb(0xffa791)).child(d.error.clone()));
        }
        panel = panel.child(
            row()
                .justify_end()
                .child(button("取消", c, |v, w, c| v.dismiss(w, c)))
                .child(button("确定", c, |v, w, c| v.submit_dialog(w, c))),
        );
        div()
            .key_context("MobaDialog")
            .on_action(
                c.listener(|v, _: &gpui_component::input::Enter, w, c| v.submit_dialog(w, c)),
            )
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::{Request, Root, Workspace, bind_keys, oneshot};
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn prompt_accepts_native_input_and_restores_focus(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            bind_keys(cx);
        });
        let mut workspace = None;
        let (_, cx) = cx.add_window_view(|w, c| {
            let view = c.new(|c| Workspace::new(None, w, c));
            workspace = Some(view.clone());
            Root::new(view, w, c)
        });
        let workspace = workspace.unwrap();
        let (reply, mut answer) = oneshot::channel();
        cx.update(|w, c| {
            workspace.update(c, |v, c| {
                v.ask(
                    Request::Prompt {
                        label: "验证码".into(),
                        echo: false,
                        reply,
                    },
                    w,
                    c,
                )
            })
        });
        cx.run_until_parked();
        cx.simulate_input("90213");
        cx.simulate_keystrokes("enter");
        assert_eq!(answer.try_recv().unwrap(), "90213");
        cx.simulate_keystrokes("cmd-o");
        cx.simulate_input("web");
        cx.update(|_, c| {
            assert_eq!(
                workspace.read(c).dialog.as_ref().unwrap().value("搜索", c),
                "web"
            )
        });
        cx.simulate_keystrokes("escape");
        cx.update(|w, c| {
            let v = workspace.read(c);
            assert!(v.dialog.is_none());
            assert!(
                v.slots[&v.active().unwrap()]
                    .pane
                    .read(c)
                    .focus
                    .is_focused(w)
            );
        });
    }
}
