//! Asynchronous SSH route with a separately authenticated transport for each hop.
pub mod engine;
mod metrics;
pub mod transfer;
mod trust;

use anyhow::{Context, Result, ensure};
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
        ensure!(
            matches!(channel.wait().await, Some(ChannelMsg::Success)),
            "server refused SFTP subsystem"
        );
        Transfer::new(channel.into_stream()).await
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
