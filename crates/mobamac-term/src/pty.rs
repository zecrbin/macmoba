use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{self, Read, Write};

pub struct LocalPty {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: cols.max(2),
        rows: rows.max(1),
        pixel_width: 0,
        pixel_height: 0,
    }
}
impl LocalPty {
    pub fn spawn(cols: u16, rows: u16) -> anyhow::Result<Self> {
        Self::start(cols, rows, false)
    }
    /// Useful for reproducible probes that must not load the user's zshrc.
    pub fn spawn_clean(cols: u16, rows: u16) -> anyhow::Result<Self> {
        Self::start(cols, rows, true)
    }
    fn start(cols: u16, rows: u16, clean: bool) -> anyhow::Result<Self> {
        let pty = native_pty_system().openpty(size(cols, rows))?;
        let mut cmd = CommandBuilder::new("/bin/zsh");
        if clean {
            cmd.arg("-f");
        }
        cmd.arg("-i");
        cmd.env("TERM", "xterm-256color");
        let writer = pty.master.take_writer()?;
        let child = pty.slave.spawn_command(cmd)?;
        Ok(Self {
            master: pty.master,
            writer,
            child,
        })
    }
    pub fn reader(&self) -> anyhow::Result<Box<dyn Read + Send>> {
        self.master.try_clone_reader()
    }
    pub fn resize(&self, cols: u16, rows: u16) -> anyhow::Result<()> {
        self.master.resize(size(cols, rows))
    }
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()
    }
}
impl Drop for LocalPty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
