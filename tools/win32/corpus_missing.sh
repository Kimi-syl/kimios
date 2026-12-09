#!/usr/bin/env bash
# corpus_missing.sh - print the complete unresolved-import list for each corpus
# tool, straight from the loader (KIMI_WIN32_DEBUG=1 names every symbol, while
# the aggregated error message stops at 48).  The corpus is staged first, so run
# corpus_smoke.sh once, or pass the staged tools' directory explicitly.
#
# Usage: bash tools/win32/corpus_missing.sh [staged-dir]
set -u

here=$(cd "$(dirname "$0")" && pwd)
stage=${1:-"$here/bin/corpus"}
host="$here/bin/host"

[ -d "$stage" ] || { echo "corpus_missing: no staged corpus at $stage (run corpus_smoke.sh)" >&2; exit 0; }

for tool in jq sqlite rg vim openssl; do
    [ -d "$stage/$tool" ] || continue
    exe=$(cd "$stage/$tool" && ls *.exe 2>/dev/null | head -1)
    [ -n "$exe" ] || continue
    echo "=== $tool ($exe): $(cd "$stage/$tool" && KIMI_WIN32_DEBUG=1 timeout 30 "$host" "$exe" --version 2>&1 >/dev/null | grep -cE 'unresolved [A-Za-z0-9_.]+!') unresolved"
    ( cd "$stage/$tool" && KIMI_WIN32_DEBUG=1 timeout 30 "$host" "$exe" --version 2>&1 >/dev/null ) |
        grep -oE 'unresolved [A-Za-z0-9_.]+![A-Za-z0-9_#@$.]+' |
        sed 's/^unresolved //' | sort | uniq -c | sort -rn |
        awk '{ printf "  %-46s tools=%s\n", $2, $1 }'
done

# The lists are worth keeping next to the binaries (bin/ is git-ignored): the
# roadmap table in the report and the next round's priorities come from them.
mkdir -p "$here/bin/corpus_missing"
for tool in jq sqlite rg vim openssl; do
    [ -d "$stage/$tool" ] || continue
    exe=$(cd "$stage/$tool" && ls *.exe 2>/dev/null | head -1)
    [ -n "$exe" ] || continue
    ( cd "$stage/$tool" && KIMI_WIN32_DEBUG=1 timeout 30 "$host" "$exe" --version 2>&1 >/dev/null ) |
        grep -oE 'unresolved [A-Za-z0-9_.]+![A-Za-z0-9_#@$.]+' |
        sed 's/^unresolved //' >"$here/bin/corpus_missing/$tool.txt"
done
echo "lists written to $here/bin/corpus_missing/"