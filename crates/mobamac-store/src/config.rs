use crate::{Auth, Session, home};
use anyhow::{Context, Result, ensure};
use glob::Pattern;
use std::collections::HashMap;

struct Block {
    hosts: Vec<String>,
    fields: Vec<(String, String)>,
}

fn applies(hosts: &[String], name: &str) -> bool {
    let mut matches = false;
    for host in hosts {
        let pattern = host.trim_start_matches('!').to_ascii_lowercase();
        if Pattern::new(&pattern).is_ok_and(|p| p.matches(&name.to_ascii_lowercase())) {
            if host.starts_with('!') {
                return false;
            }
            matches = true;
        }
    }
    matches
}

pub(super) fn parse(text: &str) -> Result<Vec<Session>> {
    let mut blocks = vec![Block {
        hosts: vec!["*".into()],
        fields: vec![],
    }];
    let mut aliases = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        let (key, value) = line.split_at(
            line.find(|c: char| c.is_whitespace() || c == '=')
                .unwrap_or(line.len()),
        );
        let key = key.to_ascii_lowercase();
        if !matches!(
            key.as_str(),
            "host" | "hostname" | "user" | "port" | "identityfile" | "proxyjump" | "match"
        ) {
            continue;
        }
        let value = value.trim_start().trim_start_matches('=').trim_start();
        let words = shell_words::split(value)
            .with_context(|| format!("SSH 配置第 {} 行引号未闭合", index + 1))?;
        if key == "match" {
            blocks.push(Block {
                hosts: Vec::new(),
                fields: Vec::new(),
            });
        } else if key == "host" {
            for name in &words {
                if !name.contains(['!', '*', '?']) && !aliases.contains(name) {
                    aliases.push(name.clone());
                }
            }
            blocks.push(Block {
                hosts: words,
                fields: Vec::new(),
            });
        } else {
            ensure!(words.len() == 1, "SSH 配置第 {} 行需要一个参数", index + 1);
            blocks
                .last_mut()
                .unwrap()
                .fields
                .push((key, words[0].clone()));
        }
    }
    aliases
        .into_iter()
        .map(|name| {
            let mut values = HashMap::new();
            for block in blocks.iter().filter(|block| applies(&block.hosts, &name)) {
                for (k, v) in &block.fields {
                    values.entry(k.as_str()).or_insert(v.as_str());
                }
            }
            let host = values
                .get("hostname")
                .copied()
                .unwrap_or(&name)
                .replace("%h", &name);
            let mut s = Session {
                name,
                host,
                group: "SSH config".into(),
                ..Session::default()
            };
            if let Some(value) = values.get("port") {
                s.port = value.parse().context("SSH 配置端口无效")?;
            }
            if let Some(value) = values.get("user") {
                s.user = value.to_string();
            }
            if let Some(value) = values
                .get("identityfile")
                .filter(|v| !v.eq_ignore_ascii_case("none"))
            {
                let expanded = value
                    .replace("%d", home()?.to_str().context("主目录编码无效")?)
                    .replace("%h", &s.host)
                    .replace("%r", &s.user);
                let path = match expanded.strip_prefix("~/") {
                    Some(rest) => home()?.join(rest),
                    None => expanded.into(),
                };
                s.auth = Auth::PrivateKey(path.to_string_lossy().into_owned());
            }
            s.jump = values
                .get("proxyjump")
                .filter(|v| !v.eq_ignore_ascii_case("none"))
                .map(|v| v.to_string());
            Ok(s)
        })
        .collect()
}
