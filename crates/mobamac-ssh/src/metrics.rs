use crate::Connection;
use anyhow::{Context, Result, ensure};
use russh::ChannelMsg;
#[derive(Clone, Debug)]
pub struct Metrics {
    pub cpu: f64,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disk: f64,
    pub disk_total: u64,
}
type Counters = (u64, u64);

fn parse(text: &str, previous: &mut Option<Counters>) -> Option<Metrics> {
    let mut lines = text.lines();
    let mut cpu = lines.next()?.split_whitespace();
    if cpu.next()? != "cpu" {
        return None;
    }
    // Linux includes guest and guest_nice in user/nice already.
    let ticks = cpu
        .take(8)
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let total = ticks.iter().try_fold(0u64, |a, b| a.checked_add(*b))?;
    let idle = ticks.get(3)?.checked_add(*ticks.get(4).unwrap_or(&0))?;
    let mut mem_total = None;
    let mut available = None;
    let mut disk = None;
    for line in lines {
        let parts: Vec<_> = line.split_whitespace().collect();
        match parts.first().copied()? {
            "MemTotal:" => mem_total = parts.get(1)?.parse::<u64>().ok()?.checked_mul(1024),
            "MemAvailable:" => available = parts.get(1)?.parse::<u64>().ok()?.checked_mul(1024),
            _ if parts.len() == 6 && parts[5] == "/" => {
                disk = Some((
                    parts[4].trim_end_matches('%').parse().ok()?,
                    parts[1].parse::<u64>().ok()?.checked_mul(1024)?,
                ))
            }
            _ => (),
        }
    }
    let (disk, disk_total) = disk?;
    let mem_total = mem_total?;
    let mem_used = mem_total.checked_sub(available?)?;
    let (last, last_idle) = previous.replace((total, idle))?;
    let delta = total.checked_sub(last)?;
    if delta == 0 || mem_total == 0 {
        return None;
    }
    Some(Metrics {
        cpu: 100. * delta.checked_sub(idle.checked_sub(last_idle)?)? as f64 / delta as f64,
        mem_used,
        mem_total,
        disk,
        disk_total,
    })
}

pub(super) async fn sample(
    conn: &Connection,
    prev: &mut Option<Counters>,
) -> Result<Option<Metrics>> {
    let mut channel = conn.channel().await?;
    channel.exec(true,"LC_ALL=C; export LC_ALL; head -n 1 /proc/stat && grep -E '^(MemTotal|MemAvailable):' /proc/meminfo && df -Pk /").await?;
    let mut buf = Vec::new();
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } => {
                ensure!(buf.len() + data.len() < 32768, "invalid metrics");
                buf.extend_from_slice(&data)
            }
            ChannelMsg::Failure => anyhow::bail!("exec refused"),
            ChannelMsg::ExitStatus { exit_status } => {
                ensure!(exit_status == 0, "unsupported metrics")
            }
            _ => (),
        }
    }
    Ok(parse(
        std::str::from_utf8(&buf).context("invalid metrics")?,
        prev,
    ))
}
#[test]
fn linux_metrics_use_deltas_available_memory_and_root_disk() {
    let mut prev = None;
    let sample = "cpu 4 0 1 5 0 0 0 0 4 0\nMemTotal: 100 kB\nMemAvailable: 25 kB\n/dev/root 200 90 110 45% /";
    assert!(parse(sample, &mut prev).is_none());
    let m = parse(&sample.replace("4 0 1 5", "5 0 1 8"), &mut prev).unwrap();
    assert_eq!(
        (m.cpu, m.mem_used, m.mem_total, m.disk, m.disk_total),
        (25., 76800, 102400, 45., 204800)
    );
}
