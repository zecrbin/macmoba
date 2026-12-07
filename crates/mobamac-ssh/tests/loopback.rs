//! An isolated three-server SSH route ending at the installed OpenSSH SFTP subsystem.
use anyhow::{Context, Result, ensure};
use mobamac_ssh::{Authentication, Connection, Hop};
use russh::{
    Channel, ChannelId,
    keys::{Algorithm, PrivateKey},
    server::{self, Auth, ChannelOpenHandle, Msg, Session},
};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io,
    net::{TcpListener, TcpStream},
    process::Command,
};

struct Endpoint {
    fallback_attempt: Option<usize>,
    agent_key: Option<russh::keys::PublicKey>,
    allowed_forward: Option<u16>,
    channel: Option<Channel<Msg>>,
    directory: PathBuf,
}

impl server::Handler for Endpoint {
    type Error = anyhow::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth> {
        Ok(if user == "local-test" && password == "loopback" {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth> {
        ensure!(user == "local-test");
        Ok(match response {
            None => Auth::Partial {
                name: "login".into(),
                instructions: "".into(),
                prompts: vec![("OTP".into(), false)].into(),
            },
            Some(mut values) => {
                if values.next().as_deref() == Some(b"123456") {
                    Auth::Accept
                } else {
                    Auth::reject()
                }
            }
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth> {
        Ok(
            if user == "local-test" && self.agent_key.as_ref() == Some(key.public_key) {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        ch: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<()> {
        ensure!(
            host == "127.0.0.1" && Some(port) == self.allowed_forward.map(u32::from),
            "unexpected test destination"
        );
        let mut next = TcpStream::connect((host, port as u16)).await?;
        reply.accept().await;
        tokio::spawn(async move { io::copy_bidirectional(&mut ch.into_stream(), &mut next).await });
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        ch: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<()> {
        self.channel = Some(ch);
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        id: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<()> {
        ensure!(term == "xterm-256color" && cols > 0 && rows > 0);
        session.channel_success(id)?;
        Ok(())
    }
    async fn shell_request(&mut self, id: ChannelId, session: &mut Session) -> Result<()> {
        session.channel_success(id)?;
        Ok(())
    }
    async fn window_change_request(
        &mut self,
        id: ChannelId,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        session: &mut Session,
    ) -> Result<()> {
        session.data(id, format!("resize {cols}x{rows}").into_bytes())?;
        Ok(())
    }
    async fn data(&mut self, id: ChannelId, data: &[u8], session: &mut Session) -> Result<()> {
        if data == b"ping" {
            session.data(id, b"pong".to_vec())?;
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<()> {
        ensure!(name == "sftp" && self.allowed_forward.is_none());
        if self.fallback_attempt.is_some() {
            return Ok(session.channel_failure(id)?);
        }
        self.start_sftp(id, session)
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<()> {
        let Some(attempt) = self.fallback_attempt.as_mut() else {
            return Ok(session.channel_failure(id)?);
        };
        let commands: [&[u8]; 3] = [
            b"/usr/lib/openssh/sftp-server",
            b"/usr/libexec/sftp-server",
            b"sftp-server",
        ];
        ensure!(
            Some(&command) == commands.get(*attempt),
            "unexpected fallback order"
        );
        *attempt += 1;
        if *attempt == 1 {
            return Ok(session.channel_failure(id)?);
        }
        if *attempt == 2 {
            // SSH accepted the exec request but the shell could not find the binary.
            session.channel_success(id)?;
            session.exit_status_request(id, 127)?;
            session.eof(id)?;
            return Ok(session.close(id)?);
        }
        self.start_sftp(id, session)
    }
}

impl Endpoint {
    fn start_sftp(&mut self, id: ChannelId, session: &mut Session) -> Result<()> {
        let executable = ["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"]
            .into_iter()
            .find(|p| Path::new(p).is_file())
            .context("install OpenSSH sftp-server to run the loopback test")?;
        let mut process = Command::new(executable)
            .current_dir(&self.directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut subsystem = io::join(
            process.stdout.take().unwrap(),
            process.stdin.take().unwrap(),
        );
        let mut channel = self
            .channel
            .take()
            .context("session channel")?
            .into_stream();
        session.extended_data(id, 1, b"starting subsystem".to_vec())?;
        session.channel_success(id)?;
        tokio::spawn(async move {
            let _ = io::copy_bidirectional(&mut channel, &mut subsystem).await;
            drop(subsystem);
            let _ = process.wait().await;
        });
        Ok(())
    }
}

async fn endpoint(
    next: Option<u16>,
    directory: &Path,
    agent_key: Option<russh::keys::PublicKey>,
) -> Result<Hop> {
    endpoint_with_sftp_mode(next, directory, agent_key, None).await
}

async fn endpoint_with_sftp_mode(
    next: Option<u16>,
    directory: &Path,
    agent_key: Option<russh::keys::PublicKey>,
    fallback_attempt: Option<usize>,
) -> Result<Hop> {
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    let host_key = key.public_key().clone();
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let handler = Endpoint {
        fallback_attempt,
        agent_key,
        allowed_forward: next,
        directory: directory.to_owned(),
        channel: None,
    };
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await?;
        server::run_stream(config, socket, handler).await?.await
    });
    Ok(Hop {
        host: "127.0.0.1".into(),
        port,
        user: "local-test".into(),
        auth: Authentication::Password("loopback".into()),
        host_key,
    })
}

#[tokio::test]
async fn refused_subsystem_falls_back_to_working_exec() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let hop = endpoint_with_sftp_mode(None, dir.path(), None, Some(0)).await?;
    let conn = Connection::connect(&[hop]).await?;
    let transfer = conn.sftp().await?;
    transfer.mkdir("via-exec").await?;
    assert!(dir.path().join("via-exec").is_dir());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_bastions_sftp_roundtrip() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(90), async {
        let dir = tempfile::tempdir()?;
        let target = endpoint(None, dir.path(), None).await?;
        let mut second = endpoint(Some(target.port), dir.path(), None).await?;
        second.auth = Authentication::KeyboardInteractive(Box::new(|challenge| Box::pin(async move {
            ensure!(challenge.prompts.len() == 1 && challenge.prompts[0].prompt == "OTP" && !challenge.prompts[0].echo);
            Ok(vec!["123456".into()])
        })));
        let first = endpoint(Some(second.port), dir.path(), None).await?;
        let ssh = Connection::connect(&[first, second, target]).await?;
        let sftp = ssh.sftp().await?;
        let bytes: Vec<u8> = (0..4*1024*1024+17).map(|i: usize| ((i ^ (i >> 14) ^ (i >> 7)) & 255) as u8).collect();
        let path = b"sample.bin";
        let start = Instant::now();
        sftp.upload(path, &bytes[..]).await?;
        let up = start.elapsed();
        let (_, entries) = sftp.list(".").await?;
        assert!(entries.iter().any(|entry| entry.name == "sample.bin" && !entry.directory && entry.size == bytes.len() as u64));
        let start = Instant::now();
        let mut downloaded = Vec::new();
        sftp.download(path, &mut downloaded).await?;
        let down = start.elapsed();
        let digest = Sha256::digest(&bytes);
        assert_eq!(Sha256::digest(downloaded), digest);
        let mib = bytes.len() as f64 / 1048576.;
        eprintln!("SFTP {} bytes, 32 KiB x 16, 2 bastions: upload {:.2} MiB/s, download {:.2} MiB/s, SHA256 {digest:x}", bytes.len(), mib/up.as_secs_f64(), mib/down.as_secs_f64());
        // SFTP v3 rename protects an existing destination and removes the failed staging upload.
        assert!(sftp.upload(path, &b"replacement"[..]).await.is_err());
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        assert_eq!(std::fs::read(dir.path().join("sample.bin"))?, bytes);
        Ok(())
    }).await?
}

#[tokio::test]
async fn wrong_host_key_rejected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut hop = endpoint(None, dir.path(), None).await?;
    hop.host_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?
        .public_key()
        .clone();
    assert!(Connection::connect(&[hop]).await.is_err());
    Ok(())
}

#[tokio::test]
async fn isolated_agent_signature() -> Result<()> {
    use russh::keys::agent::client::AgentClient;
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("agent.sock");
    let mut process = Command::new("ssh-agent")
        .args(["-D", "-a"])
        .arg(&socket)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut agent = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(client) = AgentClient::connect_uds(&socket).await {
                break client;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    agent.add_identity(&key, &[]).await?;
    let identity = key.public_key().clone();
    let mut hop = endpoint(None, dir.path(), Some(identity.clone())).await?;
    hop.auth = Authentication::Agent { socket, identity };
    Connection::connect(&[hop]).await?;
    process.kill().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_tofu_password_shell_and_resize() -> Result<()> {
    use mobamac_ssh::engine::{Auth, Command, Event, Target, start_with_trust_files};
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir()?;
        let hop = endpoint(None, dir.path(), None).await?;
        let known = dir.path().join("application");
        let user = dir.path().join("user");
        let (session, rx) = start_with_trust_files(
            vec![Target {
                host: hop.host,
                user: hop.user,
                port: hop.port,
                auth: Auth::Password(String::new()),
            }],
            80,
            24,
            Some((user, known.clone())),
        );
        let mut echoed = false;
        let mut resized = false;
        while !(echoed && resized) {
            match rx.recv().await? {
                Event::Trust {
                    fingerprint, reply, ..
                } => {
                    assert_eq!(
                        fingerprint,
                        hop.host_key
                            .fingerprint(russh::keys::HashAlg::Sha256)
                            .to_string()
                    );
                    reply.send(true).unwrap();
                }
                Event::Prompt { echo, reply, .. } => {
                    assert!(!echo);
                    reply.send("loopback".into()).unwrap();
                }
                Event::Connected => {
                    session.send(Command::Input(b"ping".to_vec()));
                    session.send(Command::Resize(91, 42));
                }
                Event::Output(data) => {
                    echoed |= data == b"pong";
                    resized |= data == b"resize 91x42";
                }
                Event::Disconnected(msg) | Event::Error(msg) => anyhow::bail!("{msg}"),
                _ => (),
            }
        }
        let saved = std::fs::read_to_string(known)?;
        assert!(saved.contains(&format!("[127.0.0.1]:{}", hop.port)));
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_host_is_blocked_before_prompt() -> Result<()> {
    use mobamac_ssh::engine::{Auth, Event, Target, start_with_trust_files};
    let dir = tempfile::tempdir()?;
    let hop = endpoint(None, dir.path(), None).await?;
    let known = dir.path().join("app");
    let other = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    std::fs::write(
        &known,
        format!(
            "[127.0.0.1]:{} {}\n",
            hop.port,
            other.public_key().to_openssh()?
        ),
    )?;
    let (_session, rx) = start_with_trust_files(
        vec![Target {
            host: hop.host,
            user: hop.user,
            port: hop.port,
            auth: Auth::Interactive,
        }],
        80,
        24,
        Some((dir.path().join("user"), known)),
    );
    let event = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await??;
    assert!(matches!(event,Event::Disconnected(msg) if msg.contains("指纹已变更")));
    Ok(())
}
