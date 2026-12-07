//! SFTP operations used by the browser and the file viewer.
//!
//! russh-sftp's `File` issues one `READ` per poll (capped by the negotiated
//! packet size), so a single handle would make throughput ~packet/RTT. Large
//! reads and transfers therefore use several independent handles over
//! disjoint byte ranges, bounded by a semaphore.

use anyhow::{anyhow, Result};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use std::future::Future;
use std::io::SeekFrom;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::ssh::session::ClientHandler;

const READ_BUF: usize = 256 * 1024;
const CHUNK: u64 = 4 * 1024 * 1024;
const TRANSFER_CONCURRENCY: usize = 4;

/// Join a remote directory and a file name with `/`. SFTP paths are POSIX
/// even when the local OS is not.
pub fn join_remote(dir: &str, name: &str) -> String {
    if dir.is_empty() || dir == "/" {
        format!("/{name}")
    } else {
        format!("{}/{}", dir.trim_end_matches('/'), name)
    }
}

/// Parent directory of a remote path. `/` and empty stay at `/`.
pub fn parent_remote(path: &str) -> String {
    if path.is_empty() || path == "/" {
        return "/".into();
    }
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".into(),
        Some(index) => trimmed[..index].to_string(),
    }
}

#[derive(Debug, Clone)]
pub struct FileMeta {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy)]
pub struct TransferProgress {
    pub done: u64,
    pub total: u64,
}

/// Run `f` over `items` with at most `concurrency` futures in flight,
/// returning outputs in the original order.
pub async fn for_each_limited<T, F, Fut>(items: Vec<T>, concurrency: usize, f: F) -> Vec<Fut::Output>
where
    T: Send + 'static,
    F: Fn(T) -> Fut,
    Fut: Future + Send + 'static,
    Fut::Output: Send + 'static,
{
    let semaphore = Arc::new(Semaphore::new(concurrency.max(1)));
    let mut tasks = JoinSet::new();
    for (index, item) in items.into_iter().enumerate() {
        let permit_semaphore = semaphore.clone();
        let future = f(item);
        tasks.spawn(async move {
            let _permit = permit_semaphore.acquire().await.expect("semaphore closed");
            (index, future.await)
        });
    }
    let mut output = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        let (index, value) = joined.expect("worker task panicked");
        output.push((index, value));
    }
    output.sort_by_key(|(index, _)| *index);
    output.into_iter().map(|(_, value)| value).collect()
}

#[derive(Clone)]
pub struct SftpClient {
    sftp: Arc<SftpSession>,
    // Keeps the SSH connection alive as long as any client (or clone) exists.
    _handle: Arc<russh::client::Handle<ClientHandler>>,
}

impl SftpClient {
    pub async fn open(handle: Arc<russh::client::Handle<ClientHandler>>) -> Result<Self> {
        let channel = handle.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        let sftp = Arc::new(SftpSession::new(channel.into_stream()).await?);
        Ok(Self {
            sftp,
            _handle: handle,
        })
    }

    pub async fn list_dir(&self, path: &str) -> Result<Vec<FileMeta>> {
        let mut out = Vec::new();
        for entry in self.sftp.read_dir(path).await? {
            let name = entry.file_name();
            let attrs = entry.metadata();
            out.push(FileMeta {
                path: join_remote(path, &name),
                name,
                is_dir: entry.file_type().is_dir(),
                len: attrs.size.unwrap_or(0),
                modified: attrs.mtime.map(|t| UNIX_EPOCH + Duration::from_secs(t as u64)),
            });
        }
        out.sort_by(|a, b| match (a.is_dir, b.is_dir) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        });
        log::debug!("sftp list_dir {path:?}: {} entries", out.len());
        Ok(out)
    }

    pub async fn metadata(&self, path: &str) -> Result<FileMeta> {
        let attrs = self.sftp.metadata(path).await?;
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
        Ok(FileMeta {
            name: name.to_string(),
            path: path.to_string(),
            is_dir: attrs.is_dir(),
            len: attrs.size.unwrap_or(0),
            modified: attrs.mtime.map(|t| UNIX_EPOCH + Duration::from_secs(t as u64)),
        })
    }

    /// Read exactly `len` bytes starting at `offset` (or up to EOF) with one
    /// handle and a 256 KB buffer.
    pub async fn read_range(&self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut file = self.sftp.open(path).await?;
        file.seek(SeekFrom::Start(offset)).await?;
        let mut out = Vec::with_capacity(len.min(1024 * 1024));
        let mut buf = vec![0u8; READ_BUF.min(len.max(1))];
        while out.len() < len {
            let slice = (len - out.len()).min(buf.len());
            let read = file.read(&mut buf[..slice]).await?;
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read]);
        }
        Ok(out)
    }

    pub async fn read_ranges_parallel(
        &self,
        path: &str,
        ranges: &[(u64, usize)],
        concurrency: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let results = for_each_limited(ranges.to_vec(), concurrency, |(offset, len)| {
            let client = self.clone();
            let path = path.to_string();
            async move {
                match client.read_range(&path, offset, len).await {
                    Ok(bytes) => Ok(bytes),
                    Err(_) => client.read_range(&path, offset, len).await,
                }
            }
        })
        .await;
        results.into_iter().collect()
    }

    pub async fn upload<F>(
        &self,
        local: &Path,
        remote: &str,
        progress: F,
        cancel: CancellationToken,
    ) -> Result<()>
    where
        F: Fn(TransferProgress) + Send + Sync + 'static,
    {
        let total = tokio::fs::metadata(local).await?.len();
        // Stage into a sibling path so cancellation or failure never truncates
        // or partially overwrites an existing remote file. The final target is
        // only replaced by the rename below, after every chunk succeeds.
        let staging = format!("{remote}.termicrab-partial");
        // Create/truncate the staging file once; chunk handles then open with
        // WRITE only.
        self.sftp.create(&staging).await?.close().await?;
        let done = Arc::new(AtomicU64::new(0));
        let progress = Arc::new(progress);
        let local = Arc::new(local.to_path_buf());
        let results = for_each_limited(chunk_ranges(total), TRANSFER_CONCURRENCY, |(offset, len)| {
            let client = self.clone();
            let staging_path = staging.clone();
            let local = local.clone();
            let done = done.clone();
            let progress = progress.clone();
            let cancel = cancel.clone();
            async move {
                if cancel.is_cancelled() {
                    return Err(anyhow!("transfer cancelled"));
                }
                let mut source = tokio::fs::File::open(local.as_path()).await?;
                source.seek(SeekFrom::Start(offset)).await?;
                let mut data = vec![0u8; len];
                let mut filled = 0;
                while filled < data.len() {
                    let read = source.read(&mut data[filled..]).await?;
                    if read == 0 {
                        break;
                    }
                    filled += read;
                }
                data.truncate(filled);
                if cancel.is_cancelled() {
                    return Err(anyhow!("transfer cancelled"));
                }
                let mut target = client
                    .sftp
                    .open_with_flags(staging_path.as_str(), OpenFlags::WRITE)
                    .await?;
                target.seek(SeekFrom::Start(offset)).await?;
                target.write_all(&data).await?;
                target.flush().await?;
                target.shutdown().await?;
                let written = done.fetch_add(data.len() as u64, Ordering::Relaxed) + data.len() as u64;
                progress(TransferProgress { done: written, total });
                Ok(())
            }
        })
        .await;
        if let Some(error) = results.into_iter().find_map(Result::err) {
            let _ = self.sftp.remove_file(&staging).await;
            return Err(error);
        }
        if cancel.is_cancelled() {
            let _ = self.sftp.remove_file(&staging).await;
            return Err(anyhow!("transfer cancelled"));
        }
        // SFTP v3 RENAME refuses to replace an existing target, so clear it
        // first. Reaching here means every chunk succeeded; cancellation and
        // chunk errors returned above without touching the original file.
        if self.sftp.metadata(remote).await.is_ok() {
            if let Err(error) = self.sftp.remove_file(remote).await {
                let _ = self.sftp.remove_file(&staging).await;
                return Err(error.into());
            }
        }
        if let Err(error) = self.sftp.rename(&staging, remote).await {
            let _ = self.sftp.remove_file(&staging).await;
            return Err(error.into());
        }
        Ok(())
    }

    pub async fn download<F>(
        &self,
        remote: &str,
        local: &Path,
        progress: F,
        cancel: CancellationToken,
    ) -> Result<()>
    where
        F: Fn(TransferProgress) + Send + Sync + 'static,
    {
        let total = self.metadata(remote).await?.len;
        let partial = local.with_extension("termicrab-partial");
        if partial.exists() {
            tokio::fs::remove_file(&partial).await?;
        }
        let _ = tokio::fs::File::create(&partial).await?;
        let done = Arc::new(AtomicU64::new(0));
        let progress = Arc::new(progress);
        let results = for_each_limited(chunk_ranges(total), TRANSFER_CONCURRENCY, |(offset, len)| {
            let client = self.clone();
            let remote = remote.to_string();
            let partial = partial.clone();
            let done = done.clone();
            let progress = progress.clone();
            let cancel = cancel.clone();
            async move {
                if cancel.is_cancelled() {
                    return Err(anyhow!("transfer cancelled"));
                }
                let bytes = client.read_range(&remote, offset, len).await?;
                if cancel.is_cancelled() {
                    return Err(anyhow!("transfer cancelled"));
                }
                let mut target = tokio::fs::OpenOptions::new()
                    .write(true)
                    .open(&partial)
                    .await?;
                target.seek(SeekFrom::Start(offset)).await?;
                target.write_all(&bytes).await?;
                target.flush().await?;
                let written = done.fetch_add(bytes.len() as u64, Ordering::Relaxed) + bytes.len() as u64;
                progress(TransferProgress { done: written, total });
                Ok(())
            }
        })
        .await;
        if cancel.is_cancelled() || results.iter().any(Result::is_err) {
            let _ = tokio::fs::remove_file(&partial).await;
            return Err(anyhow!("transfer cancelled"));
        }
        tokio::fs::rename(&partial, local).await?;
        Ok(())
    }

    pub async fn create_dir(&self, path: &str) -> Result<()> {
        Ok(self.sftp.create_dir(path).await?)
    }

    pub async fn remove_file(&self, path: &str) -> Result<()> {
        Ok(self.sftp.remove_file(path).await?)
    }

    pub async fn remove_dir(&self, path: &str) -> Result<()> {
        Ok(self.sftp.remove_dir(path).await?)
    }

    pub async fn rename(&self, from: &str, to: &str) -> Result<()> {
        Ok(self.sftp.rename(from, to).await?)
    }
}

fn chunk_ranges(total: u64) -> Vec<(u64, usize)> {
    (0..total)
        .step_by(CHUNK as usize)
        .map(|offset| (offset, CHUNK.min(total - offset) as usize))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{chunk_ranges, join_remote, parent_remote};

    #[test]
    fn join_remote_paths() {
        assert_eq!(join_remote("/home", "a.txt"), "/home/a.txt");
        assert_eq!(join_remote("/", "a.txt"), "/a.txt");
        assert_eq!(join_remote("/home/", "a.txt"), "/home/a.txt");
        assert_eq!(join_remote("", "a.txt"), "/a.txt");
    }

    #[test]
    fn parent_remote_paths() {
        assert_eq!(parent_remote("/home/user"), "/home");
        assert_eq!(parent_remote("/home"), "/");
        assert_eq!(parent_remote("/"), "/");
        assert_eq!(parent_remote(""), "/");
        assert_eq!(parent_remote("/home/user/"), "/home");
    }

    #[test]
    fn chunk_ranges_cover_the_whole_file() {
        assert_eq!(chunk_ranges(0), Vec::<(u64, usize)>::new());
        assert_eq!(chunk_ranges(10), vec![(0, 10)]);
        assert_eq!(chunk_ranges(4 * 1024 * 1024), vec![(0, 4 * 1024 * 1024)]);
        assert_eq!(
            chunk_ranges(4 * 1024 * 1024 + 7),
            vec![(0, 4 * 1024 * 1024), (4 * 1024 * 1024, 7)]
        );
    }
}
