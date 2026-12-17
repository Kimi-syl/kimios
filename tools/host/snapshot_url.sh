#!/bin/bash
# Snapshot a *URL* into a self-contained page for the offline render harness.
#
# The harness only ever sees local files, so every corpus page is built once and
# committed. This wrapper fetches with a mobile UA (the device identifies as a
# Pixel 7), then hands the result to snapshot_page.py, which inlines every
# <link rel=stylesheet> as a <style> block and drops script so the page fits the
# engine's HTML buffer.
#
# usage: tools/host/snapshot_url.sh <url> <name> [corpus-dir]
#   -> <corpus-dir>/<name>.htm   (default corpus dir: tools/host/pages)
set -u
cd "$(dirname "$0")/../.." || exit 1

url="${1:-}"
name="${2:-}"
dir="${3:-tools/host/pages}"
if [ -z "$url" ] || [ -z "$name" ]; then
    echo "usage: tools/host/snapshot_url.sh <url> <name> [corpus-dir]" >&2
    exit 2
fi

UA='Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36'
tmp="$(mktemp /tmp/kimios-snap-XXXXXX.html)"

if ! curl -sL -A "$UA" -o "$tmp" -w 'http=%{http_code} bytes=%{size_download}\n' "$url"; then
    echo "snapshot_url: fetch failed for $url" >&2
    rm -f "$tmp"
    exit 1
fi

mkdir -p "$dir"
python3 tools/host/snapshot_page.py "$tmp" "$dir/$name.htm" "$url" || {
    rm -f "$tmp"
    exit 1
}
rm -f "$tmp"

# A page whose CSS never got inlined renders as unstyled soup; say so loudly so
# a fixture is not committed by accident.
size=$(wc -c < "$dir/$name.htm")
echo "wrote $dir/$name.htm ($size bytes)"
if [ "$size" -lt 2048 ]; then
    echo "snapshot_url: suspiciously small page - check whether the site needs script" >&2
    exit 1
fi