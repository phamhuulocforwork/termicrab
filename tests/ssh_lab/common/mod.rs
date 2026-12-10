//! Shared helpers for the Docker-based SSH lab integration tests.
//!
//! Every test first asks `Lab::acquire()` whether the lab is reachable. If it
//! is not, the test prints `SKIP:` and returns success; with
//! `TERMICRAB_SSH_LAB_REQUIRE=1` a missing lab is a hard failure instead.

use anyhow::{anyhow, Result};
use russh::ChannelMsg;
use std::collections::HashMap;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use termicrab::host::{AuthMethod, Host};
use termicrab::ssh::known_hosts::learn_known_hosts_path;
use termicrab::ssh::pty::Pty;
use termicrab::ssh::session::{KeyPrompt, SshSession};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const EXEC_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Lab {
    pub dir: PathBuf,
    pub primary_port: u16,
    pub bastion_port: u16,
    env: HashMap<String, String>,
}

impl Lab {
    /// Returns `None` when the lab is not running. `Some` only after both
    /// published ports answer and a real russh login succeeds.
    pub async fn acquire() -> Option<Self> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docker/ssh-lab");
        let env = read_env(&dir)?;
        let primary_port = parse_port(&env, "LAB_PRIMARY_PORT", 2222)?;
        let bastion_port = parse_port(&env, "LAB_BASTION_PORT", 2223)?;
        let lab = Self {
            dir,
            primary_port,
            bastion_port,
            env,
        };

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if TcpStream::connect(("127.0.0.1", primary_port)).is_ok()
                && TcpStream::connect(("127.0.0.1", bastion_port)).is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if TcpStream::connect(("127.0.0.1", primary_port)).is_err()
            || TcpStream::connect(("127.0.0.1", bastion_port)).is_err()
        {
            lab.unavailable("published SSH ports are not listening; run make ssh-lab-up");
            return None;
        }
        if !lab.known_hosts().exists() || !lab.client_key().exists() {
            lab.unavailable("lab keys or known_hosts are missing; run make ssh-lab-up");
            return None;
        }
        if lab.connect("testuser", lab.pubkey_auth()).await.is_err() {
            lab.unavailable("a real russh login to the primary server failed");
            return None;
        }
        Some(lab)
    }

    fn unavailable(&self, reason: &str) {
        if std::env::var_os("TERMICRAB_SSH_LAB_REQUIRE").is_some() {
            panic!("TERMICRAB_SSH_LAB_REQUIRE=1 but SSH Lab is unavailable: {reason}");
        }
        println!("SKIP: SSH Lab unavailable: {reason}");
    }

    pub fn known_hosts(&self) -> PathBuf {
        self.dir.join("fixtures/known_hosts")
    }

    pub fn client_key(&self) -> PathBuf {
        self.dir.join("keys/client_ed25519")
    }

    pub fn primary_host_public_key(&self) -> PathBuf {
        self.dir.join("keys/primary_host_key.pub")
    }

    pub fn password(&self, user: &str) -> String {
        let key = format!(
            "LAB_PASSWORD_{}",
            user.to_uppercase()
        );
        self.env
            .get(&key)
            .cloned()
            .unwrap_or_else(|| panic!("{key} is missing from the lab .env"))
    }

    pub fn pubkey_auth(&self) -> AuthMethod {
        AuthMethod::PrivateKey {
            path: self.client_key().display().to_string(),
            passphrase: None,
        }
    }

    pub fn password_auth(&self, user: &str) -> AuthMethod {
        AuthMethod::Password(termicrab::secret::SecretString::new(self.password(user)))
    }

    pub fn primary_host(&self, user: &str, auth: AuthMethod) -> Host {
        Host::new("lab-primary", "127.0.0.1", self.primary_port, user, auth)
    }

    pub fn bastion_host(&self, user: &str, auth: AuthMethod) -> Host {
        Host::new("lab-bastion", "127.0.0.1", self.bastion_port, user, auth)
    }

    pub async fn connect(&self, user: &str, auth: AuthMethod) -> Result<SshSession> {
        self.connect_to(&self.primary_host(user, auth), self.known_hosts())
            .await
    }

    pub async fn connect_to(&self, host: &Host, known_hosts: PathBuf) -> Result<SshSession> {
        let (tx, rx) = oneshot::channel();
        tx.send(true).map_err(|_| anyhow!("approval channel closed"))?;
        let expected = host.address.clone();
        tokio::time::timeout(
            CONNECT_TIMEOUT,
            SshSession::connect_with_known_hosts(host, known_hosts, rx),
        )
        .await
        .map_err(|_| anyhow!("connect to {expected} timed out"))?
    }

    /// Both hops keep strict host-key verification: `-J` does not forward
    /// `-i`/`-o` to its child, so an explicit ProxyCommand is used instead.
    pub fn jump_proxy_command(&self) -> String {
        format!(
            "ssh -i {key} -o IdentitiesOnly=yes -o BatchMode=yes \
             -o StrictHostKeyChecking=yes -o UserKnownHostsFile={known} \
             -o ConnectTimeout=5 -o LogLevel=ERROR \
             -W '[%h]:%p' -p {port} jumpuser@127.0.0.1",
            key = self.client_key().display(),
            known = self.known_hosts().display(),
            port = self.bastion_port,
        )
    }

    pub fn mutation_allowed() -> bool {
        std::env::var_os("TERMICRAB_LAB_MUTATE").is_some()
    }
}

fn read_env(dir: &Path) -> Option<HashMap<String, String>> {
    let text = std::fs::read_to_string(dir.join(".env")).ok()?;
    let mut map = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            map.insert(
                key.trim().to_string(),
                value.trim().trim_matches('"').to_string(),
            );
        }
    }
    Some(map)
}

fn parse_port(env: &HashMap<String, String>, key: &str, default: u16) -> Option<u16> {
    env.get(key)
        .map(|value| value.parse::<u16>().ok())
        .unwrap_or(Some(default))
}

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A known_hosts file that trusts the primary host key at an arbitrary local
/// port (used by the transparent-proxy reconnect test).
pub fn known_hosts_for_port(lab: &Lab, dir: &TempDir, port: u16) -> Result<PathBuf> {
    use russh::keys::ssh_key::PublicKey;
    let text = std::fs::read_to_string(lab.primary_host_public_key())?;
    let key = PublicKey::from_openssh(text.trim())?;
    let path = dir.path().join(format!("known_hosts_{port}"));
    learn_known_hosts_path(&path, "127.0.0.1", port, &key)?;
    Ok(path)
}

pub struct TcpProxy {
    pub addr: SocketAddr,
    task: Option<JoinHandle<()>>,
}

impl TcpProxy {
    pub async fn start(target_port: u16) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                let mut outbound = match tokio::net::TcpStream::connect(("127.0.0.1", target_port)).await {
                    Ok(stream) => stream,
                    Err(_) => continue,
                };
                tokio::spawn(async move {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                });
            }
        });
        Ok(Self {
            addr,
            task: Some(task),
        })
    }

    pub fn kill(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for TcpProxy {
    fn drop(&mut self) {
        self.kill();
    }
}

#[derive(Default, Debug)]
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_status: Option<u32>,
}

/// Run a command through a raw russh session channel. The app has no exec API
/// yet, so this exercises the underlying client transport directly.
pub async fn exec(session: &SshSession, command: &str) -> Result<ExecOutput> {
    exec_with_timeout(session, command, EXEC_TIMEOUT).await
}

pub async fn exec_with_timeout(
    session: &SshSession,
    command: &str,
    limit: Duration,
) -> Result<ExecOutput> {
    let mut channel = session.open_channel().await?;
    channel
        .exec(true, command)
        .await
        .map_err(|e| anyhow!("exec request failed: {e}"))?;
    let deadline = tokio::time::Instant::now() + limit;
    let mut output = ExecOutput::default();
    let mut eof = false;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(anyhow!("exec timed out: {command}"));
        }
        let message = tokio::time::timeout(remaining, channel.wait())
            .await
            .map_err(|_| anyhow!("exec timed out: {command}"))?;
        match message {
            Some(ChannelMsg::Data { data }) => output.stdout.extend_from_slice(&data),
            Some(ChannelMsg::ExtendedData { data, ext: 1 }) => {
                output.stderr.extend_from_slice(&data)
            }
            Some(ChannelMsg::ExitStatus { exit_status }) => {
                output.exit_status = Some(exit_status)
            }
            Some(ChannelMsg::Eof) => eof = true,
            Some(ChannelMsg::Close) => break,
            Some(_) => {}
            None => break,
        }
        if eof && output.exit_status.is_some() {
            break;
        }
    }
    let _ = channel.close().await;
    Ok(output)
}

pub async fn recv_until(pty: &Pty, needle: &[u8], limit: Duration) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + limit;
    while !out.windows(needle.len()).any(|window| window == needle) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(anyhow!("timeout waiting for {:?}; got {:?}", needle, out));
        }
        let chunk = tokio::time::timeout(remaining, pty.recv())
            .await
            .map_err(|_| anyhow!("timeout waiting for {:?}; got {:?}", needle, out))?
            .ok_or_else(|| anyhow!("PTY closed before {:?}; got {:?}", needle, out))?;
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Shell startup output is discarded until a prompt appears; commands sent
/// earlier can be swallowed by startup programs reading stdin.
pub async fn drain_until_prompt(pty: &Pty) -> Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut out = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(anyhow!("no shell prompt appeared; got {:?}", out));
        }
        let chunk = tokio::time::timeout(remaining, pty.recv())
            .await
            .map_err(|_| anyhow!("no shell prompt appeared; got {:?}", out))?
            .ok_or_else(|| anyhow!("PTY closed before the shell prompt"))?;
        out.extend_from_slice(&chunk);
        if out.windows(2).any(|window| window == b"$ " || window == b"# ") {
            return Ok(());
        }
    }
}

pub fn notice_sender() -> (
    mpsc::UnboundedSender<KeyPrompt>,
    mpsc::UnboundedReceiver<KeyPrompt>,
) {
    mpsc::unbounded_channel()
}

/// Runs `docker compose restart primary-ssh` only for explicitly opted-in runs.
pub async fn restart_primary(lab: &Lab) -> Result<()> {
    if !Lab::mutation_allowed() {
        println!("SKIP: container restart requires TERMICRAB_LAB_MUTATE=1");
        return Ok(());
    }
    let status = Command::new("docker")
        .args([
            "compose",
            "-f",
            "compose.yaml",
            "restart",
            "primary-ssh",
        ])
        .current_dir(&lab.dir)
        .status()?;
    if !status.success() {
        return Err(anyhow!("docker compose restart primary-ssh failed"));
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if TcpStream::connect(("127.0.0.1", lab.primary_port)).is_ok()
            && lab.connect("testuser", lab.pubkey_auth()).await.is_ok()
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err(anyhow!("primary-ssh did not come back after restart"))
}
