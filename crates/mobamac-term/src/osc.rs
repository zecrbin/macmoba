use mobamac_core::{CwdEvent, RemotePath};

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ground,
    Escape,
    Osc,
    Terminator,
}
/// OSC payloads are bounded even when a remote never sends the terminator.
pub struct OscSniffer {
    hosts: Vec<String>,
    state: State,
    payload: Vec<u8>,
    overflow: bool,
}

impl OscSniffer {
    pub fn new(host: &str) -> Self {
        Self {
            hosts: vec![host.to_owned()],
            state: State::Ground,
            payload: Vec::new(),
            overflow: false,
        }
    }
    pub fn add_alias(&mut self, alias: &str) {
        self.hosts.push(alias.to_owned());
    }
    pub fn feed(&mut self, mut bytes: &[u8]) -> Vec<CwdEvent> {
        let mut events = Vec::new();
        while !bytes.is_empty() {
            if self.state == State::Ground {
                let Some(i) = memchr::memchr(0x1b, bytes) else {
                    break;
                };
                bytes = &bytes[i..];
            }
            let b = bytes[0];
            bytes = &bytes[1..];
            self.state = match (self.state, b) {
                (State::Escape, b']') => {
                    self.payload.clear();
                    self.overflow = false;
                    State::Osc
                }
                (State::Osc, b'\x07') | (State::Terminator, b'\\') => {
                    if !self.overflow
                        && let Some(e) = self.parse()
                    {
                        events.push(e);
                    }
                    State::Ground
                }
                (State::Osc, 0x1b) => State::Terminator,
                (_, 0x1b) => State::Escape,
                (State::Terminator, b']') => {
                    self.payload.clear();
                    self.overflow = false;
                    State::Osc
                }
                (State::Osc, 0x18 | 0x1a) => State::Ground,
                (State::Osc, b) => {
                    if self.payload.len() < 3 * 4096 + 512 {
                        self.payload.push(b);
                    } else {
                        self.overflow = true;
                    }
                    State::Osc
                }
                _ => State::Ground,
            }
        }
        events
    }
    fn parse(&self) -> Option<CwdEvent> {
        if let Some(mark) = self.payload.strip_prefix(b"133;") {
            let code = mark.split(|b| *b == b';').next()?;
            return match code {
                [b @ b'A'..=b'D'] => Some(CwdEvent::Prompt(char::from(*b))),
                _ => None,
            };
        }
        let uri = self.payload.strip_prefix(b"7;file://")?;
        let slash = uri.iter().position(|b| *b == b'/')?;
        let hostname = std::str::from_utf8(&uri[..slash]).ok()?;
        if hostname.is_empty()
            || hostname.len() > 255
            || !hostname
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b))
        {
            return None;
        }
        let mut path = Vec::new();
        let mut bytes = uri[slash..].iter().copied();
        while let Some(b) = bytes.next() {
            if path.len() == 4096 {
                return None;
            }
            path.push(if b == b'%' {
                let hi = char::from(bytes.next()?).to_digit(16)?;
                let lo = char::from(bytes.next()?).to_digit(16)?;
                (hi * 16 + lo) as u8
            } else {
                b
            });
        }
        let path = RemotePath::new(path).ok()?;
        Some(
            if self.hosts.iter().any(|h| h.eq_ignore_ascii_case(hostname)) {
                CwdEvent::Directory(path)
            } else {
                CwdEvent::ForeignHost(hostname.to_owned())
            },
        )
    }
}
