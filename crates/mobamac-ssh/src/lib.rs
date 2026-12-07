//! Asynchronous SSH route with a separately authenticated transport for each hop.
mod cwd;
pub mod engine;
mod metrics;
pub mod transfer;
mod trust;

use anyhow::{Context, Result, ensure};
use futures::{Stream, StreamExt, stream};
use russh::{Channel, ChannelMsg, client, keys::PublicKey};
use std::sync::Arc;
use transfer::Transfer;

pub struct Challenge {
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<client::Prompt>,
}

pub type PromptHandler = Box<
    dyn Fn(Challenge) -> futures::future::BoxFuture<'static, Result<Vec<String>>> + Send + Sync,
>;

pub enum Authentication {
    Password(String),
    KeyboardInteractive(PromptHandler),
    Agent {
        socket: std::path::PathBuf,
        identity: PublicKey,
    },
}

pub struct Hop {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Authentication,
    pub host_key: PublicKey,
}

enum HostVerifier {
    Pinned(PublicKey),
    Known(trust::Verifier),
}
impl client::Handler for HostVerifier {
    type Error = anyhow::Error;
    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        use russh::keys::PublicKeyOrCertificate::*;
        match (self, key) {
            (Self::Known(verifier), Certificate(cert)) => {
                verifier.verify(&key.public_key(), Some(cert)).await
            }
            (Self::Known(verifier), PublicKey { key, .. }) => verifier.verify(key, None).await,
            (Self::Pinned(expected), PublicKey { key, .. }) => {
                Ok(expected.key_data() == key.key_data())
            }
            (Self::Pinned(_), Certificate(_)) => Ok(false),
        }
    }
}

pub struct Connection {
    target: client::Handle<HostVerifier>,
    _bastions: Vec<client::Handle<HostVerifier>>,
}

impl Connection {
    pub async fn connect(route: &[Hop]) -> Result<Self> {
        let (first, rest) = route.split_first().context("SSH route is empty")?;
        let config = Arc::new(client::Config::default());
        let mut target = client::connect(
            config.clone(),
            (first.host.as_str(), first.port),
            HostVerifier::Pinned(first.host_key.clone()),
        )
        .await?;
        authenticate(&mut target, first).await?;
        let mut bastions = Vec::with_capacity(rest.len());
        for hop in rest {
            let channel = target
                .channel_open_direct_tcpip(&*hop.host, u32::from(hop.port), "127.0.0.1", 0)
                .await?;
            bastions.push(target);
            target = client::connect_stream(
                config.clone(),
                channel.into_stream(),
                HostVerifier::Pinned(hop.host_key.clone()),
            )
            .await?;
            authenticate(&mut target, hop).await?;
        }
        Ok(Self {
            target,
            _bastions: bastions,
        })
    }

    pub async fn channel(&self) -> Result<Channel<client::Msg>> {
        Ok(self.target.channel_open_session().await?)
    }

    pub async fn sftp(&self) -> Result<Transfer> {
        let mut channel = self.channel().await?;
        channel.request_subsystem(true, "sftp").await?;
        let refusal = match wait_sftp_reply(&mut channel).await {
            Ok(()) => {
                return Transfer::new(channel.into_stream())
                    .await
                    .context("SFTP 协议初始化失败");
            }
            Err(reason) => reason,
        };
        let _ = channel.close().await;
        let mut errors = vec![format!("SFTP 子系统：{refusal:#}")];
        for executable in [
            "/usr/lib/openssh/sftp-server",
            "/usr/libexec/sftp-server",
            "sftp-server",
        ] {
            match self.exec_sftp(executable).await {
                Ok(transfer) => return Ok(transfer),
                Err(error) => errors.push(format!("{executable}：{error:#}")),
            }
        }
        anyhow::bail!("{}", errors.join("；"))
    }

    async fn exec_sftp(&self, executable: &str) -> Result<Transfer> {
        let mut channel = self.channel().await?;
        channel.exec(true, executable).await?;
        if let Err(error) = wait_sftp_reply(&mut channel).await {
            let _ = channel.close().await;
            return Err(error);
        }
        Transfer::new(channel.into_stream())
            .await
            .context("未能建立 SFTP 协议连接")
    }
}

async fn wait_sftp_reply(channel: &mut Channel<client::Msg>) -> Result<()> {
    let messages = stream::unfold(channel, async |channel| {
        channel.wait().await.map(|msg| (msg, channel))
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        sftp_acknowledgement(messages),
    )
    .await
    .context("等待服务器确认超时")?
}

async fn sftp_acknowledgement(messages: impl Stream<Item = ChannelMsg>) -> Result<()> {
    futures::pin_mut!(messages);
    while let Some(message) = messages.next().await {
        match message {
            ChannelMsg::Success => return Ok(()),
            ChannelMsg::Failure => anyhow::bail!("服务器拒绝请求"),
            ChannelMsg::Eof | ChannelMsg::Close => anyhow::bail!("服务器在确认前关闭通道"),
            _ => continue,
        }
    }
    anyhow::bail!("未收到服务器确认，通道已结束")
}

#[cfg(test)]
mod sftp_tests {
    use super::*;

    #[tokio::test]
    async fn window_adjusted_before_success_accepts_sftp() {
        let messages = [
            ChannelMsg::WindowAdjusted { new_size: 32768 },
            ChannelMsg::Success,
        ];
        sftp_acknowledgement(stream::iter(messages)).await.unwrap();
    }
}

async fn authenticate(session: &mut client::Handle<HostVerifier>, hop: &Hop) -> Result<()> {
    let user = hop.user.as_str();
    let success = match &hop.auth {
        Authentication::Password(password) => session
            .authenticate_password(user, &**password)
            .await?
            .success(),
        Authentication::KeyboardInteractive(respond) => {
            use client::KeyboardInteractiveAuthResponse::*;
            let mut reply = session
                .authenticate_keyboard_interactive_start(user, None)
                .await?;
            loop {
                match reply {
                    Success => break true,
                    Failure { .. } => break false,
                    InfoRequest {
                        name,
                        instructions,
                        prompts,
                    } => {
                        let count = prompts.len();
                        let answers = respond(Challenge {
                            name,
                            instructions,
                            prompts,
                        })
                        .await?;
                        ensure!(answers.len() == count, "unexpected SSH response count");
                        reply = session
                            .authenticate_keyboard_interactive_respond(answers)
                            .await?;
                    }
                }
            }
        }
        Authentication::Agent { socket, identity } => {
            let mut agent = russh::keys::agent::client::AgentClient::connect_uds(socket).await?;
            let hash = if identity.algorithm().is_rsa() {
                session.best_supported_rsa_hash().await?.flatten()
            } else {
                None
            };
            session
                .authenticate_publickey_with(user, identity.clone(), hash, &mut agent)
                .await?
                .success()
        }
    };
    ensure!(success, "authentication failed for {}@{}", user, hop.host);
    Ok(())
}
