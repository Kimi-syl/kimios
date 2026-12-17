"""download_corpus.py - fetch the real-Windows CLI corpus into %TEMP%\\w32corpus.

The binaries are NOT committed: they are fetched at test time, verified against
the SHA-256 recorded here, and tests skip cleanly when a file is absent (that is
the "skip-if-absent" contract in run_host_tests.sh / corpus_smoke.sh).  Licences
of the tools themselves apply; nothing here is redistributed.

Some upstreams (firedaemon) reject curl but serve plain urllib, so this uses
urllib for everything.

Run:
    python tools\\win32\\download_corpus.py          # fetch + verify
    python tools\\win32\\download_corpus.py --check  # verify only, no network
"""
import hashlib
import io
import os
import sys
import urllib.request
import zipfile

DEST = os.path.join(os.environ.get("TEMP", "/tmp"), "w32corpus")
DL = os.path.join(DEST, "_dl")
os.makedirs(DL, exist_ok=True)

# (file name, url, sha256 of the downloaded file)
ITEMS = [
    (
        "jq.exe",
        "https://github.com/jqlang/jq/releases/download/jq-1.7.1/jq-windows-amd64.exe",
        "7451fbbf37feffb9bf262bd97c54f0da558c63f0748e64152dd87b0a07b6d6ab",
    ),
    (
        "rg.zip",
        "https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-pc-windows-msvc.zip",
        "d0f534024c42afd6cb4d38907c25cd2b249b79bbe6cc1dbee8e3e37c2b6e25a1",
    ),
    (
        "sqlite.zip",
        "https://sqlite.org/2024/sqlite-tools-win-x64-3460100.zip",
        "c86c0fe0b0b46cfaac40812a26c958bbf2378b6ef9d784d6354d9f5bd66e566b",
    ),
    (
        "vim.zip",
        "https://github.com/vim/vim-win32-installer/releases/download/v9.2.1479/gvim_9.2.1479_x64.zip",
        "032d446efc985d06eef02f58b166a195a06f778256302e6b88088c27c751d3ee",
    ),
    (
        "openssl.zip",
        "https://download.firedaemon.com/FireDaemon-OpenSSL/openssl-3.5.0.zip",
        "9ac6b98d947e558e6adbbc9cc9eaf504b3540bab90767cf71e3582a14f75afbd",
    ),
]


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def verify(path, want):
    got = sha256(path)
    if got != want:
        print("HASH MISMATCH", os.path.basename(path), got, "expected", want)
        return False
    return True


def fetch(url, out, want):
    if os.path.exists(out) and os.path.getsize(out) > 0:
        if verify(out, want):
            print("have", os.path.basename(out), os.path.getsize(out))
            return True
        os.remove(out)
    req = urllib.request.Request(url, headers={"User-Agent": "curl/8.5.0"})
    try:
        with urllib.request.urlopen(req, timeout=300) as r, open(out, "wb") as f:
            while True:
                chunk = r.read(1 << 20)
                if not chunk:
                    break
                f.write(chunk)
    except Exception as e:  # noqa: BLE001 - a missing tool means "skip", not fail
        print("SKIP", os.path.basename(out), e)
        if os.path.exists(out):
            os.remove(out)
        return False
    if not verify(out, want):
        os.remove(out)
        return False
    print("fetched", os.path.basename(out), os.path.getsize(out))
    return True


def unpack(zpath):
    outdir = os.path.join(DL, os.path.splitext(os.path.basename(zpath))[0])
    if os.path.isdir(outdir) and os.listdir(outdir):
        return outdir
    os.makedirs(outdir, exist_ok=True)
    with zipfile.ZipFile(zpath) as z:
        z.extractall(outdir)
    print("unpacked", os.path.basename(zpath), "->", outdir)
    return outdir


check_only = "--check" in sys.argv[1:]
missing = 0
for name, url, want in ITEMS:
    path = os.path.join(DL if name.endswith(".zip") else DEST, name)
    ok = verify(path, want) if os.path.exists(path) else False
    if ok:
        print("verify", os.path.basename(path), "ok")
    elif check_only:
        print("SKIP", name, "(absent)")
        missing += 1
        continue
    elif not fetch(url, path, want):
        missing += 1
        continue
    if ok:
        continue
    if name.endswith(".zip"):
        unpack(path)
print("corpus:", DEST, ("all present" if not missing else "%d missing (skipped)" % missing))