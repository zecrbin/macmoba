use std::borrow::Cow;
use thiserror::Error;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SessionId(pub u64);
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PaneId(pub u64);
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ConnId(pub u64);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PathError {
    #[error("remote path contains a NUL byte")]
    Nul,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RemotePath(Vec<u8>);
impl RemotePath {
    pub fn new(bytes: Vec<u8>) -> Result<Self, PathError> {
        if bytes.contains(&0) {
            return Err(PathError::Nul);
        }
        Ok(Self(bytes))
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    pub fn display_lossy(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CwdEvent {
    Directory(RemotePath),
    ForeignHost(String),
    Prompt(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrow {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Text(String),
    Paste(String),
    Arrow(Arrow),
    Enter,
    Tab,
    BackTab,
    Escape,
    Backspace,
    Ctrl(char),
}
