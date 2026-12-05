#!/usr/bin/env bash
# Generate all lab-only SSH keys, credentials and host-key fixtures locally.
set -euo pipefail

LAB_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
KEYS="$LAB_DIR/keys"
FIXTURES="$LAB_DIR/fixtures"
FORCE=0
if [[ "${1:-}" == "--force" ]]; then
    FORCE=1
fi

mkdir -p "$KEYS" "$FIXTURES"
chmod 700 "$KEYS"

if [[ ! -f "$LAB_DIR/.env" ]]; then
    cp "$LAB_DIR/.env.example" "$LAB_DIR/.env"
    echo "created $LAB_DIR/.env"
fi
# shellcheck disable=SC1091
set -a; . "$LAB_DIR/.env"; set +a

for name in client_ed25519 primary_host_key bastion_host_key internal_host_key; do
    if [[ -f "$KEYS/$name" && $FORCE -eq 0 ]]; then
        echo "key already exists: $name"
        continue
    fi
    ssh-keygen -q -t ed25519 -N '' -C "termicrab-lab-$name" -f "$KEYS/$name"
    echo "generated $name"
done

chmod 600 "$KEYS"/* 2>/dev/null || true
for pub in "$KEYS"/*.pub; do
    [[ -e "$pub" ]] && chmod 644 "$pub"
done
# The private keys must stay 600 even if the loop above touched them.
for name in client_ed25519 primary_host_key bastion_host_key internal_host_key; do
    chmod 600 "$KEYS/$name"
done

host_line() {
    local host="$1" key="$2"
    printf '%s %s\n' "$host" "$(awk '{print $1, $2}' "$KEYS/$key.pub")"
}

{
    host_line "[127.0.0.1]:${LAB_PRIMARY_PORT:-2222}" primary_host_key
    host_line "[127.0.0.1]:${LAB_BASTION_PORT:-2223}" bastion_host_key
    host_line "internal-ssh" internal_host_key
} > "$FIXTURES/known_hosts"
{
    host_line "[127.0.0.1]:${LAB_BASTION_PORT:-2223}" bastion_host_key
} > "$FIXTURES/known_hosts.bastion"
chmod 644 "$FIXTURES"/known_hosts*

echo "known_hosts fixtures written to $FIXTURES"
echo "Done. Never copy these keys or passwords outside this lab."
