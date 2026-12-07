use crate::engine::Event;
use anyhow::{Context, Result, bail, ensure};
use async_channel::Sender;
use russh::keys::{Certificate, HashAlg, PublicKey};
use std::{fs, path::Path, process::Command};
use tokio::sync::oneshot;

pub(super) struct Verifier {
    pub host: String,
    pub port: u16,
    pub events: Sender<Event>,
    pub files: (std::path::PathBuf, std::path::PathBuf),
}

// OpenSSH's matcher supports hashed names, wildcard/negation lists and port-qualified entries.
fn matches(
    files: &[&Path],
    host: &str,
    key: &PublicKey,
    cert: Option<&Certificate>,
) -> Result<bool> {
    let mut trusted = false;
    for file in files {
        let mut recorded = false;
        let mut matched = false;
        if !file.try_exists()? {
            continue;
        }
        let result = Command::new("/usr/bin/ssh-keygen")
            .arg("-F")
            .arg(host)
            .arg("-f")
            .arg(file)
            .output()?;
        ensure!(
            result.status.success()
                || (result.status.code() == Some(1) && result.stderr.is_empty()),
            "cannot check {}",
            file.display()
        );
        for line in std::str::from_utf8(&result.stdout)?
            .lines()
            .filter(|s| !s.starts_with('#'))
        {
            let mut fields = line.split_whitespace();
            let first = fields.next().context("invalid known_hosts entry")?;
            let marker = if first.starts_with('@') {
                fields.next();
                Some(first)
            } else {
                None
            };
            let alg = fields.next().context("missing known host algorithm")?;
            let blob = fields.next().context("missing known host key")?;
            if alg.ends_with("-cert-v01@openssh.com") {
                let known = Certificate::from_openssh(&format!("{alg} {blob}"))?;
                let same = match cert {
                    Some(presented) => presented.to_bytes()? == known.to_bytes()?,
                    None => false,
                };
                if marker == Some("@revoked") && same {
                    bail!("主机证书已撤销：{host}")
                }
                if marker.is_none() {
                    recorded = true;
                    matched |= same;
                }
                continue;
            }
            let known = PublicKey::from_openssh(&format!("{alg} {blob}"))?;
            let same = known.key_data() == key.key_data();
            match marker {
                Some("@revoked")
                    if same || cert.is_some_and(|c| c.signature_key() == known.key_data()) =>
                {
                    bail!("主机密钥已撤销：{host}")
                }
                Some("@revoked") => (),
                Some("@cert-authority") => {
                    recorded = true;
                    matched |= cert.is_some_and(|c| c.signature_key() == known.key_data());
                }
                Some(_) => bail!("unsupported known_hosts marker"),
                None => {
                    recorded = true;
                    matched |= same;
                }
            }
        }
        ensure!(
            !recorded || matched,
            "主机指纹已变更：{host}，请核对 known_hosts"
        );
        trusted |= matched;
    }
    Ok(trusted)
}

impl Verifier {
    pub async fn verify(&self, key: &PublicKey, certificate: Option<&Certificate>) -> Result<bool> {
        ensure!(
            !self.host.is_empty()
                && self
                    .host
                    .chars()
                    .all(|c| !c.is_whitespace() && !c.is_control() && !",*?!|".contains(c)),
            "invalid host"
        );
        let host = if self.port == 22 {
            self.host.clone()
        } else {
            format!("[{}]:{}", self.host, self.port)
        };
        let (user, app) = self.files.clone();
        if let Some(cert) = certificate {
            ensure!(cert.cert_type().is_host(), "非主机证书");
            ensure!(cert.critical_options().is_empty(), "主机证书含未知关键约束");
            ensure!(
                cert.valid_principals().is_empty()
                    || cert
                        .valid_principals()
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&self.host)),
                "主机证书名称不匹配"
            );
            // Verify the signature and validity window first. Authorization of the
            // signing CA (or an independently pinned host key) follows below.
            cert.validate([&cert.signature_key().fingerprint(HashAlg::Sha256)])?;
        }
        let cert = certificate.cloned();
        let inspect = {
            let (user, app, host, key) = (user.clone(), app.clone(), host.clone(), key.clone());
            move || matches(&[&user, &app], &host, &key, cert.as_ref())
        };
        if tokio::task::spawn_blocking(inspect).await?? {
            return Ok(true);
        }
        ensure!(
            certificate.is_none(),
            "主机证书缺少已信任的签发 CA 或主机密钥"
        );
        let (reply, response) = oneshot::channel();
        self.events
            .send(Event::Trust {
                host: host.clone(),
                fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
                reply,
            })
            .await
            .map_err(|_| anyhow::anyhow!("window closed"))?;
        ensure!(response.await.unwrap_or(false), "已取消信任 {host}");
        let key = key.clone();
        tokio::task::spawn_blocking(move || {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            fs::create_dir_all(app.parent().unwrap())?;
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&app)?;
            file.lock()?;
            if !matches(&[&user, &app], &host, &key, None)? {
                writeln!(file, "\n{} {}", host, key.to_openssh()?)?;
                file.sync_all()?;
            }
            Ok(true)
        })
        .await?
    }
}

#[tokio::test]
async fn certificate_checks_ca_principal_expiry_and_revocation() -> Result<()> {
    use russh::keys::{
        Algorithm, PrivateKey,
        ssh_key::certificate::{Builder, CertType},
    };
    let ca = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    let subject = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
    let certificate = |principal: &str, end: u64| -> Result<Certificate> {
        let mut builder =
            Builder::new_with_random_nonce(&mut rand::rng(), subject.public_key(), 0, end)?;
        builder
            .key_id("loopback")?
            .cert_type(CertType::Host)?
            .valid_principal(principal)?;
        Ok(builder.sign(&ca)?)
    };
    let tmp = tempfile::tempdir()?;
    let known = tmp.path().join("known_hosts");
    let ca_line = format!(
        "@cert-authority *.example.test {}\n",
        ca.public_key().to_openssh()?
    );
    fs::write(&known, &ca_line)?;
    let verifier = Verifier {
        host: "dev.example.test".into(),
        port: 22,
        events: async_channel::bounded(1).0,
        files: (known.clone(), tmp.path().join("app")),
    };
    let valid = certificate("dev.example.test", u64::MAX)?;
    assert!(verifier.verify(subject.public_key(), Some(&valid)).await?);
    assert!(
        verifier
            .verify(
                subject.public_key(),
                Some(&certificate("other.example.test", u64::MAX)?)
            )
            .await
            .is_err()
    );
    assert!(
        verifier
            .verify(
                subject.public_key(),
                Some(&certificate("dev.example.test", 1)?)
            )
            .await
            .is_err()
    );
    fs::write(
        &known,
        format!(
            "{ca_line}@revoked *.example.test {}\n",
            ca.public_key().to_openssh()?
        ),
    )?;
    assert!(
        verifier
            .verify(subject.public_key(), Some(&valid))
            .await
            .is_err()
    );
    Ok(())
}
