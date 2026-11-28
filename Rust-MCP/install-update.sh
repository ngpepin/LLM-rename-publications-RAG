#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)"
mode="${1:-install}"
case "$mode" in
    -h|--help) printf '%s\n' 'Usage: install-update.sh [--check|--dry-run|--yes]' 'Checks dependencies and builds the local Rust MCP binary. --yes permits installation of missing apt packages.'; exit 0 ;;
    install|--check|--dry-run|--yes) ;;
    *) echo 'Unknown option' >&2; exit 2 ;;
esac

declare -A missing=()
for entry in cargo:cargo rustc:rustc cc:build-essential; do
    command -v "${entry%%:*}" >/dev/null || missing["${entry#*:}"]=1
done
if ((${#missing[@]})); then
    printf 'Missing packages: %s\n' "${!missing[*]}"
    if [[ "$mode" == --check ]]; then exit 1; fi
    if [[ "$mode" == --dry-run ]]; then printf 'Would install: %s\n' "${!missing[*]}"; exit 0; fi
    command -v apt-get >/dev/null || { echo 'Install dependencies using your package manager.' >&2; exit 1; }
    if [[ "$mode" != --yes ]]; then
        read -r -p 'Install missing packages? [y/N] ' answer
        [[ "$answer" =~ ^[Yy]([Ee][Ss])?$ ]] || exit 1
    fi
    if ((EUID == 0)); then apt-get install -y "${!missing[@]}"; else sudo apt-get install -y "${!missing[@]}"; fi
fi
if [[ "$mode" == --dry-run ]]; then printf 'Would build: cargo build --locked --release --manifest-path %s/Cargo.toml\n' "$ROOT"; exit 0; fi
if [[ "$mode" == --check ]]; then
    rustc --version
    cargo --version
    command -v ollama >/dev/null || echo 'Optional local Ollama CLI not installed; an accessible compatible endpoint is required.'
    echo 'Required build commands are available.'
    exit 0
fi
cargo build --locked --release --manifest-path "$ROOT/Cargo.toml"
printf 'Server binary: %s/target/release/rename-ebooks-mcp\n' "$ROOT"
echo 'Existing local configuration is unchanged. See WALKTHROUGH.md for Hermes registration.'