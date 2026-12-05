#!/usr/bin/env bash
# One-shot setup: keys -> build -> up -> wait for Docker healthchecks.
set -euo pipefail

LAB_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$LAB_DIR"

if ! docker info >/dev/null 2>&1; then
    echo "Docker daemon is not available" >&2
    exit 1
fi

"$LAB_DIR/scripts/generate-keys.sh"

# The classic builder cannot retag an image that already exists. Drop only
# this lab's image tag so reset/reinitialize cycles stay reproducible.
docker image rm -f termicrab-ssh-lab/sshd:1 >/dev/null 2>&1 || true

docker compose -f compose.yaml up -d --build

# Docker healthchecks are the readiness signal; sleep is only a backoff.
deadline=$((SECONDS + 180))
while (( SECONDS < deadline )); do
    status="$(docker compose -f compose.yaml ps --format '{{.Name}} {{.Status}}' 2>/dev/null || true)"
    healthy="$(grep -c 'healthy' <<< "$status" || true)"
    if (( healthy >= 4 )); then
        echo "SSH Lab is ready (4/4 healthy)."
        docker compose -f compose.yaml ps
        exit 0
    fi
    sleep 1
done

echo "Timed out waiting for SSH Lab healthchecks:" >&2
docker compose -f compose.yaml ps >&2
exit 1
