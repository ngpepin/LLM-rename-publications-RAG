#!/usr/bin/env bash
# One-shot MCP client: start a private stdio server, rename, then close it.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: rename-using-llm-mcp.sh [--preview|--apply] [--overrides FILE] DIRECTORY

Recursively rename PDF, EPUB, MOBI and CHM publications using the Rust MCP server.
The default is to apply changes, matching rename-using-llm.sh.
  --preview         Inspect proposed names without changing publications.
  --apply           Apply changes (default).
  --overrides FILE  Optional JSON object of per-run MCP configuration overrides.
  -h, --help        Show this help.

Configuration: Rust-MCP/config.json (optional), otherwise compiled defaults.
The server starts for this invocation only and exits after processing.
EOF
}

die() { printf 'Error: %s\n' "$*" >&2; exit 1; }

apply=true
overrides_file=''
input=''
while (($#)); do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        --preview|--dry-run) apply=false ;;
        --apply) apply=true ;;
        --overrides)
            (($# >= 2)) || die '--overrides requires a JSON file'
            overrides_file=$2; shift ;;
        --)
            shift
 if (($# != 1)) || [[ -n "$input" ]]; then
 die 'Specify exactly one directory'
 fi
            input=$1; break ;;
        -*) die "Unknown option: $1" ;;
        *) [[ -z "$input" ]] || die 'Specify exactly one directory'; input=$1 ;;
    esac
    shift
done
[[ -n "$input" ]] || { usage >&2; exit 2; }
[[ -d "$input" ]] || die "Not a directory: $input"
command -v jq >/dev/null || die 'jq is required by this Bash MCP client'

root=$(cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)
input=$(cd -- "$input" && pwd -P)
mcp_home=${RENAME_MCP_HOME:-$root/Rust-MCP}
binary="$root/Rust-MCP/target/release/rename-ebooks-mcp"
if [[ ! -x "$binary" ]]; then
    command -v cargo >/dev/null || die 'Rust MCP binary missing; install Rust/Cargo first'
    printf 'Building Rust MCP server...\n' >&2
    cargo build --locked --release --manifest-path "$root/Rust-MCP/Cargo.toml"
fi

overrides='{}'
if [[ -n "$overrides_file" ]]; then
    [[ -f "$overrides_file" ]] || die "Overrides file not found: $overrides_file"
    overrides=$(jq -cse 'if length == 1 and (.[0] | type == "object") then .[0] else error("Expected one JSON object") end' "$overrides_file") || die 'Invalid overrides file'
fi

# Keep only this invocation's server PID; never stop Ollama or other MCP servers.
server_pid=''
read_fd=''
write_fd=''
cleanup() {
    local status=$?
    trap - EXIT INT TERM HUP
    if [[ -n "$write_fd" ]]; then exec {write_fd}>&-; fi
    if [[ -n "$read_fd" ]]; then exec {read_fd}<&-; fi
    if [[ -n "$server_pid" ]]; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

coproc MCP { exec env RENAME_MCP_HOME="$mcp_home" RENAME_MCP_PROGRESS=1 "$binary"; }
server_pid=$MCP_PID
exec {read_fd}<&"${MCP[0]}"
exec {write_fd}>&"${MCP[1]}"
# Close the original coprocess descriptors so closing write_fd sends EOF.
original_read=${MCP[0]}
original_write=${MCP[1]}
exec {original_read}<&-
exec {original_write}>&-

send() { printf '%s\n' "$1" >&"$write_fd"; }
receive() {
    local expected=$1 line
    IFS= read -r -u "$read_fd" line || die 'MCP server closed before returning a response'
    response=$(jq -ce --argjson id "$expected" 'if .jsonrpc == "2.0" and .id == $id then . else error("Unexpected JSON-RPC response") end' <<< "$line") || die 'Invalid MCP response'
}

printf 'Starting Rust MCP server...\n' >&2
send '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"rename-using-llm-mcp","version":"1.0.0"}}}'
receive 1
jq -e '.result.protocolVersion == "2025-03-26" and (.result.capabilities.tools | type == "object")' <<< "$response" >/dev/null || die 'MCP initialization failed'
send '{"jsonrpc":"2.0","method":"notifications/initialized"}'

request=$(jq -cn --arg path "$input" --argjson apply "$apply" --argjson overrides "$overrides" '{jsonrpc:"2.0",id:2,method:"tools/call",params:{name:"rename_books",arguments:{path:$path,apply:$apply,overrides:$overrides}}}')
printf 'Processing %s (apply=%s)...\n' "$input" "$apply" >&2
send "$request"
receive 2

# The synchronous tool has returned. EOF is the normal stdio shutdown mechanism.
exec {write_fd}>&-
write_fd=''
wait "$server_pid" || die 'MCP server exited unsuccessfully'
server_pid=''
printf 'Rust MCP server stopped.\n' >&2

if ! jq -e '.result.isError == false' <<< "$response" >/dev/null; then
    jq -r '.error.message // .result.content[0].text // "Unknown MCP error"' <<< "$response" >&2
    exit 1
fi
result=$(jq -ce '.result.content[0].text | fromjson | select(type == "object")' <<< "$response") || die 'Invalid rename result'
jq . <<< "$result"
jq -e '.success == true and .failures == 0' <<< "$result" >/dev/null