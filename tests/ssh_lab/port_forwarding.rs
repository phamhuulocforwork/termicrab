//! Port forwarding is `Unsupported` in the app: no `Host` field, no russh
//! direct-tcpip / tcpip-forward call and no UI to configure listeners.
//!
//! The lab still verifies the infrastructure with OpenSSH's `ssh -L` plus
//! `curl` in `scripts/healthcheck.sh` ("HTTP response via local port
//! forwarding" and "forwarding to a closed target port fails"). No fake
//! app-level test is added here.
