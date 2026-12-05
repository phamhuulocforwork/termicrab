//! Manual reconnection after a dropped transport. The app exposes a Reconnect
//! button but no automatic reconnect, so each test rebuilds the session.

use anyhow::Result;
use termicrab::host::Host;

use crate::common::{exec, known_hosts_for_port, restart_primary, Lab, TcpProxy, TempDir};

#[tokio::test]
#[ignore]
async fn reconnect_after_session_drop() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    for _ in 0..2 {
        let session = lab.connect("testuser", lab.pubkey_auth()).await?;
        let output = exec(&session, "printf 'reconnected'").await?;
        assert!(String::from_utf8_lossy(&output.stdout).contains("reconnected"));
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn reconnect_after_transport_drop() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    let temp = TempDir::new("termicrab-lab-proxy");
    let mut proxy = TcpProxy::start(lab.primary_port).await?;
    let known = known_hosts_for_port(&lab, &temp, proxy.addr.port())?;
    let host = Host::new(
        "lab-proxy",
        "127.0.0.1",
        proxy.addr.port(),
        "testuser",
        lab.pubkey_auth(),
    );
    let session = lab.connect_to(&host, known).await?;
    let output = exec(&session, "printf 'first-leg'").await?;
    assert!(String::from_utf8_lossy(&output.stdout).contains("first-leg"));

    proxy.kill();

    // A fresh proxy and a fresh known_hosts entry: the app can reconnect once
    // the transport is available again, but does not do so on its own.
    let mut proxy = TcpProxy::start(lab.primary_port).await?;
    let known = known_hosts_for_port(&lab, &temp, proxy.addr.port())?;
    let host = Host::new(
        "lab-proxy-2",
        "127.0.0.1",
        proxy.addr.port(),
        "testuser",
        lab.pubkey_auth(),
    );
    let session = lab.connect_to(&host, known).await?;
    let output = exec(&session, "printf 'second-leg'").await?;
    assert!(String::from_utf8_lossy(&output.stdout).contains("second-leg"));
    proxy.kill();
    Ok(())
}

#[tokio::test]
#[ignore]
async fn reconnect_after_container_restart_when_opted_in() -> Result<()> {
    let Some(lab) = Lab::acquire().await else {
        return Ok(());
    };
    if !Lab::mutation_allowed() {
        println!("SKIP: container restart requires TERMICRAB_LAB_MUTATE=1");
        return Ok(());
    }
    restart_primary(&lab).await?;
    let session = lab.connect("testuser", lab.pubkey_auth()).await?;
    let output = exec(&session, "printf 'after-restart'").await?;
    assert!(String::from_utf8_lossy(&output.stdout).contains("after-restart"));
    Ok(())
}
