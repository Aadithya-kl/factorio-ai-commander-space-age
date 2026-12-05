#!/usr/bin/env bash
# Start one MCP stdio server, wait until its tool list is ready, make one calc_ratio call and record
# the timings and peak memory. Every run uses a fresh process, so the call includes loading the game
# data. The same requests are sent to every server, so two implementations of the same tools can be
# compared on one machine. See docs/BENCHMARKS.md.
#
# Usage: bench/mcp-bench.sh <label> <case 0-4> <out dir> -- <server command> [args...]
# Prints one line: label case ready_ms first_call_ms peak_rss_mb tools
# Saves the call result as <out dir>/<label>.<case>.json and the tool names as <out dir>/<label>.tools.txt.
# Needs bash 5 and jq. No game is needed; both versions fall back to their bundled game data.
[ "${BASH_VERSINFO[0]:-0}" -ge 5 ] || { echo "bench/mcp-bench.sh needs bash 5 or newer" >&2; exit 2; }
set -euo pipefail
export LC_ALL=C
[ $# -ge 5 ] && [ "$4" = -- ] || { sed -n 7,9p "$0" >&2; exit 2; }
label=$1 case=$2 out=$3; shift 4
mkdir -p "$out"
CASES=(
  '{"product":"iron-gear-wheel","rate":2}'
  '{"product":"electronic-circuit","rate":15}'
  '{"product":"processing-unit","rate":1,"modules":"prod","beacons":8}'
  '{"product":"utility-science-pack","rate":1}'
  '{"product":"low-density-structure","rate":2}'
)
[[ $case =~ ^[0-4]$ ]] || { echo "case must be 0-4" >&2; exit 2; }
now_us() { local t=$EPOCHREALTIME; echo "${t/./}"; }
send() { printf '%s\n' "$1" >&"${SRV[1]}"; }
recv() {  # read lines until the response with id $1; it is left in RESP
  local line
  while IFS= read -r -t 120 line <&"${SRV[0]}"; do
    if [[ $line =~ \"id\":\ ?$1[,}] ]]; then RESP=$line; return 0; fi
  done
  echo "$label: no answer to request $1 (see $out/$label.stderr)" >&2; kill "$pid" 2>/dev/null; exit 1
}

t0=$(now_us)
coproc SRV { exec "$@" 2>>"$out/$label.stderr"; }
pid=$SRV_PID
send '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"mcp-bench","version":"1"}}}'
recv 1
send '{"jsonrpc":"2.0","method":"notifications/initialized"}'
send '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
recv 2
ready=$(( $(now_us) - t0 ))
tools=$(jq '.result.tools | length' <<<"$RESP")
jq -r '.result.tools[].name' <<<"$RESP" | sort > "$out/$label.tools.txt"

t=$(now_us)
send "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"calc_ratio\",\"arguments\":${CASES[case]}}}"
recv 3
first=$(( $(now_us) - t ))
jq -e '.result.isError != true' <<<"$RESP" >/dev/null || { echo "$label: calc_ratio failed: $RESP" >&2; exit 1; }
jq -S '.result.content[0].text | fromjson' <<<"$RESP" > "$out/$label.$case.json"

rss_kb=$(awk '/^VmHWM:/ {print $2}' "/proc/$pid/status")
exec {SRV[1]}>&-
for _ in {1..50}; do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
kill "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
awk -v l="$label" -v c="$case" -v r="$ready" -v f="$first" -v k="$rss_kb" -v n="$tools" \
  'BEGIN {printf "%s %s %.1f %.1f %.1f %s\n", l, c, r/1000, f/1000, k/1024, n}'
