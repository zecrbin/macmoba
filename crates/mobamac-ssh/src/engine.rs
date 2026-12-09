//! One SSH transport per pane. Terminal I/O, filesystem work and monitoring run independently.
use super::{Connection, HostVerifier, transfer::Transfer, trust::Verifier};
pub use super::{metrics::Metrics, transfer::Entry};
use anyhow::{Context, Result, bail, ensure};
use async_channel::{Receiver, Sender};
use russh::{Channel, ChannelMsg, client, keys};
use std::{
    path::PathBuf,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, oneshot, watch},
};

#[derive(Clone)]
pub enum Auth {
    Agent,
    Key {
        path: PathBuf,
        passphrase: Option<String>,
    },
    Password(String),
    Interactive,
}
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
}
pub enum Command {
    Input(Vec<u8>),
    Resize(u16, u16),
    Monitor(bool),
    Follow(bool),
    List(String),
    Mkdir(String),
    Delete { path: String, directory: bool },
    Upload { local: PathBuf, remote: String },
    Download { remote: String, local: PathBuf },
}
pub enum Event {
    Connected,
    Output(Vec<u8>),
    Cwd {
        path: String,
        sampled: std::time::Instant,
    },
    Listing(String),
    ListError(String),
    Disconnected(String),
    Trust {
        host: String,
        fingerprint: String,
        reply: oneshot::Sender<bool>,
    },
    Prompt {
        label: String,
        echo: bool,
        reply: oneshot::Sender<String>,
    },
    Files {
        path: String,
        entries: Vec<Entry>,
    },
    Metrics(Option<Metrics>),
    FileOperationStarted(&'static str),
    Progress(u8),
    Done(String),
    Error(String),
}
#[derive(Clone)]
pub struct Session {
    commands: mpsc::UnboundedSender<Command>,
    shell_cwd: watch::Sender<Option<super::cwd::Observation>>,
    _lifetime: Arc<Lifetime>,
}
struct Lifetime(tokio::task::AbortHandle);
impl Drop for Lifetime {
    fn drop(&mut self) {
        self.0.abort();
    }
}
impl Session {
    pub fn send(&self, cmd: Command) {
        let _ = self.commands.send(cmd);
    }

    pub fn observe_cwd(&self, path: String, observed: std::time::Instant) {
        self.shell_cwd.send_replace(Some((path, observed)));
    }
}
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("mobamac-ssh")
        .enable_all()
        .build()
        .expect("SSH runtime")
});
pub fn start(route: Vec<Target>, cols: u16, rows: u16) -> (Session, Receiver<Event>) {
    start_resolving(move || Ok(route), cols, rows)
}

/// Resolve jump aliases and read local credentials away from the calling UI thread.
pub fn start_resolving(
    route: impl FnOnce() -> Result<Vec<Target>> + Send + 'static,
    cols: u16,
    rows: u16,
) -> (Session, Receiver<Event>) {
    let home = std::env::home_dir();
    launch(
        route,
        cols,
        rows,
        home.map(|p| {
            (
                p.join(".ssh/known_hosts"),
                p.join("Library/Application Support/MobaMac/known_hosts"),
            )
        }),
    )
}

/// Start with explicit user and application trust stores. A missing home directory fails closed.
pub fn start_with_trust_files(
    route: Vec<Target>,
    cols: u16,
    rows: u16,
    files: Option<(PathBuf, PathBuf)>,
) -> (Session, Receiver<Event>) {
    launch(move || Ok(route), cols, rows, files)
}

fn launch(
    resolve: impl FnOnce() -> Result<Vec<Target>> + Send + 'static,
    cols: u16,
    rows: u16,
    files: Option<(PathBuf, PathBuf)>,
) -> (Session, Receiver<Event>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let (events, out) = async_channel::bounded(256);
    let (shell_cwd, shell_cwd_updates) = watch::channel(None);
    let task = RUNTIME.spawn(async move {
        let result = async {
            let route = tokio::task::spawn_blocking(resolve).await??;
            run(route, cols, rows, rx, &events, files, shell_cwd_updates).await
        }
        .await;
        let msg = result
            .err()
            .map(|e| format!("{e:#}"))
            .unwrap_or_else(|| "远端已关闭".into());
        let _ = events.send(Event::Disconnected(msg)).await;
    });
    (
        Session {
            commands: tx,
            shell_cwd,
            _lifetime: Arc::new(Lifetime(task.abort_handle())),
        },
        out,
    )
}

async fn emit(events: &Sender<Event>, msg: Event) -> Result<()> {
    events
        .send(msg)
        .await
        .map_err(|_| anyhow::anyhow!("window closed"))
}
async fn prompt(events: &Sender<Event>, label: String, echo: bool) -> Result<String> {
    let (reply, rx) = oneshot::channel();
    emit(events, Event::Prompt { label, echo, reply }).await?;
    Ok(rx.await?)
}
async fn login(
    handle: &mut client::Handle<HostVerifier>,
    step: &Target,
    events: &Sender<Event>,
) -> Result<()> {
    let user = step.user.as_str();
    let success = match &step.auth {
        Auth::Agent => {
            let mut ok = false;
            if let Ok(mut agent) = keys::agent::client::AgentClient::connect_env().await {
                for ident in agent.request_identities().await? {
                    let key = ident.public_key();
                    let hash = if key.algorithm().is_rsa() {
                        handle.best_supported_rsa_hash().await?.flatten()
                    } else {
                        None
                    };
                    if let keys::agent::AgentIdentity::PublicKey { key, .. } = ident
                        && handle
                            .authenticate_publickey_with(user, key, hash, &mut agent)
                            .await
                            .is_ok_and(|r| r.success())
                    {
                        ok = true;
                        break;
                    }
                }
            }
            ok
        }
        Auth::Key { path, passphrase } => {
            let path = match path.strip_prefix("~") {
                Ok(suffix) => std::env::home_dir().context("missing home")?.join(suffix),
                Err(_) => path.clone(),
            };
            let read_key = |path: PathBuf, phrase: Option<String>| {
                tokio::task::spawn_blocking(move || keys::load_secret_key(path, phrase.as_deref()))
            };
            let key = match read_key(path.clone(), passphrase.clone()).await? {
                Err(keys::Error::KeyIsEncrypted) if passphrase.is_none() => {
                    let phrase =
                        prompt(events, format!("私钥口令 {}", path.display()), false).await?;
                    read_key(path, Some(phrase)).await??
                }
                result => result?,
            };
            let hash = if key.algorithm().is_rsa() {
                handle.best_supported_rsa_hash().await?.flatten()
            } else {
                None
            };
            handle
                .authenticate_publickey(user, keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await?
                .success()
        }
        Auth::Password(pw) => {
            let pw = if pw.is_empty() {
                prompt(events, format!("{}@{} 密码", user, step.host), false).await?
            } else {
                pw.clone()
            };
            handle.authenticate_password(user, pw).await?.success()
        }
        Auth::Interactive => false,
    };
    if success {
        return Ok(());
    }
    use client::KeyboardInteractiveAuthResponse::*;
    let mut response = handle
        .authenticate_keyboard_interactive_start(user, None)
        .await?;
    loop {
        match response {
            Success => return Ok(()),
            Failure { .. } => bail!("认证失败 {}@{}", user, step.host),
            InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                let mut answers = Vec::new();
                for p in prompts {
                    answers.push(
                        prompt(
                            events,
                            format!(
                                "{}@{} {} {} {}",
                                user, step.host, name, instructions, p.prompt
                            ),
                            p.echo,
                        )
                        .await?,
                    );
                }
                response = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await?;
            }
        }
    }
}
async fn connect(
    route: Vec<Target>,
    events: &Sender<Event>,
    files: (PathBuf, PathBuf),
) -> Result<Connection> {
    let config = Arc::new(client::Config {
        preferred: russh::Preferred {
            host_key_certificates: russh::Preferred::DEFAULT.key.clone(),
            ..Default::default()
        },
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        ..Default::default()
    });
    let mut target: Option<client::Handle<HostVerifier>> = None;
    let mut bastions = vec![];
    for step in route {
        let verifier = HostVerifier::Known(Verifier {
            host: step.host.clone(),
            port: step.port,
            events: events.clone(),
            files: files.clone(),
        });
        let mut handle = if let Some(previous) = target.take() {
            let ch = previous
                .channel_open_direct_tcpip(step.host.as_str(), step.port as u32, "127.0.0.1", 0)
                .await?;
            bastions.push(previous);
            client::connect_stream(config.clone(), ch.into_stream(), verifier).await?
        } else {
            client::connect(config.clone(), (step.host.as_str(), step.port), verifier).await?
        };
        login(&mut handle, &step, events).await?;
        target = Some(handle);
    }
    Ok(Connection {
        target: target.context("empty SSH route")?,
        _bastions: bastions,
    })
}
async fn acknowledgement(ch: &mut Channel<client::Msg>, events: &Sender<Event>) -> Result<()> {
    loop {
        match ch.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            None | Some(ChannelMsg::Failure | ChannelMsg::Close | ChannelMsg::Eof) => {
                bail!("服务器拒绝打开交互终端")
            }
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                emit(events, Event::Output(data.to_vec())).await?
            }
            _ => (),
        }
    }
}
async fn run(
    route: Vec<Target>,
    cols: u16,
    rows: u16,
    mut rx: mpsc::UnboundedReceiver<Command>,
    events: &Sender<Event>,
    files: Option<(PathBuf, PathBuf)>,
    shell_cwd: watch::Receiver<Option<super::cwd::Observation>>,
) -> Result<()> {
    let connection = Arc::new(connect(route, events, files.context("missing home")?).await?);
    let mut ch = connection.channel().await?;
    ch.request_pty(true, "xterm-256color", cols as u32, rows as u32, 0, 0, &[])
        .await?;
    acknowledgement(&mut ch, events).await?;
    ch.request_shell(true).await?;
    acknowledgement(&mut ch, events).await?;
    emit(events, Event::Connected).await?;
    let (files, requests) = mpsc::unbounded_channel();
    let (enabled, updates) = watch::channel(false);
    let mut workers = tokio::task::JoinSet::new();
    workers.spawn(files_worker(connection.clone(), requests, events.clone()));
    let (schedule, deadlines) = watch::channel(None);
    let mut active = false;
    let mut follow = true;
    workers.spawn(super::cwd::monitor(
        connection.clone(),
        deadlines,
        shell_cwd,
        events.clone(),
    ));
    workers.spawn(monitor(connection, updates, events.clone()));
    loop {
        tokio::select! {
            cmd=rx.recv()=>match cmd{
                None=>break,
                Some(Command::Input(data)) => {
                    ch.data(&data[..]).await?;
                    if active && follow && matches!(data.as_slice(), b"\r" | b"\n") {
                        schedule.send_replace(Some(tokio::time::Instant::now() + Duration::from_millis(350)));
                    }
                }
                Some(Command::Resize(w,h))=>ch.window_change(w as u32,h as u32,0,0).await?,
                Some(Command::Monitor(on)) => {
                    if active != on {
                        active = on;
                        enabled.send_replace(on);
                        schedule.send_replace((active && follow).then(tokio::time::Instant::now));
                    }
                }
                Some(Command::Follow(on)) => {
                    follow = on;
                    schedule.send_replace((active && follow).then(tokio::time::Instant::now));
                }
                Some(cmd)=>files.send(cmd).map_err(|_|anyhow::anyhow!("SFTP stopped"))?,
            },
            msg=ch.wait()=>match msg{
                None|Some(ChannelMsg::Close|ChannelMsg::Eof)=>break,
                Some(ChannelMsg::Data{data}|ChannelMsg::ExtendedData{data,..})=>emit(events,Event::Output(data.to_vec())).await?,
                _=>()
            }
        }
    }
    Ok(())
}
async fn monitor(conn: Arc<Connection>, mut enabled: watch::Receiver<bool>, events: Sender<Event>) {
    loop {
        if enabled.wait_for(|v| *v).await.is_err() {
            return;
        }
        let mut prev = None;
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _=enabled.changed()=>break,
                _=tick.tick()=>{
                    let value=tokio::time::timeout(Duration::from_secs(5),super::metrics::sample(&conn,&mut prev)).await.ok().and_then(Result::ok).flatten();
                    if emit(&events,Event::Metrics(value)).await.is_err(){return}
                }
            }
        }
    }
}
async fn files_worker(
    conn: Arc<Connection>,
    mut requests: mpsc::UnboundedReceiver<Command>,
    events: Sender<Event>,
) {
    let mut transfer = None;
    while let Some(cmd) = requests.recv().await {
        let listing = matches!(cmd, Command::List(_));
        let started = match &cmd {
            Command::List(path) => Event::Listing(path.clone()),
            Command::Mkdir(_) => Event::FileOperationStarted("创建目录中…"),
            Command::Delete { .. } => Event::FileOperationStarted("删除中…"),
            Command::Upload { .. } => Event::FileOperationStarted("上传中…"),
            Command::Download { .. } => Event::FileOperationStarted("下载中…"),
            _ => continue,
        };
        if emit(&events, started).await.is_err() {
            return;
        }
        let result = match transfer.take() {
            Some(sftp) => Ok(sftp),
            None => conn.sftp().await,
        };
        let result = match result {
            Ok(sftp) => {
                let result = file_command(&sftp, cmd, &events).await;
                if result.is_ok() {
                    transfer = Some(sftp);
                }
                result
            }
            Err(err) => Err(err),
        };
        if let Err(e) = result {
            let message = format!("{e:#}");
            let event = if listing {
                Event::ListError(message)
            } else {
                Event::Error(message)
            };
            if emit(&events, event).await.is_err() {
                return;
            }
        }
    }
}
async fn file_command(sftp: &Transfer, cmd: Command, events: &Sender<Event>) -> Result<()> {
    let mut last = None;
    let mut progress = |done: u64, total: u64| {
        let percent = (done.saturating_mul(100) / total.max(1)).min(99) as u8;
        if last != Some(percent) && events.try_send(Event::Progress(percent)).is_ok() {
            last = Some(percent)
        }
    };
    let msg = match cmd {
        Command::List(path) => {
            let (path, entries) = sftp.list(&path).await?;
            Event::Files { path, entries }
        }
        Command::Mkdir(path) => {
            sftp.mkdir(&path).await?;
            Event::Done(format!("已创建 {path}"))
        }
        Command::Delete { path, directory } => {
            sftp.delete(&path, directory).await?;
            Event::Done(format!("已删除 {path}"))
        }
        Command::Upload { local, remote } => {
            let file = tokio::fs::File::open(local).await?;
            let meta = file.metadata().await?;
            ensure!(meta.is_file(), "请选择文件上传");
            sftp.upload_progress(remote.as_bytes(), file, |done| progress(done, meta.len()))
                .await?;
            emit(events, Event::Progress(100)).await?;
            Event::Done(format!("已上传 {remote}"))
        }
        Command::Download { remote, local } => {
            let tmp =
                tempfile::NamedTempFile::new_in(local.parent().context("invalid download path")?)?;
            let (file, path) = tmp.into_parts();
            let file = tokio::fs::File::from_std(file);
            sftp.download_progress(remote.as_bytes(), file, progress)
                .await?;
            path.persist(&local)?;
            emit(events, Event::Progress(100)).await?;
            Event::Done(format!("已下载 {}", local.display()))
        }
        _ => bail!("unexpected file request"),
    };
    emit(events, msg).await
}
