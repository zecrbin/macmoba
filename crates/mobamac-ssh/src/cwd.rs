//! Read the working directory through a separate exec channel on the same connection.
//! Match the PTY that belongs to this sshd connection before looking at foreground jobs.
use crate::{Connection, engine::Event};
use anyhow::{Result, ensure};
use async_channel::Sender;
use russh::ChannelMsg;
use std::{sync::Arc, time::Duration};
use tokio::{sync::watch, time::Instant};

pub(super) type Observation = (String, std::time::Instant);

const PROBE: &str = r#"exec /bin/sh -c '
[ -d /proc/self ] || exit 1
export LC_ALL=C
tty=
while read -r terminal name; do
    case "$name" in bash|zsh|sh|fish|dash|-bash|-zsh|-sh|-fish|-dash) ;; *) continue ;; esac
    case "$terminal" in pts/[0-9]*) ;; *) continue ;; esac
    [ -z "$tty" ] || exit 1
    tty=$terminal
done <<ROWS
$(ps --ppid "$PPID" -o tty=,comm=)
ROWS
[ -n "$tty" ] || exit 1
while read -r pid group foreground name; do
    [ "$pid" = "$group" ] && [ "$group" = "$foreground" ] || continue
    case "$name" in bash|zsh|sh|fish|dash|-bash|-zsh|-sh|-fish|-dash)
        exec readlink -fz "/proc/$pid/cwd" ;;
    esac
done <<ROWS
$(ps -t "$tty" -o pid=,pgid=,tpgid=,comm=)
ROWS
exit 1
'"#;

fn parse(bytes: &[u8]) -> Option<String> {
    let path = std::str::from_utf8(bytes.strip_suffix(b"\0")?).ok()?;
    (path.starts_with('/') && !path.contains('\0')).then(|| path.to_owned())
}

async fn sample(conn: &Connection) -> Result<Option<String>> {
    let mut channel = conn.channel().await?;
    channel.exec(true, PROBE).await?;
    let mut bytes = Vec::new();
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } => {
                ensure!(bytes.len() + data.len() <= 8192, "oversized cwd response");
                bytes.extend_from_slice(&data);
            }
            ChannelMsg::Failure => return Ok(None),
            ChannelMsg::ExitStatus { exit_status } if exit_status != 0 => return Ok(None),
            _ => {}
        }
    }
    Ok(parse(&bytes))
}

pub(super) async fn monitor(
    conn: Arc<Connection>,
    mut schedule: watch::Receiver<Option<Instant>>,
    shell_cwd: watch::Receiver<Option<Observation>>,
    events: Sender<Event>,
) {
    let mut last_sent: Option<Observation> = None;
    loop {
        let Some(mut due) = *schedule.borrow_and_update() else {
            if schedule.changed().await.is_err() {
                return;
            }
            continue;
        };
        loop {
            tokio::select! {
                biased;
                changed = schedule.changed() => {
                    if changed.is_err() {return;}
                    break;
                }
                _ = tokio::time::sleep_until(due) => {}
            }
            let sampled = std::time::Instant::now();
            let value = tokio::time::timeout(Duration::from_secs(3), sample(&conn)).await;
            // A newer shell report supersedes a previously sent probe, even if the UI rejected it.
            let unchanged = |path: &str| {
                let shell = shell_cwd.borrow();
                shell
                    .as_ref()
                    .filter(|(_, observed)| {
                        last_sent.as_ref().is_none_or(|(_, sent)| observed >= sent)
                    })
                    .or(last_sent.as_ref())
                    .is_some_and(|(previous, _)| path == previous)
            };
            if let Ok(Ok(Some(path))) = value
                && matches!(schedule.has_changed(), Ok(false))
                && !unchanged(&path)
            {
                if events
                    .send(Event::Cwd {
                        path: path.clone(),
                        sampled,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                last_sent = Some((path, sampled));
            }
            due = Instant::now() + Duration::from_secs(10);
        }
    }
}

#[test]
fn parses_exactly_one_absolute_nul_terminated_path() {
    assert_eq!(parse(b"/my dir\n\0").as_deref(), Some("/my dir\n"));
    for invalid in [
        &b"\0"[..],
        b"relative\0",
        b"/a\0/b\0",
        b"/truncated",
        b"/\xff\0",
    ] {
        assert_eq!(parse(invalid), None);
    }
}
