//! Integration tests against a throwaway local sshd. All are #[ignore]d:
//! run with `cargo test --test ssh_integration -- --ignored`.

use anyhow::{anyhow, Result};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use termicrab::host::{AuthMethod, Host};
use termicrab::ssh::known_hosts::{learn_known_hosts_path, known_hosts_path};
use termicrab::ssh::session::SshSession;
use tokio::sync::oneshot;

static SSHD_LOCK: Mutex<()> = Mutex::new(());

pub struct Sshd {
    dir: PathBuf,
    child: Child,
}

impl Sshd {
    /// Start a throwaway sshd on 127.0.0.1:2222 with key-based auth.
    pub fn start() -> Result<Self> {
        Self::start_with("")
    }

    /// `extra_config` is appended to sshd_config; PTY tests use it to force a
    /// clean shell without the developer's interactive startup files.
    pub fn start_with(extra_config: &str) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("termicrab-sshd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        let host_key = dir.join("host_key");
        let client_key = dir.join("client_key");
        for (path, name) in [(&host_key, "host"), (&client_key, "client")] {
            let status = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-f"])
                .arg(path)
                .args(["-N", "", "-C", name])
                .status()?;
            if !status.success() {
                return Err(anyhow!("ssh-keygen failed"));
            }
        }
        let authorized = dir.join("authorized_keys");
        std::fs::copy(client_key.with_extension("pub"), &authorized)?;

        let config = dir.join("sshd_config");
        std::fs::write(
            &config,
            format!(
                "Port 2222\nListenAddress 127.0.0.1\nHostKey {}\nPidFile none\n\
                 UsePAM no\nStrictModes no\nPasswordAuthentication yes\nPubkeyAuthentication yes\n\
                 PermitRootLogin no\nAllowUsers {}\nAuthorizedKeysFile {}\n\
                 Subsystem sftp internal-sftp\nLogLevel ERROR\n{}\n",
                host_key.display(),
                whoami(),
                authorized.display(),
                extra_config
            ),
        )?;

        let child = Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(&config)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if TcpStream::connect("127.0.0.1:2222").is_ok() {
                break;
            }
            if Instant::now() > deadline {
                return Err(anyhow!("sshd did not start"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(Self { dir, child })
    }

    pub fn host(&self) -> Host {
        Host::new(
            "local",
            "127.0.0.1",
            2222,
            whoami(),
            AuthMethod::PrivateKey {
                path: self.dir.join("client_key").display().to_string(),
                passphrase: None,
            },
        )
    }

    pub fn data_dir(&self) -> PathBuf {
        self.dir.join("data")
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn whoami() -> String {
    std::env::var("USER").unwrap_or_else(|_| "root".into())
}

#[tokio::test]
#[ignore]
async fn connects_and_refuses_changed_key() -> Result<()> {
    let _guard = SSHD_LOCK.lock().unwrap();
    let sshd = Sshd::start()?;
    std::env::set_var("XDG_DATA_HOME", &sshd.data_dir());
    let host = sshd.host();

    let (tx, rx) = oneshot::channel();
    tx.send(true).map_err(|_| anyhow!("approval channel closed"))?;
    let session = SshSession::connect(&host, rx).await?;
    assert!(session.open_channel().await.is_ok());
    assert!(known_hosts_path()?.exists(), "the first key must have been learned");

    // Pretend the host now presents a different key: the connection must be
    // refused without asking the user to approve it.
    use rand::rngs::OsRng;
    use russh::keys::{ssh_key::Algorithm, PrivateKey};
    let fake = PrivateKey::random(&mut OsRng, Algorithm::Ed25519)
        .unwrap()
        .public_key()
        .clone();
    let tmp = sshd.dir.join("fake_known_hosts");
    learn_known_hosts_path(&tmp, "127.0.0.1", 2222, &fake)?;
    std::fs::copy(&tmp, known_hosts_path()?)?;

    let (_tx, rx) = oneshot::channel();
    assert!(SshSession::connect(&host, rx).await.is_err());
    Ok(())
}

async fn recv_until(pty: &mut termicrab::ssh::pty::Pty, needle: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !out.windows(needle.len()).any(|w| w == needle) {
        if tokio::time::Instant::now() > deadline {
            return Err(anyhow!("timeout waiting for {:?}, got {:?}", needle, out));
        }
        match tokio::time::timeout(Duration::from_secs(8), pty.recv()).await {
            Ok(Some(chunk)) => out.extend_from_slice(&chunk),
            Ok(None) => return Err(anyhow!("PTY closed before {:?} arrived, got {:?}", needle, out)),
            Err(_) => return Err(anyhow!("PTY read timed out, got {:?}", out)),
        }
    }
    Ok(out)
}

/// Read past the login banner/MOTD until the shell prompt appears; commands
/// sent earlier are swallowed by startup programs reading stdin.
async fn drain_until_idle(pty: &mut termicrab::ssh::pty::Pty) -> Result<()> {
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !out.windows(2).any(|w| w == b"$ " || w == b"# ") {
        if tokio::time::Instant::now() > deadline {
            return Err(anyhow!("no shell prompt appeared, got {:?}", out));
        }
        match tokio::time::timeout(Duration::from_secs(5), pty.recv()).await {
            Ok(Some(chunk)) => out.extend_from_slice(&chunk),
            Ok(None) => return Err(anyhow!("PTY closed before the shell prompt")),
            Err(_) => return Err(anyhow!("timed out waiting for prompt, got {:?}", out)),
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn pty_runs_shell_and_resizes() -> Result<()> {
    let _guard = SSHD_LOCK.lock().unwrap();
    let sshd = Sshd::start_with(
        "ForceCommand /usr/bin/env -i HOME=/tmp PATH=/usr/bin:/bin /bin/sh\n",
    )?;
    std::env::set_var("XDG_DATA_HOME", &sshd.data_dir());
    let host = sshd.host();
    let (tx, rx) = oneshot::channel();
    tx.send(true).map_err(|_| anyhow!("approval channel closed"))?;
    let session = SshSession::connect(&host, rx).await?;

    let mut pty = termicrab::ssh::pty::Pty::open(&session.handle, 80, 24).await?;
    drain_until_idle(&mut pty).await?;
    pty.write(b"printf 'hello\\n'\n").await?;
    let out = recv_until(&mut pty, b"hello").await?;
    assert!(String::from_utf8_lossy(&out).contains("hello"));

    // Echo of `stty size` may appear before the command output; both lines
    // are matched by the same needle.
    pty.resize(100, 30).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    pty.write(b"stty size\n").await?;
    let out = recv_until(&mut pty, b"30 100").await?;
    assert!(String::from_utf8_lossy(&out).contains("30 100"));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn pty_output_is_not_newline_munged() -> Result<()> {
    let _guard = SSHD_LOCK.lock().unwrap();
    let sshd = Sshd::start_with(
        "ForceCommand /usr/bin/env -i HOME=/tmp PATH=/usr/bin:/bin /bin/sh\n",
    )?;
    std::env::set_var("XDG_DATA_HOME", &sshd.data_dir());
    let host = sshd.host();
    let (tx, rx) = oneshot::channel();
    tx.send(true).map_err(|_| anyhow!("approval channel closed"))?;
    let session = SshSession::connect(&host, rx).await?;

    let mut pty = termicrab::ssh::pty::Pty::open(&session.handle, 80, 24).await?;
    drain_until_idle(&mut pty).await?;
    pty.write(b"printf 'a\\nb\\n'\n").await?;
    let out = recv_until(&mut pty, b"a\r\nb").await?;
    assert!(out.windows(b"a\r\nb".len()).any(|w| w == b"a\r\nb"), "raw PTY output was rewritten: {:?}", out);
    Ok(())
}
