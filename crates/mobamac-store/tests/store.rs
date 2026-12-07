use anyhow::Result;
use mobamac_store::{Auth, Session, Store};
use std::{fs, os::unix::fs::PermissionsExt};
use tempfile::tempdir;

#[test]
fn crud_encrypts_and_rekeys_on_change() -> Result<()> {
    let dir = tempdir()?;
    let store = Store::open(dir.path())?;
    let mut session = Session {
        name: "prod".into(),
        host: "ubuntu".into(),
        auth: Auth::Password,
        ..Session::default()
    };
    store.save(None, session.clone(), Some("secret-password"))?;
    assert!(store.save(None, session.clone(), None).is_err());
    assert_eq!(store.secret("prod")?.as_deref(), Some("secret-password"));
    for file in fs::read_dir(dir.path())? {
        let path = file?.path();
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        assert!(!fs::read(path)?.windows(15).any(|s| s == b"secret-password"));
    }
    session.name = "backend".into();
    store.save(Some("prod"), session.clone(), None)?;
    assert_eq!(
        Store::open(dir.path())?.secret("backend")?.as_deref(),
        Some("secret-password")
    );
    store.save(Some("backend"), session, Some("other"))?;
    assert_eq!(store.secret("backend")?.as_deref(), Some("other"));
    store.delete("backend")?;
    assert!(store.list()?.is_empty());
    Ok(())
}

#[test]
fn imports_aliases_with_ordered_defaults() -> Result<()> {
    let dir = tempdir()?;
    let store = Store::open(dir.path())?;
    let config = "Host prod stage\n HostName=example.org\n User deploy\n IdentityFile \"~/key with spaces\"\n ProxyJump jump1,jump2\nHost * !stage\n Port 2222\nHost *\n Port 22\n";
    assert_eq!(store.import(config)?, 2);
    assert_eq!(store.import(config)?, 0);
    let sessions = store.list()?;
    assert_eq!(sessions[0].host, "example.org");
    assert_eq!(sessions[0].port, 2222);
    assert_eq!(sessions[1].port, 22);
    assert_eq!(sessions[0].jump.as_deref(), Some("jump1,jump2"));
    assert!(matches!(&sessions[0].auth,Auth::PrivateKey(s) if s.ends_with("key with spaces")));
    Ok(())
}
