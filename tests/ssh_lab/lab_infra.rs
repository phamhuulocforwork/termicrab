//! Checks on the lab topology itself: internal services must not leak to the
//! host even though the bastion can reach them from inside Docker.

use anyhow::Result;
use std::net::TcpStream;
use std::process::Command;

use crate::common::Lab;

#[tokio::test]
#[ignore]
async fn internal_target_is_not_published_or_resolvable_on_the_host() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let unpublished_port = lab.bastion_port + 1;
    assert!(
        TcpStream::connect(("127.0.0.1", unpublished_port)).is_err(),
        "internal-ssh must not be published on the host"
    );
    let resolved = Command::new("getent").args(["hosts", "internal-ssh"]).output()?;
    assert!(
        !resolved.status.success(),
        "internal-ssh must not resolve on the host"
    );
    Ok(())
}
