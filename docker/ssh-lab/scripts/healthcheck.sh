#!/usr/bin/env bash
# End-to-end smoke check of the running lab. Exits non-zero on any failure.
# Host key verification is ALWAYS on; no StrictHostKeyChecking=no anywhere.
set -euo pipefail

LAB_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$LAB_DIR"
# shellcheck disable=SC1091
set -a; . ./.env; set +a

PRIMARY_PORT="${LAB_PRIMARY_PORT:-2222}"
BASTION_PORT="${LAB_BASTION_PORT:-2223}"
KEY="keys/client_ed25519"
KNOWN_HOSTS="fixtures/known_hosts"
SSH_OPTS=(
    -i "$KEY" -o IdentitiesOnly=yes -o BatchMode=yes
    -o StrictHostKeyChecking=yes -o UserKnownHostsFile="$KNOWN_HOSTS"
    -o ConnectTimeout=5 -o LogLevel=ERROR
)
failures=0
pids=()
cleanup() { for pid in "${pids[@]:-}"; do [[ -n "$pid" ]] && kill "$pid" 2>/dev/null || true; done; }
trap cleanup EXIT

free_port() {
    python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

report() {
    if (( $1 == 0 )); then
        echo "  ok   - $2"
    else
        echo "  FAIL - $2"
        failures=$((failures + 1))
    fi
}

wait_port() {
    local port="$1" deadline=$((SECONDS + 8))
    while (( SECONDS < deadline )); do
        if nc -z 127.0.0.1 "$port" 2>/dev/null; then return 0; fi
        sleep 0.2
    done
    return 1
}

echo "SSH Lab healthcheck"
status="$(docker compose -f compose.yaml ps --format '{{.Name}} {{.Status}}' 2>/dev/null || true)"
healthy="$(grep -c 'healthy' <<< "$status" || true)"
report $(( healthy >= 4 ? 0 : 1 )) "all four services healthy"
echo "$status"

out="$(ssh "${SSH_OPTS[@]}" -p "$PRIMARY_PORT" testuser@127.0.0.1 'echo PRIMARY_OK' 2>&1 || true)"
if [[ "$out" == *PRIMARY_OK* ]]; then result=0; else result=1; fi
report "$result" "primary public-key login"

out="$(ssh "${SSH_OPTS[@]}" -p "$BASTION_PORT" jumpuser@127.0.0.1 'echo BASTION_OK' 2>&1 || true)"
if [[ "$out" == *BASTION_OK* ]]; then result=0; else result=1; fi
report "$result" "bastion login"

# -J does not forward -i/-o to its child process. An explicit ProxyCommand
# keeps strict host key verification on both hops.
proxy_command="ssh ${SSH_OPTS[*]} -W '[%h]:%p' -p \"$BASTION_PORT\" jumpuser@127.0.0.1"
out="$(ssh "${SSH_OPTS[@]}" -o "ProxyCommand=$proxy_command" internaluser@internal-ssh 'echo JUMP_OK' 2>&1 || true)"
if [[ "$out" == *JUMP_OK* ]]; then result=0; else result=1; fi
report "$result" "jump host to internal target"

if nc -z 127.0.0.1 2224 2>/dev/null; then result=1; else result=0; fi
report "$result" "internal target is not published on 127.0.0.1:2224"

if getent hosts internal-ssh >/dev/null 2>&1; then result=1; else result=0; fi
report "$result" "internal target name does not resolve on the host"

out="$(printf 'ls\nquit\n' | sftp -P "$PRIMARY_PORT" "${SSH_OPTS[@]}" sftpuser@127.0.0.1 2>&1 || true)"
if [[ "$out" == *hello.txt* && "$out" == *large-8mb.bin* ]]; then result=0; else result=1; fi
report "$result" "SFTP list of seeded files"

# Local forwarding: success against nginx, failure against a closed port.
forward_port="$(free_port)"
ssh "${SSH_OPTS[@]}" -N -L "127.0.0.1:${forward_port}:http-target:80" -p "$PRIMARY_PORT" testuser@127.0.0.1 &
pids+=("$!")
if wait_port "$forward_port"; then
    body="$(curl -sS -m 5 "http://127.0.0.1:${forward_port}/" 2>&1 || true)"
    if [[ "$body" == *termicrab-ssh-lab-http-ok* ]]; then result=0; else result=1; fi
    report "$result" "HTTP response via local port forwarding"
else
    report 1 "local forwarding listener came up"
fi
kill "${pids[-1]}" 2>/dev/null || true
unset 'pids[-1]'

failed_port="$(free_port)"
ssh "${SSH_OPTS[@]}" -N -L "127.0.0.1:${failed_port}:http-target:81" -p "$PRIMARY_PORT" testuser@127.0.0.1 &
pids+=("$!")
if wait_port "$failed_port"; then
    if curl -sS -m 3 "http://127.0.0.1:${failed_port}/" >/dev/null 2>&1; then result=1; else result=0; fi
    report "$result" "forwarding to a closed target port fails"
else
    report 1 "failed-forwarding listener came up"
fi
kill "${pids[-1]}" 2>/dev/null || true
unset 'pids[-1]'

out="$(ssh "${SSH_OPTS[@]}" -p "$PRIMARY_PORT" restricteduser@127.0.0.1 'echo SHELL_ALLOWED' 2>&1 || true)"
if [[ "$out" == *SHELL_ALLOWED* ]]; then result=1; else result=0; fi
report "$result" "restricteduser cannot run a shell"

if ssh "${SSH_OPTS[@]}" -p "$PRIMARY_PORT" noauthuser@127.0.0.1 true >/dev/null 2>&1; then result=1; else result=0; fi
report "$result" "noauthuser is rejected by every supported auth method"

if (( failures > 0 )); then
    echo "$failures check(s) failed." >&2
    exit 1
fi
echo "All healthchecks passed."
