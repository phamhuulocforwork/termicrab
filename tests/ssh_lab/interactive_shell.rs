//! Interactive PTY shell against OpenSSH.

use anyhow::Result;
use std::time::Duration;
use termicrab::ssh::pty::Pty;

use crate::common::{drain_until_prompt, recv_until, Lab};

#[tokio::test]
#[ignore]
async fn pty_runs_a_shell_and_resizes() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let session = lab.connect("testuser", lab.pubkey_auth()).await?;
    let pty = Pty::open(&session.handle, 80, 24).await?;
    drain_until_prompt(&pty).await?;

    pty.write(b"stty size\n").await?;
    let out = recv_until(&pty, b"24 80", Duration::from_secs(10)).await?;
    assert!(String::from_utf8_lossy(&out).contains("24 80"));

    pty.resize(100, 30).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    pty.write(b"stty size\n").await?;
    let out = recv_until(&pty, b"30 100", Duration::from_secs(10)).await?;
    assert!(String::from_utf8_lossy(&out).contains("30 100"));
    Ok(())
}
