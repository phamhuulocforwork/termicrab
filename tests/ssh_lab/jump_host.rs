//! Jump-host support is `Unsupported` in the app: `Host` has no jump field and
//! `SshSession` has no chained transport. The test below only proves that the
//! Docker topology can be traversed with OpenSSH itself, using strict host-key
//! verification on both hops. It is not an app-level test.

use anyhow::Result;
use std::process::Command;

use crate::common::Lab;

#[tokio::test]
#[ignore]
async fn infrastructure_jump_host_reaches_the_internal_server() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let output = Command::new("ssh")
        .args([
            "-i".to_string(),
            lab.client_key().display().to_string(),
            "-o".to_string(),
            "IdentitiesOnly=yes".to_string(),
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "-o".to_string(),
            "StrictHostKeyChecking=yes".to_string(),
            "-o".to_string(),
            format!("UserKnownHostsFile={}", lab.known_hosts().display()),
            "-o".to_string(),
            "ConnectTimeout=5".to_string(),
            "-o".to_string(),
            "LogLevel=ERROR".to_string(),
            "-o".to_string(),
            format!("ProxyCommand={}", lab.jump_proxy_command()),
            "internaluser@internal-ssh".to_string(),
            "echo INTERNAL_REACHED".to_string(),
        ])
        .output()?;
    assert!(
        output.status.success(),
        "jump host failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("INTERNAL_REACHED"));
    Ok(())
}
