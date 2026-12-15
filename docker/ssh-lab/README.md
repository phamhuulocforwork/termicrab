# SSH Integration Testing Lab

SSH lab using Docker Compose to test `termicrab` against **real OpenSSH** (9.7_p1 on Alpine 3.20), with no mocks. The lab runs entirely on `127.0.0.1` and uses throwaway keys and passwords that exist only for testing.

## 1. Scope

The lab verifies the flows the client currently supports:

- Authentication with a password and with a private key.
- Rejecting/untrusting an unknown or changed host key; the fingerprint confirmation flow through `known_hosts`.
- Exec over a channel, interactive PTY shell and resize.
- SFTP: listing, ranged byte reads (8 MB file), create/delete/rename, permission denied, cancelled transfer leaving no temp files.
- Reconnect after connection loss (session close, TCP proxy kill, container restart - optional).
- Network plumbing: primary → HTTP through local forwarding, bastion → internal (ProxyJump), internal not directly reachable from the host.

Features **not yet in the app** (`port forwarding`, `SOCKS proxy`, `jump host`) are not faked into tests. They are only verified at the infrastructure level by `scripts/healthcheck.sh`; the corresponding Rust tests are `Unsupported` documentation. See section 9.

## 2. Requirements

- Docker 29.x and Docker Compose 5.x (tested); images are pinned by digest, never `latest`.
- Host commands: `ssh`, `ssh-keygen`, `sftp`, `curl`, `wget`, `nc`, `getent`, `python3`.
- Rust 1.85+ to run the integration tests (tested with 1.99.1).
- shellcheck is not needed to run the lab. No real network or credentials are used.

## 3. Architecture

| Service | Role | Network | Host port |
| --- | --- | --- | --- |
| `primary-ssh` | main sshd: password + pubkey, shell, exec, SFTP, forwarding | `lab-edge`, `lab-dmz` | `127.0.0.1:2222` |
| `bastion` | relay sshd, allows forwarding | `lab-edge`, `lab-internal` | `127.0.0.1:2223` |
| `internal-ssh` | inner sshd, **not** published, **no** forwarding | `lab-internal` (`internal: true`) | none |
| `http-target` | nginx returning the string `termicrab-ssh-lab-http-ok` | `lab-dmz`, `lab-internal` | none |

`lab-internal` is an `internal: true` bridge: no gateway, no publishing. HTTP is reachable only from primary/bastion/internal through Docker DNS.

Accounts (passwords live in `.env`, generated from `.env.example`):

| User | Login | Used for |
| --- | --- | --- |
| `testuser` | password + pubkey | shell, exec, forwarding |
| `sftpuser` | password + pubkey | SFTP, 1 MB/8 MB sample files |
| `restricteduser` | password + pubkey | forced into `internal-sftp`, no shell/exec |
| `noauthuser` | no valid method | exercising the authentication-rejection path |
| `jumpuser` | password + pubkey | bastion only |
| `internaluser` | password + pubkey | internal only, reached through the bastion |

Every user receives `keys/client_ed25519.pub` as `authorized_keys`. The lab's client key and host keys are generated locally and mounted read-only; sshd copies the host key into `/etc/ssh` with `600` permissions at startup.

## 4. Quick start

From the repository root:

```sh
make ssh-lab-up       # generate keys (if missing) + docker compose up -d --build + wait for 4 healthy services
make ssh-lab-health   # 11 end-to-end checks
make ssh-lab-test     # Rust integration test (skips if the lab is not ready)
```

Or directly:

```sh
bash docker/ssh-lab/scripts/generate-keys.sh
docker compose -f docker/ssh-lab/compose.yaml up -d --build
bash docker/ssh-lab/scripts/healthcheck.sh
cargo test --test ssh_lab -- --ignored
```

Stop/clean up:

```sh
make ssh-lab-down                 # compose down --remove-orphans, keeps keys/fixtures
make ssh-lab-reset ARGS=--yes     # down -v + delete the lab's keys, fixtures, .env
```

`initialize.sh` uses a `compose ps` loop with backoff to wait for the 4 services to be `healthy` (up to 180 seconds); it never uses a fixed `sleep` as a success condition.

## 5. Keys, fixtures and configuration

`scripts/generate-keys.sh` creates the following inside `docker/ssh-lab/`:

- `keys/client_ed25519{,.pub}` — client private key (chmod 600, **not committed**).
- `keys/primary_host_key{,.pub}`, `keys/bastion_host_key{,.pub}`, `keys/internal_host_key{,.pub}` — per-server host keys.
- `.env` — copied from `.env.example` if missing; adjust ports/passwords there.
- `fixtures/known_hosts` — 3 lines: `[127.0.0.1]:2222`, `[127.0.0.1]:2223`, `internal-ssh`.
- `fixtures/known_hosts.bastion` — only the bastion line.

Use `--force` to regenerate every key (this changes host keys, so fixtures must be regenerated too). These files are ignored by the root `.gitignore` and the lab's own `.gitignore`.

Manual SSH check:

```sh
cd docker/ssh-lab
ssh -i keys/client_ed25519 -o StrictHostKeyChecking=yes \
    -o UserKnownHostsFile=fixtures/known_hosts \
    -p "${LAB_PRIMARY_PORT:-2222}" testuser@127.0.0.1 'echo OK'

ssh -i keys/client_ed25519 -o IdentitiesOnly=yes -o BatchMode=yes \
    -o StrictHostKeyChecking=yes -o UserKnownHostsFile=fixtures/known_hosts \
    -o "ProxyCommand=ssh -i keys/client_ed25519 -o IdentitiesOnly=yes -o BatchMode=yes \
      -o StrictHostKeyChecking=yes -o UserKnownHostsFile=fixtures/known_hosts \
      -W '[%h]:%p' -p 2223 jumpuser@127.0.0.1" \
    internaluser@internal-ssh 'echo JUMP_OK'
```

Note: `ssh -J` does **not** pass `-i`/`-o UserKnownHostsFile` down to the proxy process, so the proxy child reads `~/.ssh/known_hosts` and fails verification. The lab uses an explicit `ProxyCommand` to keep host-key checking on both hops; never use `StrictHostKeyChecking=no`.

## 6. Scripts and Makefile

| Command | Effect |
| --- | --- |
| `make ssh-lab-keys` | generate keys/fixtures only |
| `make ssh-lab-up` | `initialize.sh`: generate keys + build + wait for healthy |
| `make ssh-lab-down` | stop containers, keep data/keys |
| `make ssh-lab-reset ARGS=--yes` | stop + remove volumes + delete keys/fixtures/.env |
| `make ssh-lab-ps` | service status |
| `make ssh-lab-logs` | Compose logs (follow) |
| `make ssh-lab-health` | 11-point smoke check |
| `make ssh-lab-test` | `cargo test --test ssh_lab -- --ignored` |
| `make ssh-lab-test-all` | up → health → test |

`reset.sh` does nothing destructive without `--yes`; with `--yes` it only deletes inside `docker/ssh-lab/` (it checks that the path ends with `/docker/ssh-lab`).

## 7. Rust integration tests

The tests live in `tests/ssh_lab/main.rs` and the modules in the same directory. Cargo only accepts `tests/<dir>/main.rs`, so they run under the target name `ssh_lab`. Every test is `#[ignore]`d so it does not run in a normal `cargo test`.

```sh
cargo test --test ssh_lab -- --ignored                    # run serially if you want readable logs
cargo test --test ssh_lab -- --ignored --test-threads=1 --nocapture
TERMICRAB_SSH_LAB_REQUIRE=1 cargo test --test ssh_lab -- --ignored   # CI: fail when the lab is missing
TERMICRAB_LAB_MUTATE=1 cargo test --test ssh_lab -- --ignored        # allow container restarts
```

Behavior when the lab is not running: `Lab::acquire()` polls the TCP port for 5 seconds, checks keys + fixtures, then performs a real russh login as `testuser`. If the lab is not ready, the test prints `SKIP: ...` and returns success. With `TERMICRAB_SSH_LAB_REQUIRE=1` the test panics instead of skipping - meant for CI.

Modules:

- `connection` — pubkey/password login, wrong password rejected, nonexistent port.
- `authentication` — `noauthuser` rejected, `restricteduser` cannot run a shell, bastion login.
- `host_verification` — fixture trusts the real key; a changed key is rejected without sending a prompt; an unknown key is approved through the notice channel; no approval means no connection.
- `exec_command` — stdout/stderr/exit code, 1 MB output, timeout does not corrupt the session.
- `interactive_shell` — open an 80x24 PTY, resize to 100x30, read `stty size`.
- `sftp` — sample files, 8 MB read in 4 ranges, roundtrip in a dedicated directory, permission denied, cancelled transfer leaves no `.termicrab-partial`.
- `reconnection` — reconnect after a dropped session, after a TCP proxy kill, after a primary restart (only with `TERMICRAB_LAB_MUTATE=1`).
- `lab_infra` — internal is not published and does not resolve from the host.
- `jump_host` — verifies jump infrastructure with OpenSSH; states clearly that the app does not support jump hosts yet.
- `port_forwarding`, `socks_proxy` — doc comment `Unsupported` only.

Tests use a per-`uuid` SFTP directory, their own timeouts, and clean up with `Drop`. `src/ssh/session.rs` additionally exposes `connect_with_known_hosts*` functions so tests can pass their own fixtures; the app's default behavior is unchanged.

**Port collision:** `tests/ssh_integration.rs` (older tests that spin up a temporary sshd) also uses `127.0.0.1:2222`. Do not run both suites at once; to change the port, adjust `LAB_PRIMARY_PORT` in `docker/ssh-lab/.env`, regenerate keys and restart the lab.

## 8. Troubleshooting

- `compose ps` never shows `healthy`: check `make ssh-lab-logs`. Make sure ports 2222/2223 are free (`ss -ltnp`) and keys were generated.
- `Host key verification failed`: make sure you use `fixtures/known_hosts` (not `~/.ssh/known_hosts`) and did not change the port after generating the fixtures; rerun `generate-keys.sh` if needed.
- ProxyJump fails even though the bastion login works: use the explicit `ProxyCommand` from section 5; `-J` does not inherit `-i`/`UserKnownHostsFile`.
- `check_known_hosts_path` returns `Changed` even though the fingerprint matches: when reading a key from a `.pub` file with `PublicKey::from_openssh`, call `key.set_comment("")` because `russh` compares the comment too, while server host keys have none.
- Test prints `SKIP`: the lab is not running or `.env`/keys/fixtures are missing; run `make ssh-lab-up`. Use `TERMICRAB_SSH_LAB_REQUIRE=1` to turn skips into failures.
- `ssh_lab` build errors right after editing source (stale CLI/file): remove stale artifacts with `cargo clean -p termicrab` or `touch src/ssh/session.rs` and rebuild.

## 9. Security and limitations

- Only `127.0.0.1` is published; no `network_mode: host`, no `privileged`, no Docker socket mount.
- Images are pinned by digest; passwords/keys are test-only, never reused outside the lab, and private keys are never committed.
- Host-key verification is always on; `StrictHostKeyChecking=no` is never used. Health checks use real checks + polling instead of fixed sleeps; reset deletes with a path check and requires `--yes`.
- The app currently **does not support** port forwarding, SOCKS proxy, jump hosts, keyboard-interactive/2FA, or agent forwarding. The lab verifies forwarding/jump infrastructure with OpenSSH, but there are no app-API tests for those features - a deliberate limitation, not a \"supported\" result.
- The GUI is not verified; automatic reconnect does not exist yet (there is a Reconnect button in the UI).
