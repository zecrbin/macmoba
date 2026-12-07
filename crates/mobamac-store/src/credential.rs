use crate::atomic_write;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::Aead};
use anyhow::{Context, Result, anyhow, ensure};
use rand::{RngCore, rngs::OsRng};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

fn cipher(dir: &Path, create: bool) -> Result<Aes256Gcm> {
    let path = dir.join("credentials.key");
    let key = match fs::read(&path) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(e) if create && e.kind() == ErrorKind::NotFound => {
            let mut bytes = Zeroizing::new(vec![0u8; 32]);
            OsRng.try_fill_bytes(&mut bytes)?;
            atomic_write(&path, &bytes)?;
            bytes
        }
        Err(e) => return Err(e.into()),
    };
    Aes256Gcm::new_from_slice(&key).map_err(|_| anyhow!("本地凭证密钥无效"))
}

fn path(dir: &Path, id: &str) -> Result<PathBuf> {
    ensure!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "凭证编号无效"
    );
    Ok(dir.join(format!("credential-{id}.bin")))
}

pub fn save(dir: &Path, value: &str) -> Result<String> {
    let cipher = cipher(dir, true)?;
    let mut nonce = [0u8; 12];
    OsRng.try_fill_bytes(&mut nonce)?;
    let encrypted = cipher
        .encrypt(&Nonce::from(nonce), value.as_bytes())
        .map_err(|_| anyhow!("凭证加密失败"))?;
    let mut bytes = nonce.to_vec();
    bytes.extend(encrypted);
    let mut id = [0u8; 16];
    OsRng.try_fill_bytes(&mut id)?;
    let id = format!("{:032x}", u128::from_be_bytes(id));
    atomic_write(&path(dir, &id)?, &bytes)?;
    Ok(id)
}

pub fn load(dir: &Path, id: &str) -> Result<String> {
    let bytes = fs::read(path(dir, id)?)?;
    let (nonce, encrypted) = bytes.split_at_checked(12).context("凭证文件不完整")?;
    let nonce: [u8; 12] = nonce.try_into()?;
    let plain = cipher(dir, false)?
        .decrypt(&Nonce::from(nonce), encrypted)
        .map_err(|_| anyhow!("凭证完整性验证失败"))?;
    Ok(String::from_utf8(plain)?)
}

pub fn remove(dir: &Path, id: &str) -> Result<()> {
    fs::remove_file(path(dir, id)?)?;
    Ok(())
}
