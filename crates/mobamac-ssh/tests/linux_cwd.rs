//! Requires a loopback-forwarded Linux OpenSSH test server accepting key authentication.
use anyhow::{Result, bail};
use mobamac_ssh::engine::{Auth, Command, Event, Target, start_with_trust_files};
use std::{env, time::Duration};

#[tokio::test]
#[ignore = "set MOBAMAC_TEST_SSH_PORT, MOBAMAC_TEST_SSH_USER and MOBAMAC_TEST_SSH_KEY for Linux loopback"]
async fn linux_loopback_follows_real_cd_only_after_shell_regains_foreground() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (session, events) = start_with_trust_files(
        vec![Target {
            host: "127.0.0.1".into(),
            port: env::var("MOBAMAC_TEST_SSH_PORT")?.parse()?,
            user: env::var("MOBAMAC_TEST_SSH_USER")?,
            auth: Auth::Key {
                path: env::var("MOBAMAC_TEST_SSH_KEY")?.into(),
                passphrase: None,
            },
        }],
        80,
        24,
        Some((dir.path().join("user"), dir.path().join("known_hosts"))),
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut changed = None;
        loop {
            match events.recv().await? {
                Event::Trust { reply, .. } => {
                    let _ = reply.send(true);
                }
                Event::Connected => session.send(Command::Monitor(true)),
                Event::Cwd { .. } if changed.is_none() => {
                    // A user types a real command into the test shell. Keep sleep in
                    // the foreground through the first debounced read.
                    session.send(Command::Input(b"cd /tmp && sleep 1.5".to_vec()));
                    session.send(Command::Input(b"\r".to_vec()));
                    changed = Some(std::time::Instant::now());
                }
                Event::Cwd { path, .. } if path == "/tmp" => {
                    assert!(changed.unwrap().elapsed() >= Duration::from_millis(1400));
                    return Ok(());
                }
                Event::Disconnected(reason) => bail!("{reason}"),
                _ => {}
            }
        }
    })
    .await?
}
