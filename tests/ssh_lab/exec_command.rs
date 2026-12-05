//! Remote command execution through raw russh channels.
//!
//! The app has no exec API yet; these tests exercise the same `SshSession`
//! channel used by PTY and SFTP, against OpenSSH's exec subsystem.

use anyhow::Result;
use std::time::Duration;

use crate::common::{exec, exec_with_timeout, Lab};

#[tokio::test]
#[ignore]
async fn exec_returns_stdout_stderr_and_status() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let session = lab.connect("testuser", lab.pubkey_auth()).await?;
    let output = exec(
        &session,
        "printf 'exec-ok\\n'; printf 'exec-warn\\n' >&2; exit 7",
    )
    .await?;
    assert!(String::from_utf8_lossy(&output.stdout).contains("exec-ok"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("exec-warn"));
    assert_eq!(output.exit_status, Some(7));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn exec_handles_one_megabyte_of_output() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let session = lab.connect("testuser", lab.pubkey_auth()).await?;
    let output = exec(
        &session,
        "head -c 1048576 /dev/zero | tr '\\000' 'L'",
    )
    .await?;
    assert_eq!(output.stdout.len(), 1024 * 1024);
    assert!(output.stdout.iter().all(|byte| *byte == b'L'));
    assert_eq!(output.exit_status, Some(0));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn exec_timeout_does_not_destroy_the_session() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let session = lab.connect("testuser", lab.pubkey_auth()).await?;
    assert!(
        exec_with_timeout(&session, "sleep 30", Duration::from_secs(2))
            .await
            .is_err(),
        "a long-running command must be bounded by the test timeout"
    );
    let output = exec(&session, "printf 'session-alive'").await?;
    assert!(String::from_utf8_lossy(&output.stdout).contains("session-alive"));
    Ok(())
}
