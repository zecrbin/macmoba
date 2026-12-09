use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::ffi::OsStr;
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
        Self::start(cols, rows, false, |_| {})
    }
    /// Useful for reproducible probes that must not load the user's zshrc.
    pub fn spawn_clean(cols: u16, rows: u16) -> anyhow::Result<Self> {
        Self::start(cols, rows, true, |_| {})
    }
    fn start(
        cols: u16,
        rows: u16,
        clean: bool,
        configure_env: impl FnOnce(&mut CommandBuilder),
    ) -> anyhow::Result<Self> {
        let pty = native_pty_system().openpty(size(cols, rows))?;
        let mut cmd = CommandBuilder::new("/bin/zsh");
        configure_env(&mut cmd);
        cmd.arg(if clean { "-f" } else { "-l" });
        cmd.arg("-i");
        cmd.env("TERM", "xterm-256color");
        if ["LANG", "LC_CTYPE"]
            .into_iter()
            .all(|key| cmd.get_env(key).is_none_or(OsStr::is_empty))
        {
            cmd.env("LANG", "en_US.UTF-8");
        }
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

#[cfg(all(test, unix))]
mod tests {
    use super::LocalPty;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};
    use tempfile::{Builder, TempDir};

    fn zdotdir() -> TempDir {
        Builder::new()
            .prefix("mobamac-zsh-")
            .tempdir_in(std::env::temp_dir())
            .unwrap()
    }

    fn launch_zsh(dir: &Path, locale: &[(&str, &str)]) {
        let mut shell = LocalPty::start(80, 24, false, |cmd| {
            cmd.env_clear();
            cmd.env("HOME", dir);
            cmd.env("ZDOTDIR", dir);
            cmd.env("PATH", "/usr/bin:/bin");
            for &(key, value) in locale {
                cmd.env(key, value);
            }
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = shell.child.try_wait().unwrap() {
                assert!(status.success(), "zsh: {status}");
                break;
            }
            assert!(Instant::now() < deadline, "zsh 未在启动脚本中退出");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn login_profile_adds_command_to_path_before_zshrc() {
        let dir = zdotdir();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let probe = bin.join("mobamac-profile-probe");
        symlink("/usr/bin/true", &probe).unwrap();
        fs::write(
            dir.path().join(".zprofile"),
            r#"export PATH="$ZDOTDIR/bin:$PATH""#,
        )
        .unwrap();
        fs::write(
            dir.path().join(".zshrc"),
            "command -v mobamac-profile-probe > \"$ZDOTDIR/command\"\nexit 0\n",
        )
        .unwrap();

        launch_zsh(dir.path(), &[]);

        let command = fs::read_to_string(dir.path().join("command")).unwrap();
        assert_eq!(Path::new(command.trim_end()), probe);
    }

    fn startup_locale(locale: &[(&str, &str)]) -> String {
        let dir = zdotdir();
        // macOS 的系统 zprofile 也会设置 LANG，需在它执行前读取子进程环境。
        fs::write(
            dir.path().join(".zshenv"),
            r#"printf '%s\n%s\n' "${LANG-<unset>}" "${LC_CTYPE-<unset>}" > "$ZDOTDIR/locale""#,
        )
        .unwrap();
        fs::write(dir.path().join(".zshrc"), "exit 0\n").unwrap();

        launch_zsh(dir.path(), locale);

        fs::read_to_string(dir.path().join("locale")).unwrap()
    }

    #[test]
    fn defaults_lang_when_lang_and_lc_ctype_are_missing_or_empty() {
        assert_eq!(startup_locale(&[]), "en_US.UTF-8\n<unset>\n");
        assert_eq!(
            startup_locale(&[("LANG", ""), ("LC_CTYPE", "")]),
            "en_US.UTF-8\n\n"
        );
    }

    #[test]
    fn preserves_existing_lang_or_lc_ctype() {
        assert_eq!(startup_locale(&[("LANG", "C")]), "C\n<unset>\n");
        assert_eq!(startup_locale(&[("LC_CTYPE", "C")]), "<unset>\nC\n");
        assert_eq!(startup_locale(&[("LANG", ""), ("LC_CTYPE", "C")]), "\nC\n");
    }
}
