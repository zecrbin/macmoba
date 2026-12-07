use super::*;
use anyhow::{Context as _, Result, ensure};
use engine::{Auth, Command, Event, Target};
use gpui_component::input::{InputEvent, InputState};
use mobamac_store::Auth as StoredAuth;
use std::path::{Path, PathBuf};

use std::time::Instant;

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

pub struct Remote {
    pub path_input: Entity<InputState>,
    _path_subscription: Subscription,
    pub connected: bool,
    pub profile: Profile,
    pub session: engine::Session,
    pub path: String,
    pub entries: Vec<engine::Entry>,
    pub metrics: Option<engine::Metrics>,
    pub follow: bool,
    pub loading: bool,
    pub files_error: Option<String>,
    pub requested_path: String,
    pub progress: Option<u8>,
    directory: ShellDirectory,
    pub hidden: bool,
    pub disconnected: bool,
    pub status: String,
}
impl Remote {
    pub fn set_follow(&mut self, enabled: bool) {
        self.follow = enabled;
        self.session.send(Command::Follow(enabled));
        if enabled && let Some(path) = self.directory.path.as_ref() {
            self.session.send(Command::List(path.clone()));
        }
    }

    fn observe_directory(&mut self, path: String, sampled: Option<Instant>) {
        if self.directory.observe(path.clone(), sampled) && self.follow {
            self.session.send(Command::List(path));
        }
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
                loading: true,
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
        c.spawn_in(w, async move |weak, c| {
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
        })
        .detach();
    }
    pub fn remote(&self, id: EntityId) -> Option<&Remote> {
        self.slots.get(&id)?.remote.as_ref()
    }
    fn remote_event(&mut self, id: EntityId, e: Event, w: &mut Window, c: &mut Context<Self>) {
        let focused = self.active() == Some(id);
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
            Event::Cwd { path, sampled } => r.observe_directory(path, Some(sampled)),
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
                r.loading = false;
                r.progress = None;
                r.files_error = Some(reason.clone());
                r.connected = false;
                r.status = reason;
                r.disconnected = true;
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
            Event::Metrics(metrics) => r.metrics = metrics,
            Event::Progress(percent) => {
                r.progress = Some(percent);
                r.status = format!("传输 {percent}%");
            }
            Event::Done(message) => {
                r.progress = None;
                r.status = message;
                r.session.send(Command::List(r.path.clone()));
            }
            Event::Error(message) => {
                r.progress = None;
                r.status = message;
            }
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
    pub fn download(&self, id: EntityId, name: String, c: &Context<Self>) {
        let Some(r) = self.remote(id) else { return };
        let remote = join(&r.path, &name);
        let rx = c.prompt_for_new_path(Path::new(&expand("~/Downloads")), Some(&name));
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
    use super::{Instant, ShellDirectory};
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
