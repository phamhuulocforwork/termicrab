//! Host-key verification against the generated lab fixtures. No test ever
//! disables verification: changed keys are refused and unknown keys require a
//! real UI-style approval through the notice channel.

use anyhow::{anyhow, Result};
use rand::rngs::OsRng;
use russh::keys::ssh_key::{Algorithm, HashAlg, PublicKey};
use russh::keys::PrivateKey;
use std::time::Duration;
use termicrab::ssh::known_hosts::{check_known_hosts_path, HostKeyStatus};
use termicrab::ssh::session::SshSession;

use crate::common::{notice_sender, Lab, TempDir};

fn primary_key(lab: &Lab) -> Result<PublicKey> {
    let text = std::fs::read_to_string(lab.primary_host_public_key())?;
    let mut key = PublicKey::from_openssh(text.trim())?;
    // russh compares full PublicKey values, including the comment. The server
    // key has no comment, so drop the one from the generated .pub file.
    key.set_comment("");
    Ok(key)
}

#[tokio::test]
#[ignore]
async fn fixture_trusts_the_real_primary_host_key() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let status = check_known_hosts_path(
        &lab.known_hosts(),
        "127.0.0.1",
        lab.primary_port,
        &primary_key(&lab)?,
    )?;
    assert_eq!(status, HostKeyStatus::Known);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn changed_key_is_refused_without_a_prompt() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-changed-key");
    let path = temp.path().join("known_hosts");
    let fake = PrivateKey::random(&mut OsRng, Algorithm::Ed25519)?
        .public_key()
        .clone();
    termicrab::ssh::known_hosts::learn_known_hosts_path(
        &path,
        "127.0.0.1",
        lab.primary_port,
        &fake,
    )?;

    let (tx, mut rx) = notice_sender();
    let host = lab.primary_host("testuser", lab.pubkey_auth());
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        SshSession::connect_with_known_hosts_and_notice(&host, path, tx),
    )
    .await
    .map_err(|_| anyhow!("changed-key connection hung instead of failing"))?;
    let err = match result {
        Err(error) => error,
        Ok(_) => panic!("a changed host key must be refused"),
    };
    assert!(
        err.downcast_ref::<termicrab::ssh::HostKeyChanged>().is_some(),
        "a changed host key must be reported as HostKeyChanged, got {err}"
    );
    assert!(
        rx.try_recv().is_err(),
        "a changed host key must never produce a user prompt"
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn unknown_key_is_approved_through_the_notice_channel() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-unknown-key");
    let path = temp.path().join("known_hosts");
    let expected = primary_key(&lab)?.fingerprint(HashAlg::Sha256).to_string();

    let (tx, mut rx) = notice_sender();
    let host = lab.primary_host("testuser", lab.pubkey_auth());
    let connecting = tokio::spawn(async move {
        SshSession::connect_with_known_hosts_and_notice(&host, path.clone(), tx).await
    });
    let prompt = tokio::time::timeout(Duration::from_secs(15), rx.recv())
        .await
        .map_err(|_| anyhow!("no host-key prompt was emitted"))?
        .ok_or_else(|| anyhow!("notice channel closed before the prompt"))?;
    assert_eq!(prompt.fingerprint, expected);
    prompt
        .response
        .send(true)
        .map_err(|_| anyhow!("prompt response channel closed"))?;

    let session = tokio::time::timeout(Duration::from_secs(15), connecting)
        .await
        .map_err(|_| anyhow!("approved connection timed out"))???;
    assert!(session.open_channel().await.is_ok());

    let status = check_known_hosts_path(
        &temp.path().join("known_hosts"),
        "127.0.0.1",
        lab.primary_port,
        &primary_key(&lab)?,
    )?;
    assert_eq!(status, HostKeyStatus::Known, "approved key must be learned");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn unknown_key_without_approval_is_never_accepted() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-no-approval");
    let path = temp.path().join("known_hosts");
    let (tx, _rx) = notice_sender();
    let host = lab.primary_host("testuser", lab.pubkey_auth());
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        SshSession::connect_with_known_hosts_and_notice(&host, path, tx),
    )
    .await;
    assert!(
        result.is_err(),
        "an unapproved first-seen key must not yield a session"
    );
    Ok(())
}
