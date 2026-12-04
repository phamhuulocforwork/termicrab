//! One SSH connection per host, shared by all of that host's tabs.

use super::known_hosts::{check_known_hosts_path, key_is_allowed, learn_known_hosts_path, known_hosts_path, HostKeyStatus};
use crate::host::{AuthMethod, Host};
use anyhow::{anyhow, Result};
use russh::client::{self, AuthResult, Handle};
use russh::keys::{
    load_secret_key,
    ssh_key::{HashAlg, PublicKey},
    PrivateKeyWithHashAlg,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// A first-seen host key needs the user's decision from the UI.
pub struct KeyPrompt {
    pub host: String,
    pub fingerprint: String,
    pub response: oneshot::Sender<bool>,
}

/// russh calls this during the handshake, before authentication.
pub struct ClientHandler {
    host: String,
    port: u16,
    /// Overrides the app-wide known_hosts file. Used by integration tests so
    /// parallel connections do not share one mutable trust store.
    known_hosts: Option<PathBuf>,
    approval: Option<oneshot::Receiver<bool>>,
    notice: Option<mpsc::UnboundedSender<KeyPrompt>>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    fn check_server_key(
        &mut self,
        server_public_key: &PublicKey,
    ) -> impl std::future::Future<Output = std::result::Result<bool, Self::Error>> + Send {
        let path = self
            .known_hosts
            .clone()
            .map(Ok)
            .unwrap_or_else(known_hosts_path)
            .ok();
        let host = self.host.clone();
        let port = self.port;
        let key = server_public_key.clone();
        let mut approval = self.approval.take();
        let notice = self.notice.clone();

        async move {
            let status = match path {
                Some(ref path) => check_known_hosts_path(path, &host, port, &key)
                    .unwrap_or(HostKeyStatus::Changed),
                None => HostKeyStatus::Changed,
            };
            if status == HostKeyStatus::Unknown {
                if let Some(notice) = notice {
                    let (tx, rx) = oneshot::channel();
                    let prompt = KeyPrompt {
                        host: host.clone(),
                        fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
                        response: tx,
                    };
                    if notice.send(prompt).is_err() {
                        return Ok(false);
                    }
                    approval = Some(rx);
                }
            }
            let allowed = key_is_allowed(status, &mut approval).await.unwrap_or(false);
            if allowed && status == HostKeyStatus::Unknown {
                if let Some(path) = path {
                    if let Err(e) = learn_known_hosts_path(&path, &host, port, &key) {
                        log::warn!("could not learn host key for {host}:{port}: {e}");
                        return Ok(false);
                    }
                }
            }
            Ok(allowed)
        }
    }
}

pub struct SshSession {
    pub handle: Arc<Handle<ClientHandler>>,
    pub host: Host,
}

impl SshSession {
    /// `approval` is used only when the host key is seen for the first time.
    /// A changed key is refused before the receiver is touched.
    pub async fn connect(host: &Host, approval: oneshot::Receiver<bool>) -> Result<Self> {
        Self::connect_inner(host, None, Some(approval), None).await
    }

    /// Like `connect`, but sends unknown-key prompts to the UI instead of a
    /// pre-approved `oneshot`.
    pub async fn connect_with_notice(
        host: &Host,
        notice: mpsc::UnboundedSender<KeyPrompt>,
    ) -> Result<Self> {
        Self::connect_inner(host, None, None, Some(notice)).await
    }

    /// Like `connect`, but reads and learns host keys from `known_hosts`
    /// instead of the app-wide path. Intended for isolated integration tests.
    pub async fn connect_with_known_hosts(
        host: &Host,
        known_hosts: PathBuf,
        approval: oneshot::Receiver<bool>,
    ) -> Result<Self> {
        Self::connect_inner(host, Some(known_hosts), Some(approval), None).await
    }

    /// Like `connect_with_notice`, with an explicit known_hosts path.
    pub async fn connect_with_known_hosts_and_notice(
        host: &Host,
        known_hosts: PathBuf,
        notice: mpsc::UnboundedSender<KeyPrompt>,
    ) -> Result<Self> {
        Self::connect_inner(host, Some(known_hosts), None, Some(notice)).await
    }

    async fn connect_inner(
        host: &Host,
        known_hosts: Option<PathBuf>,
        approval: Option<oneshot::Receiver<bool>>,
        notice: Option<mpsc::UnboundedSender<KeyPrompt>>,
    ) -> Result<Self> {
        let config = Arc::new(client::Config {
            keepalive_interval: Some(Duration::from_secs(15)),
            keepalive_max: 3,
            ..client::Config::default()
        });
        let handler = ClientHandler {
            host: host.address.clone(),
            port: host.port,
            known_hosts,
            approval,
            notice,
        };
        let mut handle = client::connect(config, (host.address.as_str(), host.port), handler)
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
            AuthResult::Success => {}
            AuthResult::Failure { .. } => {
                return Err(anyhow!(
                    "server rejected authentication for {}@{}",
                    host.username,
                    host.address
                ));
            }
        }

        Ok(Self {
            handle: Arc::new(handle),
            host: host.clone(),
        })
    }

    pub async fn open_channel(&self) -> Result<russh::Channel<client::Msg>> {
        self.handle
            .channel_open_session()
            .await
            .map_err(|e| anyhow!("could not open SSH channel: {e}"))
    }
}
