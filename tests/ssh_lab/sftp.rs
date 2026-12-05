//! SFTP against OpenSSH's internal-sftp subsystem, including permissions,
//! large files, cancellation cleanup and private-directory mutations.

use anyhow::Result;
use std::path::Path;
use termicrab::ssh::sftp::SftpClient;
use tokio_util::sync::CancellationToken;

use crate::common::{Lab, TempDir};

async fn sftp(lab: &Lab, user: &str) -> Result<SftpClient> {
    let session = lab.connect(user, lab.pubkey_auth()).await?;
    SftpClient::open(session.handle.clone()).await
}

#[tokio::test]
#[ignore]
async fn lists_seeded_files() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let client = sftp(&lab, "sftpuser").await?;
    let names: Vec<String> = client
        .list_dir("/home/sftpuser")
        .await?
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert!(names.iter().any(|name| name == "hello.txt"));
    assert!(names.iter().any(|name| name == "large-8mb.bin"));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn reads_eight_megabyte_file_in_ranges() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let client = sftp(&lab, "sftpuser").await?;
    let ranges: Vec<(u64, usize)> = (0..4)
        .map(|index| (index * 2 * 1024 * 1024, 2 * 1024 * 1024))
        .collect();
    let chunks = client
        .read_ranges_parallel("large-8mb.bin", &ranges, 4)
        .await?;
    let bytes: Vec<u8> = chunks.concat();
    assert_eq!(bytes.len(), 8 * 1024 * 1024);
    assert!(bytes.iter().all(|byte| *byte == b'B'));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn private_directory_roundtrip() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-sftp");
    let client = sftp(&lab, "sftpuser").await?;
    let dir = format!("roundtrip-{}", uuid::Uuid::new_v4());
    client.create_dir(&dir).await?;

    let local = temp.path().join("upload.bin");
    let data: Vec<u8> = (0..256 * 1024).map(|index| (index % 251) as u8).collect();
    std::fs::write(&local, &data)?;
    let source = format!("{dir}/uploaded.bin");
    client
        .upload(&local, &source, |_| {}, CancellationToken::new())
        .await?;
    assert_eq!(client.metadata(&source).await?.len as usize, data.len());

    let target = format!("{dir}/renamed.bin");
    client.rename(&source, &target).await?;
    assert!(client.metadata(&source).await.is_err());
    assert!(client
        .list_dir(&dir)
        .await?
        .iter()
        .any(|entry| entry.name == "renamed.bin"));

    let downloaded = temp.path().join("downloaded.bin");
    client
        .download(&target, &downloaded, |_| {}, CancellationToken::new())
        .await?;
    assert_eq!(std::fs::read(&downloaded)?, data);

    client.remove_file(&target).await?;
    client.remove_dir(&dir).await?;
    assert!(client.metadata(&dir).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn permission_denied_outside_the_sftp_home() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-denied");
    let client = sftp(&lab, "sftpuser").await?;

    let local = temp.path().join("denied.bin");
    std::fs::write(&local, b"must not be written")?;
    assert!(
        client
            .upload(&local, "/srv/readonly/denied.bin", |_| {}, CancellationToken::new())
            .await
            .is_err(),
        "a read-only directory must reject uploads"
    );
    assert!(
        client
            .download("/root/secret.txt", &temp.path().join("secret.txt"), |_| {}, CancellationToken::new())
            .await
            .is_err(),
        "root-only files must not be readable by sftpuser"
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn cancelled_upload_leaves_no_remote_target() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-cancel-upload");
    let client = sftp(&lab, "sftpuser").await?;
    let local = temp.path().join("source.bin");
    std::fs::write(&local, vec![b'z'; 1024 * 1024])?;
    let remote = format!("cancel-upload-{}.bin", uuid::Uuid::new_v4());

    let token = CancellationToken::new();
    token.cancel();
    assert!(client
        .upload(&local, &remote, |_| {}, token)
        .await
        .is_err());
    assert!(client.metadata(&remote).await.is_err());
    assert!(
        client
            .metadata(&format!("{remote}.termicrab-partial"))
            .await
            .is_err(),
        "the staging file must be removed after cancellation"
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn cancelled_download_leaves_no_local_partial() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-cancel-download");
    let client = sftp(&lab, "sftpuser").await?;
    let local = temp.path().join("source.bin");
    std::fs::write(&local, vec![b'q'; 1024 * 1024])?;
    let remote = format!("cancel-download-{}.bin", uuid::Uuid::new_v4());
    client
        .upload(&local, &remote, |_| {}, CancellationToken::new())
        .await?;

    let target = temp.path().join("target.bin");
    let token = CancellationToken::new();
    token.cancel();
    assert!(client
        .download(&remote, &target, |_| {}, token)
        .await
        .is_err());
    assert!(!target.exists());
    assert!(!Path::new(&format!(
        "{}/target.termicrab-partial",
        temp.path().display()
    ))
    .exists());
    Ok(())
}
