#!/usr/bin/env bash
# corpus_sqlite.sh - run sqlite3.exe through the Win32 layer on the host.
#
# sqlite3 is the round-6 acceptance tool: `select 1+1;` must print 2 and exit
# 0.  The script also exercises a real database file across two guests (create,
# insert, then reopen and count), which is where the file-handle, stat and
# locking shims earn their keep.
#
# Usage: bash tools/win32/corpus_sqlite.sh
set -u

here=$(cd "$(dirname "$0")" && pwd)
stage="$here/bin/corpus/sqlite"
host="$here/bin/host"

if [ ! -x "$stage/sqlite3.exe" ]; then
    echo "corpus_sqlite: no staged sqlite3 (run tools/win32/corpus_smoke.sh first)"
    exit 0
fi
if [ ! -x "$host" ]; then
    echo "corpus_sqlite: $host missing (run tools/win32/build_host.sh)"
    exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
db="Z:$work/test.db"

run() {
    local title=$1
    shift
    echo "== $title"
    ( cd "$stage" && timeout 60 "$host" sqlite3.exe "$@" </dev/null )
    echo "rc=$?"
}

# SQL that contains single quotes is fed through a heredoc, because the guest
# argv quoting applied by the host harness would otherwise eat them.
sqlrun() { # sqlrun <title> <db> <sql-text>
    local title=$1 db=$2 sql=$3
    echo "== $title"
    ( cd "$stage" && timeout 60 "$host" sqlite3.exe "$db" <<SQL
$sql
SQL
    )
    echo "rc=$?"
}

# 1. the acceptance command
sqlrun "select 1+1" :memory: 'select 1+1;'

# 2. a real database: create, insert in one guest, reopen in a second guest
sqlrun "create" "$db" "create table t(a integer, b text); insert into t values (1,'one'),(2,'two');"
sqlrun "reopen + sum" "$db" 'select count(*), sum(a) from t;'
sqlrun "join/text" :memory: "select upper('ok'), length('hello'), 3*4;"

# 3. a query that must fail cleanly (negative control: sqlite error, exit 1)
sqlrun "syntax error" :memory: 'sel 1;'

echo
echo "acceptance: the first block must print 2 with rc=0"