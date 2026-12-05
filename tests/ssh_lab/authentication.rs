//! Authentication and per-user restrictions enforced by sshd.

use anyhow::Result;

use crate::common::{exec, Lab};

#[tokio::test]
#[ignore]
async fn noauthuser_is_rejected_by_every_method() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    assert!(
        lab.connect("noauthuser", lab.pubkey_auth()).await.is_err(),
        "public-key auth must be disabled for noauthuser"
    );
    assert!(
        lab.connect("noauthuser", lab.password_auth("noauthuser"))
            .await
            .is_err(),
        "password auth must be disabled for noauthuser"
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn restricteduser_cannot_run_a_shell() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let session = lab
        .connect("restricteduser", lab.pubkey_auth())
        .await?;
    if let Ok(output) = exec(&session, "printf SHELL_ALLOWED").await {
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("SHELL_ALLOWED"),
            "ForceCommand internal-sftp must replace the requested command"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn bastion_accepts_public_key_login() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let host = lab.bastion_host("jumpuser", lab.pubkey_auth());
    let session = lab.connect_to(&host, lab.known_hosts()).await?;
    let channel = session.open_channel().await?;
    channel.close().await?;
    Ok(())
}
