//! Bounded, offset-addressed SFTP v3 transfers. Paths retain their wire bytes.
use anyhow::{Context, Result, ensure};
use futures::{
    StreamExt, TryStreamExt,
    stream::{self, FuturesUnordered},
};
use russh_sftp::{
    client::RawSftpSession,
    protocol::{FileAttributes, OpenFlags, SftpHandle},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

pub const WINDOW: usize = 16;
const CHUNK: usize = 32 * 1024;

pub struct Transfer {
    raw: RawSftpSession,
    chunk: usize,
}

impl Transfer {
    pub async fn new(stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static) -> Result<Self> {
        let mut raw = RawSftpSession::new(stream);
        let version = raw.init().await?;
        ensure!(version.version == 3, "expected SFTP v3");
        let mut chunk = CHUNK as u64;
        if version
            .extensions
            .get("limits@openssh.com")
            .is_some_and(|v| v == "1")
        {
            let limits = raw.limits().await?;
            // Reserve packet framing and an opaque SFTP handle (at most 256 bytes).
            if limits.max_packet_len > 0 {
                chunk = chunk.min(limits.max_packet_len.saturating_sub(300));
            }
            for bound in [limits.max_read_len, limits.max_write_len] {
                if bound > 0 {
                    chunk = chunk.min(bound);
                }
            }
            raw.set_limits(limits.into());
        }
        ensure!(chunk > 0, "unusable SFTP packet limit");
        Ok(Self {
            raw,
            chunk: chunk as usize,
        })
    }

    /// Create a new remote file. Publish only after all writes and CLOSE succeed.
    pub async fn upload(&self, path: &[u8], source: impl AsyncRead + Unpin) -> Result<()> {
        let mut temp = path.to_vec();
        temp.extend_from_slice(format!(".{}.part", Uuid::new_v4()).as_bytes());
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        let handle = self
            .raw
            .open(temp.clone(), flags, FileAttributes::default())
            .await?
            .handle;
        let writes = self.write_chunks(&handle, source).await;
        let closed = self.raw.close(handle).await;
        let result = async {
            writes?;
            closed?;
            self.raw.rename(temp.clone(), path.to_vec()).await?;
            Ok(())
        }
        .await;
        if result.is_err() {
            self.raw
                .remove(temp)
                .await
                .context("SFTP staging file cleanup failed")?;
        }
        result
    }

    async fn write_chunks(
        &self,
        handle: &SftpHandle,
        mut source: impl AsyncRead + Unpin,
    ) -> Result<()> {
        let mut outstanding = FuturesUnordered::new();
        let mut offset = 0;
        loop {
            let mut data = vec![0; self.chunk];
            let len = source.read(&mut data).await?;
            if len == 0 {
                break;
            }
            data.truncate(len);
            outstanding.push(self.raw.write(handle.clone(), offset, data));
            offset += len as u64;
            if outstanding.len() == WINDOW {
                outstanding.try_next().await?;
            }
        }
        while outstanding.try_next().await?.is_some() {}
        Ok(())
    }

    pub async fn download(&self, path: &[u8], sink: impl AsyncWrite + Unpin) -> Result<()> {
        let handle = self
            .raw
            .open(path.to_vec(), OpenFlags::READ, FileAttributes::default())
            .await?
            .handle;
        let result = self.read_chunks(&handle, sink).await;
        let closed = self.raw.close(handle).await;
        result?;
        closed?;
        Ok(())
    }

    async fn read_chunks(
        &self,
        handle: &SftpHandle,
        mut sink: impl AsyncWrite + Unpin,
    ) -> Result<()> {
        let size = self
            .raw
            .fstat(handle.clone())
            .await?
            .attrs
            .size
            .context("remote file size unavailable")?;
        let chunks = stream::iter((0..size).step_by(self.chunk))
            .map(|offset| async move {
                let len = (size - offset).min(self.chunk as u64) as usize;
                let mut bytes = Vec::with_capacity(len);
                while bytes.len() < len {
                    let remaining = len - bytes.len();
                    let packet = self
                        .raw
                        .read(
                            handle.clone(),
                            offset + bytes.len() as u64,
                            remaining as u32,
                        )
                        .await?;
                    ensure!(
                        !packet.data.is_empty() && packet.data.len() <= remaining,
                        "invalid SFTP read length"
                    );
                    bytes.extend(packet.data);
                }
                Ok::<_, anyhow::Error>(bytes)
            })
            .buffered(WINDOW);
        futures::pin_mut!(chunks);
        while let Some(bytes) = chunks.try_next().await? {
            sink.write_all(&bytes).await?;
        }
        sink.flush().await?;
        Ok(())
    }
}
