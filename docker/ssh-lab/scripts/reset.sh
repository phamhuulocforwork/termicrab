#!/usr/bin/env bash
# Tear down the lab. Local keys/fixtures/.env are removed only with --yes.
set -euo pipefail

LAB_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$LAB_DIR"

PURGE_LOCAL=0
case "${1:-}" in
    "")         PURGE_LOCAL=0 ;;
    --yes)      PURGE_LOCAL=1 ;;
    *)
        echo "usage: $0 [--yes]" >&2
        exit 2
        ;;
esac

# Refuse to act on anything that is not this lab directory.
if [[ ! -f "$LAB_DIR/compose.yaml" || "$LAB_DIR" != */docker/ssh-lab ]]; then
    echo "unexpected lab directory: $LAB_DIR" >&2
    exit 1
fi

docker compose -f "$LAB_DIR/compose.yaml" down -v --remove-orphans

if (( PURGE_LOCAL )); then
    find "$LAB_DIR/keys" -mindepth 1 ! -name .gitkeep -exec rm -rf -- {} +
    : > "$LAB_DIR/keys/.gitkeep"
    rm -rf -- "$LAB_DIR/fixtures"
    rm -f -- "$LAB_DIR/.env"
    echo "removed local keys, fixtures and .env"
else
    echo "kept local keys/fixtures/.env (pass --yes to remove them)"
fi
echo "SSH Lab stopped."
