//! Host-key trust-on-first-use, stored in an app-private `known_hosts` file.

use anyhow::{anyhow, Result};
use russh::keys::{known_hosts as kh, ssh_key::PublicKey, Error as KeyError};
use std::path::{Path, PathBuf};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyStatus {
    Known,
    Unknown,
    Changed,
}

pub fn known_hosts_path() -> Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("dev", "termicrab", "termicrab")
        .ok_or_else(|| anyhow!("could not resolve a config directory for this OS"))?;
    std::fs::create_dir_all(dirs.data_dir())?;
    Ok(dirs.data_dir().join("known_hosts"))
}

pub fn check_known_hosts_path(
    path: &Path,
    host: &str,
    port: u16,
    key: &PublicKey,
) -> Result<HostKeyStatus> {
    match kh::check_known_hosts_path(host, port, key, path) {
        Ok(true) => Ok(HostKeyStatus::Known),
        Ok(false) => Ok(HostKeyStatus::Unknown),
        Err(KeyError::KeyChanged { line }) => {
            log::warn!("host key for {host}:{port} changed at line {line}");
            Ok(HostKeyStatus::Changed)
        }
        Err(e) => Err(anyhow!("could not read known_hosts: {e}")),
    }
}

pub fn learn_known_hosts_path(path: &Path, host: &str, port: u16, key: &PublicKey) -> Result<()> {
    kh::learn_known_hosts_path(host, port, key, path)
        .map_err(|e| anyhow!("could not record host key for {host}:{port}: {e}"))
}

/// Decide whether a key may be accepted. A changed key is refused outright;
/// the caller is never prompted in that case.
pub async fn key_is_allowed(
    status: HostKeyStatus,
    approval: &mut Option<oneshot::Receiver<bool>>,
) -> Result<bool> {
    match status {
        HostKeyStatus::Known => Ok(true),
        HostKeyStatus::Changed => Ok(false),
        HostKeyStatus::Unknown => match approval.take() {
            Some(rx) => Ok(rx.await.unwrap_or(false)),
            None => Ok(false),
        },
    }
}

/// What the UI shows when a stored host key no longer matches. Refusal only:
/// the sentence must not offer to accept the new key.
pub fn host_key_changed_message(host: &str, fingerprint: &str, known_hosts: &str) -> String {
    format!(
        "Host key for {host} has changed ({fingerprint}). The connection was refused because it does not match the saved key. If you rotated the key on the server, delete this host's line in {known_hosts}."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;
    use russh::keys::{ssh_key::Algorithm, PrivateKey};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempKnownHosts {
        dir: PathBuf,
    }

    impl TempKnownHosts {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "termicrab-known-hosts-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }

        fn path(&self) -> PathBuf {
            self.dir.join("known_hosts")
        }
    }

    impl Drop for TempKnownHosts {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn key() -> PublicKey {
        PrivateKey::random(&mut OsRng, Algorithm::Ed25519)
            .unwrap()
            .public_key()
            .clone()
    }

    #[test]
    fn unknown_key_is_reported() {
        let tmp = TempKnownHosts::new();
        let status = check_known_hosts_path(&tmp.path(), "example.com", 22, &key()).unwrap();
        assert_eq!(status, HostKeyStatus::Unknown);
    }

    #[test]
    fn same_key_is_known() {
        let tmp = TempKnownHosts::new();
        let key = key();
        learn_known_hosts_path(&tmp.path(), "example.com", 2222, &key).unwrap();
        let status = check_known_hosts_path(&tmp.path(), "example.com", 2222, &key).unwrap();
        assert_eq!(status, HostKeyStatus::Known);
    }

    #[tokio::test]
    async fn different_key_is_changed_without_prompt() {
        let tmp = TempKnownHosts::new();
        let first = key();
        learn_known_hosts_path(&tmp.path(), "example.com", 22, &first).unwrap();
        let other = key();

        let status = check_known_hosts_path(&tmp.path(), "example.com", 22, &other).unwrap();
        assert_eq!(status, HostKeyStatus::Changed);

        let (_tx, rx) = oneshot::channel();
        let mut approval = Some(rx);
        assert!(!key_is_allowed(status, &mut approval).await.unwrap());
        assert!(
            approval.is_some(),
            "a changed key must not consume the approval channel"
        );
    }

    #[test]
    fn changed_key_message_names_the_fingerprint_and_refuses() {
        let message = host_key_changed_message("box", "SHA256:abc", "/tmp/known_hosts");
        let lower = message.to_lowercase();
        assert!(message.contains("SHA256:abc"));
        assert!(message.contains("/tmp/known_hosts"));
        assert!(lower.contains("refused"));
        assert!(!lower.contains("accept"));
    }
}
