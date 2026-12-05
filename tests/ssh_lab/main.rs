//! Integration tests against the Docker Compose SSH lab in `docker/ssh-lab`.
//!
//! All tests are `#[ignore]`d so the default `cargo test` stays offline. Run:
//! `cargo test --test ssh_lab -- --ignored`. Tests skip themselves when the
//! lab is not up; `TERMICRAB_SSH_LAB_REQUIRE=1` turns that into a failure.

mod authentication;
mod common;
mod connection;
mod exec_command;
mod host_verification;
mod interactive_shell;
mod jump_host;
mod lab_infra;
mod port_forwarding;
mod reconnection;
mod sftp;
mod socks_proxy;
