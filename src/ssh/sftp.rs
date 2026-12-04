// NOTE on verification: this module could not be compiled in the sandbox
// this was drafted in (only an old, pre-edition-2024 rustc was available,
// too old for gpui's dependency tree), so treat the exact method names below
// (`authenticate_password`, `request_subsystem`, `read_dir`, ...) as "this is
// the right shape of API" rather than guaranteed-correct for the exact
// russh/russh-sftp versions you end up pinning. Run `cargo doc --open -p
// russh -p russh-sftp` after `cargo add` and diff against this file.

use crate::host::{AuthMethod, Host};
use anyhow::{anyhow, Result};
use russh::client::{self, Handle};
use russh::keys::{load_secret_key, PrivateKeyWithHashAlg};
use russh_sftp::client::SftpSession;
use std::sync::Arc;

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

/// Accepts whatever host key the server presents.
///
/// This is a placeholder so the scaffold connects at all. Before this
/// touches a real server, replace `check_server_key` with a real
/// known_hosts-style check (store the fingerprint on first connect, like
/// OpenSSH does, and refuse silently-changed keys) -- otherwise every
/// connection is open to a MITM.
struct ClientHandler;

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::ssh_key::PublicKey,
    ) -> impl std::future::Future<Output = Result<bool, Self::Error>> + Send {
        async { Ok(true) } // TODO: replaced by known_hosts TOFU in ssh/session.rs
    }
}

pub struct SftpConnection {
    pub sftp: SftpSession,
    // Keeping the handle alive keeps the underlying TCP/SSH connection open.
    _handle: Handle<ClientHandler>,
}

impl SftpConnection {
    pub async fn connect(host: &Host) -> Result<Self> {
        let config = Arc::new(client::Config::default());
        let mut handle = client::connect(config, (host.address.as_str(), host.port), ClientHandler)
            .await
            .map_err(|e| anyhow!("could not reach {}:{}: {e}", host.address, host.port))?;

        let authenticated = match &host.auth {
            AuthMethod::Password(password) => handle
                .authenticate_password(&host.username, password)
                .await
                .map_err(|e| anyhow!("password auth failed: {e}"))?,
            AuthMethod::PrivateKey { path, passphrase } => {
                let key = load_secret_key(path, passphrase.as_deref())
                    .map_err(|e| anyhow!("could not load key {path}: {e}"))?;
                handle
                    .authenticate_publickey(
                        &host.username,
                        PrivateKeyWithHashAlg::new(Arc::new(key), None),
                    )
                    .await
                    .map_err(|e| anyhow!("public-key auth failed: {e}"))?
            }
        };
        match authenticated {
            client::AuthResult::Success => {}
            client::AuthResult::Failure { .. } => {
                return Err(anyhow!(
                    "server rejected authentication for {}@{}",
                    host.username,
                    host.address
                ));
            }
        }

        // Open a channel and ask the server to start the SFTP subsystem on
        // it, then hand the raw stream to russh-sftp.
        let channel = handle.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        let sftp = SftpSession::new(channel.into_stream()).await?;

        Ok(Self {
            sftp,
            _handle: handle,
        })
    }

    /// List one directory. Returns bare file names, not full paths --
    /// the UI layer is expected to join them with the current path.
    pub async fn list_dir(&self, path: &str) -> Result<Vec<DirEntry>> {
        let mut out = Vec::new();
        for entry in self.sftp.read_dir(path).await? {
            out.push(DirEntry {
                name: entry.file_name(),
                is_dir: entry.file_type().is_dir(),
                size: entry.metadata().size.unwrap_or(0),
            });
        }
        out.sort_by(|a, b| match (a.is_dir, b.is_dir) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.name.cmp(&b.name),
        });
        Ok(out)
    }

    pub async fn download(&self, remote_path: &str, local_path: &std::path::Path) -> Result<()> {
        let mut remote = self.sftp.open(remote_path).await?;
        let mut local = tokio::fs::File::create(local_path).await?;
        tokio::io::copy(&mut remote, &mut local).await?;
        Ok(())
    }

    pub async fn upload(&self, local_path: &std::path::Path, remote_path: &str) -> Result<()> {
        let mut local = tokio::fs::File::open(local_path).await?;
        let mut remote = self.sftp.create(remote_path).await?;
        tokio::io::copy(&mut local, &mut remote).await?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[cfg(test)]
mod tests {
    use super::{join_remote, parent_remote};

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
}
