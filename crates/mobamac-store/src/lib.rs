mod config;
mod credential;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Auth {
    #[default]
    Agent,
    Password,
    PrivateKey(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub name: String,
    pub group: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
    pub jump: Option<String>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            name: String::new(),
            group: String::new(),
            host: String::new(),
            port: 22,
            user: std::env::var("USER").unwrap_or_default(),
            auth: Auth::Agent,
            jump: None,
        }
    }
}

impl Session {
    fn validate(&self) -> Result<()> {
        ensure!(!self.name.trim().is_empty(), "会话名称不能为空");
        ensure!(
            !self.host.trim().is_empty() && !self.host.contains(char::is_whitespace),
            "主机不能为空或包含空白"
        );
        ensure!(self.port != 0, "端口必须大于零");
        ensure!(!self.user.trim().is_empty(), "用户名不能为空");
        if let Auth::PrivateKey(path) = &self.auth {
            ensure!(!path.trim().is_empty(), "私钥路径不能为空");
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Entry {
    #[serde(flatten)]
    session: Session,
    #[serde(skip_serializing_if = "Option::is_none")]
    credential: Option<String>,
}

#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
}

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("未找到主目录")
}

pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("无效的存储目录")?;
    let mut output = tempfile::NamedTempFile::new_in(dir)?;
    output
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    output.write_all(data)?;
    output.as_file().sync_all()?;
    output.persist(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

impl Store {
    pub fn open_default() -> Result<Self> {
        Self::open(home()?.join("Library/Application Support/MobaMac"))
    }
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_owned();
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        Ok(Self { dir })
    }

    fn lock(&self) -> Result<File> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(self.dir.join("sessions.lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn entries(&self) -> Result<Vec<Entry>> {
        match fs::read(self.dir.join("sessions.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    fn persist(&self, entries: &[Entry]) -> Result<()> {
        atomic_write(
            &self.dir.join("sessions.json"),
            &serde_json::to_vec_pretty(entries)?,
        )
    }

    pub fn list(&self) -> Result<Vec<Session>> {
        Ok(self
            .entries()?
            .into_iter()
            .map(|entry| entry.session)
            .collect())
    }

    pub fn save(
        &self,
        original: Option<&str>,
        session: Session,
        secret: Option<&str>,
    ) -> Result<()> {
        session.validate()?;
        let _lock = self.lock()?;
        let mut entries = self.entries()?;
        ensure!(
            original == Some(session.name.as_str())
                || !entries.iter().any(|e| e.session.name == session.name),
            "会话名称已存在"
        );
        let index = original
            .map(|name| {
                entries
                    .iter()
                    .position(|e| e.session.name == name)
                    .context("原会话不存在")
            })
            .transpose()?;
        let previous = index.and_then(|i| entries[i].credential.clone());
        let credential = match (&session.auth, secret) {
            (Auth::Agent, _) | (_, Some("")) => None,
            (_, Some(value)) => Some(credential::save(&self.dir, value)?),
            (_, None) if index.is_some_and(|i| entries[i].session.auth == session.auth) => {
                previous.clone()
            }
            _ => None,
        };
        if let Some(old) = original.filter(|name| *name != session.name) {
            for entry in &mut entries {
                if let Some(jumps) = &mut entry.session.jump {
                    *jumps = jumps
                        .split(',')
                        .map(|s| {
                            if s.trim() == old {
                                session.name.as_str()
                            } else {
                                s
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                }
            }
        }
        let obsolete = previous.filter(|id| Some(id) != credential.as_ref());
        let entry = Entry {
            session,
            credential,
        };
        if let Some(i) = index {
            entries[i] = entry;
        } else {
            entries.push(entry);
        }
        self.persist(&entries)?;
        if let Some(id) = obsolete {
            credential::remove(&self.dir, &id)?;
        }
        Ok(())
    }

    pub fn secret(&self, name: &str) -> Result<Option<String>> {
        let _lock = self.lock()?;
        let entry = self
            .entries()?
            .into_iter()
            .find(|e| e.session.name == name)
            .context("会话不存在")?;
        entry
            .credential
            .map(|id| credential::load(&self.dir, &id))
            .transpose()
    }
    pub fn delete(&self, name: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut entries = self.entries()?;
        ensure!(
            !entries.iter().any(|e| e.session.name != name
                && e.session
                    .jump
                    .as_deref()
                    .is_some_and(|jump| jump.split(',').any(|s| s.trim() == name))),
            "该会话被其他会话用作跳板"
        );
        let i = entries
            .iter()
            .position(|e| e.session.name == name)
            .context("会话不存在")?;
        let removed = entries.remove(i);
        self.persist(&entries)?;
        if let Some(id) = removed.credential {
            credential::remove(&self.dir, &id)?;
        }
        Ok(())
    }
    pub fn import_default(&self) -> Result<usize> {
        self.import(
            &fs::read_to_string(home()?.join(".ssh/config")).context("读取 ~/.ssh/config 失败")?,
        )
    }
    pub fn import(&self, config: &str) -> Result<usize> {
        let sessions = config::parse(config)?;
        let _lock = self.lock()?;
        let mut entries = self.entries()?;
        let before = entries.len();
        for session in sessions {
            if !entries.iter().any(|e| e.session.name == session.name) {
                session.validate()?;
                entries.push(Entry {
                    session,
                    credential: None,
                });
            }
        }
        let count = entries.len() - before;
        if count > 0 {
            self.persist(&entries)?;
        }
        Ok(count)
    }
}
