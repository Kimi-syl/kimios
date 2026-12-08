"""download_corpus.py - fetch the real-Windows CLI corpus into %TEMP%\\w32corpus.

Some upstreams (firedaemon) reject curl but serve plain urllib, so this uses
urllib for everything and falls back to nothing silently.  Run:
    python tools\\win32\\download_corpus.py
"""
import io
import os
import sys
import urllib.request
import zipfile

DEST = os.path.join(os.environ.get("TEMP", "/tmp"), "w32corpus")
DL = os.path.join(DEST, "_dl")
os.makedirs(DL, exist_ok=True)

ITEMS = [
    ("jq.exe", "https://github.com/jqlang/jq/releases/download/jq-1.7.1/jq-windows-amd64.exe"),
    ("rg.zip", "https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-pc-windows-msvc.zip"),
    ("sqlite.zip", "https://sqlite.org/2024/sqlite-tools-win-x64-3460100.zip"),
    ("vim.zip", "https://github.com/vim/vim-win32-installer/releases/download/v9.2.1479/gvim_9.2.1479_x64.zip"),
    ("openssl.zip", "https://download.firedaemon.com/FireDaemon-OpenSSL/openssl-3.5.0.zip"),
]


def fetch(url, out):
    if os.path.exists(out) and os.path.getsize(out) > 0:
        print("have", os.path.basename(out), os.path.getsize(out))
        return True
    req = urllib.request.Request(url, headers={"User-Agent": "curl/8.5.0"})
    try:
        with urllib.request.urlopen(req, timeout=300) as r, open(out, "wb") as f:
            while True:
                chunk = r.read(1 << 20)
                if not chunk:
                    break
                f.write(chunk)
    except Exception as e:  # noqa: BLE001 - report and continue with the corpus
        print("FAILED", url, e)
        if os.path.exists(out):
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


for name, url in ITEMS:
    fetch(url, os.path.join(DL if name.endswith(".zip") else DEST, name))

for z in ("rg.zip", "sqlite.zip", "vim.zip", "openssl.zip"):
    p = os.path.join(DL, z)
    if os.path.exists(p):
        unpack(p)

print("--- binaries under", DEST)
for root, _dirs, files in os.walk(DEST):
    for f in files:
        if f.lower().endswith((".exe", ".dll")):
            p = os.path.join(root, f)
            print(f"{os.path.getsize(p):>10}  {os.path.relpath(p, DEST)}")