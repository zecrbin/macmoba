use super::*;
use anyhow::{Context as _, Result, ensure};
use engine::{Auth, Command, Event, Target};
use gpui_component::input::{InputEvent, InputState};
use mobamac_store::Auth as StoredAuth;
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Default)]
struct ShellDirectory {
    path: Option<String>,
    last_osc: Option<Instant>,
}

impl ShellDirectory {
    fn observe(&mut self, path: String, sampled: Option<Instant>) -> bool {
        if let Some(start) = sampled {
            if self.last_osc.is_some_and(|osc| start <= osc) {
                return false;
            }
        } else {
            self.last_osc = Some(Instant::now());
        }
        if self.path.as_ref() == Some(&path) {
            return false;
        }
        self.path = Some(path);
        true
    }
}

#[derive(PartialEq)]
pub(super) struct MetricLabel {
    pub text: String,
    pub color: u32,
}

impl MetricLabel {
    fn new(text: String, percent: f64) -> Self {
        let color = if percent > 90. {
            0xff7d71
        } else if percent > 80. {
            0xffb568
        } else {
            0xbdd0cb
        };
        Self { text, color }
    }
}

fn metric_labels(m: engine::Metrics) -> [MetricLabel; 3] {
    const GIB: f64 = (1024 * 1024 * 1024) as f64;
    let pct = 100. * m.mem_used as f64 / m.mem_total as f64;
    [
        MetricLabel::new(format!("CPU {:.0}%", m.cpu), m.cpu),
        MetricLabel::new(
            format!(
                "MEM {:.1}/{:.1}G ({pct:.0}%)",
                m.mem_used as f64 / GIB,
                m.mem_total as f64 / GIB
            ),
            pct,
        ),
        MetricLabel::new(format!("DISK {:.0}%", m.disk), m.disk),
    ]
}

pub struct Remote {
    pub path_input: Entity<InputState>,
    _path_subscription: Subscription,
    pub connected: bool,
    pub profile: Profile,
    pub session: engine::Session,
    pub path: String,
    pub entries: Vec<engine::Entry>,
    pub(super) metrics: Option<[MetricLabel; 3]>,
    pub follow: bool,
    pub loading: bool,
    file_operation: bool,
    pub files_error: Option<String>,
    pub requested_path: String,
    pub progress: Option<u8>,
    directory: ShellDirectory,
    pub hidden: bool,
    pub disconnected: bool,
    pub status: String,
}
impl Remote {
    pub fn connecting(&self) -> bool {
        !self.connected && !self.disconnected
    }

    pub fn files_busy(&self) -> bool {
        self.connected && (self.loading || self.file_operation)
    }

    pub fn set_follow(&mut self, enabled: bool) {
        self.follow = enabled;
        self.session.send(Command::Follow(enabled));
        if enabled && let Some(path) = self.directory.path.as_ref() {
            self.session.send(Command::List(path.clone()));
        }
    }

    fn observe_directory(&mut self, path: String, sampled: Option<Instant>) -> bool {
        let changed = self.directory.observe(path.clone(), sampled);
        if sampled.is_none()
            && let Some(observed) = self.directory.last_osc
        {
            self.session.observe_cwd(path.clone(), observed);
        }
        if changed && self.follow {
            self.session.send(Command::List(path));
        }
        changed
    }
}
pub fn join(base: &str, name: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), name)
}
fn expand(path: &str) -> PathBuf {
    if let Some(tail) = path.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(tail)
    } else {
        path.into()
    }
}
fn parse_jump(spec: &str) -> Result<(Option<&str>, &str, Option<u16>)> {
    let (user, addr) = spec
        .rsplit_once('@')
        .map_or((None, spec), |(u, a)| (Some(u), a));
    let (host, port) = if let Some(ip) = addr.strip_prefix('[') {
        let (host, rest) = ip.split_once(']').context("跳板 IPv6 地址缺少 ]")?;
        (
            host,
            if rest.is_empty() {
                None
            } else {
                Some(rest.strip_prefix(':').context("跳板端口格式错误")?)
            },
        )
    } else if addr.matches(':').count() == 1 {
        let (h, p) = addr.split_once(':').unwrap();
        (h, Some(p))
    } else {
        (addr, None)
    };
    ensure!(!host.is_empty(), "跳板地址为空");
    let port = port.map(str::parse).transpose()?;
    ensure!(port != Some(0), "无效跳板端口");
    Ok((user, host, port))
}
fn append_route(
    p: &Profile,
    profiles: &[Profile],
    store: &Store,
    stack: &mut Vec<String>,
    targets: &mut Vec<Target>,
) -> Result<()> {
    ensure!(stack.len() < 32 && targets.len() < 32, "跳板链过长");
    ensure!(!stack.contains(&p.name), "跳板循环引用 {}", p.name);
    stack.push(p.name.clone());
    if let Some(jumps) = p.jump.as_deref().filter(|j| !j.is_empty() && *j != "none") {
        for j in jumps.split(',') {
            let (user, name, port) = parse_jump(j.trim())?;
            let mut hop = profiles
                .iter()
                .find(|s| s.name == name)
                .cloned()
                .unwrap_or_else(|| Profile {
                    name: name.into(),
                    host: name.into(),
                    ..Default::default()
                });
            if let Some(u) = user {
                hop.user = u.into()
            }
            if let Some(n) = port {
                hop.port = n
            }
            append_route(&hop, profiles, store, stack, targets)?;
        }
    }
    let auth = match &p.auth {
        StoredAuth::Agent => Auth::Agent,
        StoredAuth::Password => Auth::Password(store.secret(&p.name)?.unwrap_or_default()),
        StoredAuth::PrivateKey(k) => Auth::Key {
            path: expand(k),
            passphrase: store.secret(&p.name)?,
        },
    };
    targets.push(Target {
        host: p.host.clone(),
        port: p.port,
        user: p.user.clone(),
        auth,
    });
    stack.pop();
    Ok(())
}
impl Workspace {
    pub fn connect(
        &mut self,
        profile: Profile,
        axis: Option<Axis>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        self.message.clear();
        let store = self.store.clone();
        let profiles = self.profiles.clone();
        let target = profile.clone();
        let (session, events) = engine::start_resolving(
            move || {
                let store = store.context("配置目录不可用")?;
                let mut route = Vec::new();
                append_route(&target, &profiles, &store, &mut Vec::new(), &mut route)?;
                Ok(route)
            },
            80,
            24,
        );
        let writer = session.clone();
        let resizer = session.clone();
        let pane = Pane::open_remote(
            &profile.host,
            move |b| {
                writer.send(Command::Input(b));
            },
            move |x, y| {
                resizer.send(Command::Resize(x, y));
            },
            c,
        );
        let id = pane.entity_id();
        let path_input = c.new(|c| InputState::new(w, c).default_value("."));
        let path_subscription = c.subscribe_in(&path_input, w, move |v, field, event, _, c| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let path = field.read(c).value().to_string();
                if let Some(remote) = v.remote(id).filter(|_| !path.is_empty()) {
                    let path = if path.starts_with('/') {
                        path
                    } else {
                        join(&remote.path, &path)
                    };
                    v.list_path(id, path);
                }
            }
        });
        let title = profile.host.clone();
        self.install(
            pane,
            title,
            Some(Remote {
                path_input,
                _path_subscription: path_subscription,
                connected: false,
                profile,
                session,
                path: ".".into(),
                entries: vec![],
                metrics: None,
                follow: true,
                loading: false,
                file_operation: false,
                files_error: None,
                requested_path: ".".into(),
                progress: None,
                directory: ShellDirectory::default(),
                hidden: false,
                disconnected: false,
                status: "连接中…".into(),
            }),
            axis,
            w,
            c,
        );
        let task = c.spawn_in(w, async move |weak, c| {
            while let Ok(e) = events.recv().await {
                let alive = c
                    .update(|w, c| {
                        weak.update(c, |v, c| {
                            if !v.slots.contains_key(&id) {
                                return false;
                            }
                            v.remote_event(id, e, w, c);
                            true
                        })
                        .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        });
        self.slots.get_mut(&id).unwrap().remote_events = Some(task);
    }
    pub fn remote(&self, id: EntityId) -> Option<&Remote> {
        self.slots.get(&id)?.remote.as_ref()
    }
    fn remote_event(&mut self, id: EntityId, e: Event, w: &mut Window, c: &mut Context<Self>) {
        let focused = self.active() == Some(id);
        let toast = match &e {
            Event::Connected => Some("已连接".to_string()),
            Event::Disconnected(reason) | Event::Done(reason) | Event::Error(reason) => {
                Some(reason.clone())
            }
            _ => None,
        };
        let slot = self.slots.get_mut(&id).unwrap();
        let r = slot.remote.as_mut().unwrap();
        match e {
            Event::Connected => {
                r.connected = true;
                r.status = "已连接".into();
                r.session.send(Command::Monitor(focused));
                r.session.send(Command::List(".".into()));
            }
            Event::Output(bytes) => {
                let path = slot.pane.update(c, |p, c| p.feed(&bytes, c));
                if let Some(path) = path {
                    r.observe_directory(path, None);
                }
                return;
            }
            Event::Cwd { path, sampled } => {
                if !r.observe_directory(path, Some(sampled)) {
                    return;
                }
            }
            Event::Listing(path) => {
                r.requested_path = path;
                r.loading = true;
                r.files_error = None;
            }
            Event::ListError(reason) => {
                r.loading = false;
                r.files_error = Some(reason);
            }
            Event::Disconnected(reason) => {
                slot.pane.update(c, |pane, c| pane.close_transport(c));
                r.loading = false;
                r.file_operation = false;
                r.progress = None;
                r.files_error = Some(reason.clone());
                r.connected = false;
                r.status = reason;
                r.disconnected = true;
                r.entries = Vec::new();
                r.metrics = None;
            }
            Event::Trust {
                host,
                fingerprint,
                reply,
            } => {
                let answer = w.prompt(
                    PromptLevel::Warning,
                    &format!("首次连接 {host}"),
                    Some(&format!("请核对主机指纹\n{fingerprint}")),
                    &["取消", "信任并保存"],
                    c,
                );
                c.spawn(async move |_, _| {
                    let _ = reply.send(answer.await == Ok(1));
                })
                .detach();
            }
            Event::Prompt { label, echo, reply } => {
                let label = format!("{} · {label}", slot.host);
                self.ask(dialogs::Request::Prompt { label, echo, reply }, w, c);
            }
            Event::Files { path, entries } => {
                r.loading = false;
                r.files_error = None;
                if path != r.path || !r.path_input.read(c).focus_handle(c).is_focused(w) {
                    r.path_input
                        .update(c, |field, c| field.set_value(path.clone(), w, c));
                }
                r.path = path;
                r.entries = entries;
            }
            Event::Metrics(metrics) => {
                let labels = metrics.map(metric_labels);
                if labels == r.metrics {
                    return;
                }
                r.metrics = labels;
            }
            Event::FileOperationStarted(label) => {
                r.file_operation = true;
                r.status = label.into();
            }
            Event::Progress(percent) => {
                r.progress = Some(percent);
                r.status = format!("传输 {percent}%");
            }
            Event::Done(message) => {
                r.file_operation = false;
                r.progress = None;
                r.status = message;
                r.session.send(Command::List(r.path.clone()));
            }
            Event::Error(message) => {
                r.file_operation = false;
                r.progress = None;
                r.status = message;
            }
        }
        if let Some(message) = toast.filter(|_| focused) {
            self.toast.update(c, |toast, c| toast.show(message, c));
        }
        c.notify()
    }
    pub fn upload_paths(&self, id: EntityId, base: &str, paths: &[PathBuf]) {
        if let Some(r) = self.remote(id) {
            for local in paths {
                if let Some(name) = local.file_name().and_then(|s| s.to_str()) {
                    r.session.send(Command::Upload {
                        local: local.clone(),
                        remote: join(base, name),
                    });
                }
            }
        }
    }
    pub fn upload(&self, id: EntityId, c: &Context<Self>) {
        let Some(r) = self.remote(id) else { return };
        let base = r.path.clone();
        let rx = c.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("上传".into()),
        });
        c.spawn(async move |v, c| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = v.update(c, |v, _| v.upload_paths(id, &base, &paths));
            }
        })
        .detach();
    }
    pub fn download(&self, id: EntityId, remote: String, name: &str, c: &Context<Self>) {
        if self.remote(id).is_none() {
            return;
        }
        let rx = c.prompt_for_new_path(Path::new(&expand("~/Downloads")), Some(name));
        c.spawn(async move |v, c| {
            if let Ok(Ok(Some(local))) = rx.await {
                let _ = v.update(c, |v, _| {
                    if let Some(r) = v.remote(id) {
                        r.session.send(Command::Download { remote, local });
                    }
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        InputEvent, InputState, Instant, Pane, Profile, Remote, ShellDirectory, Workspace, engine,
    };
    use gpui::{
        AppContext, Context, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
        TestAppContext, VisualTestContext, Window, point, px, size,
    };
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    const FILE: &str = "/work/report.txt";
    const DIRECTORY: &str = "/work/team's files";

    fn files_workspace(
        w: &mut Window,
        c: &mut Context<Workspace>,
        writes: Rc<RefCell<Vec<Vec<u8>>>>,
    ) -> Workspace {
        let mut workspace = Workspace::new(None, w, c);
        workspace.sessions_folded = true;
        let pane = Pane::open_remote(
            "test-host",
            move |bytes| writes.borrow_mut().push(bytes),
            |_, _| {},
            c,
        );
        let path_input = c.new(|c| InputState::new(w, c).default_value("/work"));
        let subscription = c.subscribe_in(&path_input, w, |_, _, _: &InputEvent, _, _| {});
        let (session, _) = engine::start(vec![], 80, 24);
        workspace.install(
            pane,
            "test-host".into(),
            Some(Remote {
                path_input,
                _path_subscription: subscription,
                connected: true,
                profile: Profile {
                    host: "test-host".into(),
                    ..Profile::default()
                },
                session,
                path: "/work".into(),
                entries: [("report.txt", false), ("team's files", true)]
                    .into_iter()
                    .map(|(name, directory)| engine::Entry {
                        name: name.into(),
                        directory,
                        size: 12,
                        mtime: 0,
                    })
                    .collect(),
                metrics: None,
                follow: false,
                loading: false,
                file_operation: false,
                files_error: None,
                requested_path: "/work".into(),
                progress: None,
                directory: ShellDirectory::default(),
                hidden: false,
                disconnected: false,
                status: String::new(),
            }),
            None,
            w,
            c,
        );
        workspace
    }

    #[gpui::test]
    fn reconnect_shortcut_only_replaces_a_disconnected_focused_session(cx: &mut TestAppContext) {
        cx.update(|c| {
            gpui_component::init(c);
            crate::bind_keys(c);
        });
        let mut workspace = None;
        let (_, cx) = cx.add_window_view(|w, c| {
            let view = c.new(|c| files_workspace(w, c, Rc::default()));
            workspace = Some(view.clone());
            crate::Root::new(view, w, c)
        });
        let workspace = workspace.unwrap();
        let active =
            |cx: &mut VisualTestContext| cx.update(|_, c| workspace.read(c).active().unwrap());
        let ssh = active(cx);
        cx.simulate_keystrokes("cmd-r");
        assert_eq!(active(cx), ssh);
        cx.update(|_, c| {
            workspace.update(c, |v, _| {
                v.slots
                    .get_mut(&ssh)
                    .unwrap()
                    .remote
                    .as_mut()
                    .unwrap()
                    .connected = false;
            })
        });
        cx.simulate_keystrokes("cmd-r");
        assert_eq!(active(cx), ssh);
        cx.update(|w, c| {
            workspace.update(c, |v, c| {
                v.remote_event(ssh, engine::Event::Disconnected("连接失败".into()), w, c);
            })
        });
        cx.simulate_keystrokes("cmd-o cmd-r");
        cx.update(|_, c| assert!(workspace.read(c).dialog.is_some()));
        assert_eq!(active(cx), ssh);
        cx.simulate_keystrokes("escape cmd-1");
        let local = active(cx);
        assert_ne!(local, ssh);
        cx.simulate_keystrokes("cmd-r");
        assert_eq!(active(cx), local);
        cx.simulate_keystrokes("cmd-2 cmd-r");
        cx.update(|w, c| {
            let v = workspace.read(c);
            let id = v.active().unwrap();
            assert_ne!(id, ssh);
            assert_eq!(v.tabs.len(), 2);
            assert_eq!(v.slots.len(), 2);
            assert!(!v.slots.contains_key(&ssh));
            assert_eq!(v.remote(id).unwrap().profile.host, "test-host");
            assert!(v.slots[&id].pane.read(c).focus.is_focused(w));
        });
    }

    fn right_click(cx: &mut VisualTestContext, row: &'static str) -> Point<Pixels> {
        let bounds = cx.debug_bounds(row).expect("可见的 Files 行");
        let position = point(bounds.right() - px(4.), bounds.center().y);
        cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::none());
        position
    }

    fn click_menu(cx: &mut VisualTestContext, label: &'static str) {
        let position = cx.debug_bounds(label).expect(label).center();
        cx.simulate_click(position, Modifiers::none());
    }

    #[gpui::test]
    fn files_file_context_menu(cx: &mut TestAppContext) {
        check_file_context_menu(cx);
    }

    fn check_file_context_menu(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (workspace, cx) = cx.add_window_view(|w, c| files_workspace(w, c, Rc::default()));
        cx.simulate_resize(size(px(370.), px(400.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("entry//work/report.txt").is_some());
        assert!(cx.debug_bounds("删除远端项目").is_none());
        assert!(cx.debug_bounds("下载文件").is_none());

        let anchor = right_click(cx, "entry//work/report.txt");
        let menu = cx.debug_bounds("files-context-menu").expect("文件右键菜单");
        assert!(menu.right() <= px(370.) && menu.bottom() <= px(400.));
        assert!(menu.contains(&anchor));
        assert!(cx.debug_bounds("打开目录").is_none());
        click_menu(cx, "复制远端路径");
        assert_eq!(
            cx.cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(FILE)
        );
        assert!(cx.update(|_, c| workspace.read(c).file_menu.is_none()));

        right_click(cx, "entry//work/report.txt");
        click_menu(cx, "下载到本地...");
        assert!(cx.cx.did_prompt_for_new_path());
        cx.cx.simulate_new_path_selection(|_| None);

        right_click(cx, "entry//work/report.txt");
        click_menu(cx, "删除文件...");
        assert_eq!(
            cx.cx.pending_prompt(),
            Some(("删除远端项目？".into(), FILE.into()))
        );
        cx.cx.simulate_prompt_answer("取消");
    }

    #[gpui::test]
    fn files_directory_context_menu(cx: &mut TestAppContext) {
        check_directory_context_menu(cx);
    }

    fn check_directory_context_menu(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let writes = Rc::new(RefCell::new(Vec::new()));
        let (workspace, cx) = cx.add_window_view(|w, c| files_workspace(w, c, writes.clone()));
        cx.simulate_resize(size(px(370.), px(400.)));
        cx.run_until_parked();
        right_click(cx, "entry//work/team's files");
        assert!(cx.debug_bounds("打开目录").is_some());
        assert!(cx.debug_bounds("下载到本地...").is_none());
        cx.simulate_keystrokes("escape");
        assert!(cx.update(|_, c| workspace.read(c).file_menu.is_none()));

        right_click(cx, "entry//work/team's files");
        cx.simulate_click(point(px(10.), px(385.)), Modifiers::none());
        assert!(cx.update(|_, c| workspace.read(c).file_menu.is_none()));

        right_click(cx, "entry//work/team's files");
        click_menu(cx, "复制远端路径");
        assert_eq!(
            cx.cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(DIRECTORY)
        );

        right_click(cx, "entry//work/team's files");
        click_menu(cx, "在终端贴入 cd");
        assert_eq!(
            writes.borrow().as_slice(),
            &[b"cd '/work/team'\\''s files'".to_vec()]
        );

        right_click(cx, "entry//work/team's files");
        click_menu(cx, "删除目录...");
        assert_eq!(
            cx.cx.pending_prompt(),
            Some(("删除远端项目？".into(), DIRECTORY.into()))
        );
        cx.cx.simulate_prompt_answer("取消");
    }

    #[gpui::test]
    fn files_double_click_downloads(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (_, cx) = cx.add_window_view(|w, c| files_workspace(w, c, Rc::default()));
        let position = cx.debug_bounds("entry//work/report.txt").unwrap().center();
        cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            click_count: 2,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count: 2,
            ..Default::default()
        });
        assert!(cx.cx.did_prompt_for_new_path());
        cx.cx.simulate_new_path_selection(|_| None);
    }

    #[gpui::test]
    fn idle_remote_events_notify_only_when_the_display_changes(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let notifications = Rc::new(Cell::new(0));
        let (workspace, cx) = cx.add_window_view(|w, c| {
            let count = notifications.clone();
            c.observe_self(move |_, _| count.set(count.get() + 1))
                .detach();
            files_workspace(w, c, Rc::default())
        });
        let mut send = |event| {
            let before = notifications.get();
            cx.update(|w, cx| {
                workspace.update(cx, |v, c| {
                    v.remote_event(v.active().unwrap(), event, w, c);
                });
            });
            notifications.get() - before
        };
        let cwd = || engine::Event::Cwd {
            path: "/work".into(),
            sampled: Instant::now(),
        };
        let metrics = |cpu, mem_used, disk_total| {
            engine::Event::Metrics(Some(engine::Metrics {
                cpu,
                mem_used,
                mem_total: 8 * 1024 * 1024 * 1024,
                disk: 40.,
                disk_total,
            }))
        };

        assert_eq!(send(cwd()), 1);
        assert_eq!(send(cwd()), 0);
        let mem_used = 2 * 1024 * 1024 * 1024;
        assert_eq!(send(metrics(79.9, mem_used, 100)), 1);
        assert_eq!(send(metrics(80.0, mem_used + 1, 200)), 0);
        assert_eq!(send(metrics(80.1, mem_used + 1, 200)), 1);
        assert_eq!(send(engine::Event::Metrics(None)), 1);
        assert_eq!(send(engine::Event::Metrics(None)), 0);
    }

    #[test]
    fn newer_osc_wins_over_inflight_probe_and_later_probe_can_follow_again() {
        let mut directory = ShellDirectory::default();
        let old = Instant::now();
        assert!(directory.observe("/osc".into(), None));
        assert!(!directory.observe("/old".into(), Some(old)));
        let later = directory.last_osc.unwrap() + std::time::Duration::from_secs(3);
        assert!(directory.observe("/next".into(), Some(later)));
        assert!(!directory.observe("/next".into(), Some(later)));
    }
}
