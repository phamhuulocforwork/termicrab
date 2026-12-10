//! Connection setup against the real OpenSSH primary server.

use anyhow::Result;
use termicrab::host::{AuthMethod, Host};

use crate::common::Lab;

#[tokio::test]
#[ignore]
async fn public_key_login_opens_a_channel() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let session = lab.connect("testuser", lab.pubkey_auth()).await?;
    let channel = session.open_channel().await?;
    channel.close().await?;
    Ok(())
}

#[tokio::test]
#[ignore]
async fn password_login_opens_a_channel() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let session = lab
        .connect("testuser", lab.password_auth("testuser"))
        .await?;
    let channel = session.open_channel().await?;
    channel.close().await?;
    Ok(())
}

#[tokio::test]
#[ignore]
async fn wrong_password_is_rejected() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let result = lab
        .connect(
            "testuser",
            AuthMethod::Password(termicrab::secret::SecretString::new("definitely-wrong")),
        )
        .await;
    assert!(result.is_err(), "a wrong password must not authenticate");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn unreachable_server_is_reported() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let host = Host::new("unused", "127.0.0.1", 1, "testuser", lab.pubkey_auth());
    let result = lab.connect_to(&host, lab.known_hosts()).await;
    assert!(result.is_err(), "a closed port must not produce a session");
    Ok(())
}
