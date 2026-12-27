#!/bin/sh
# Render the test assembly through `stepper --mcp`, as an agent would:
#   scripts/mcp-smoke.sh "<command that runs stepper>" <png prefix>
# Writes <prefix>-iso.png, <prefix>-top.png and <prefix>-section.png and fails unless the server
# answered with images. CI runs it on the packaged binaries.
set -eu
cd "$(dirname "$0")/.."
run=$1
out=$2
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"mcp-smoke","version":"1"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"inspect","arguments":{"file":"testdata/assembly-meshopt.glb"}}}' \
  "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"render\",\"arguments\":{\"file\":\"testdata/assembly-meshopt.glb\",\"views\":[\"iso\",\"top\"],\"hide\":[\"Cover\"],\"highlight\":[\"Knob\"],\"save_to\":\"$out.png\"}}}" \
  "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"render\",\"arguments\":{\"file\":\"testdata/assembly-meshopt.glb\",\"section\":\"x,-y\",\"save_to\":\"$out-section.png\"}}}" \
  | eval "$run --mcp" > "$out.jsonl"
grep -q '"id":2,"result"' "$out.jsonl"
grep -q '"mimeType":"image/png"' "$out.jsonl"
if grep -q '"isError":true' "$out.jsonl"; then
  cat "$out.jsonl" >&2
  exit 1
fi
test -s "$out-iso.png"
test -s "$out-top.png"
test -s "$out-section.png"
echo "MCP: $(wc -c < "$out.jsonl") bytes of replies; $out-iso.png, $out-top.png, $out-section.png"
