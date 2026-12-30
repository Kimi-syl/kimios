"""Refresh the Android command environment lockfiles, or prepare an offline cache.

    python tools/android/guest_packages.py --refresh
    python tools/android/guest_packages.py --arch x86_64 --cache target/guest

Builds do not use the network. The APK contains the package names and SHA-256
digests. Setup downloads those exact Alpine packages on demand.
"""

import argparse
import concurrent.futures
import hashlib
import pathlib
import re
import tarfile
import time
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
BASE = "https://dl-cdn.alpinelinux.org/alpine/"
BRANCH = "v3.23"
WANTED = """busybox-static ca-certificates-bundle git git-init-template curl
    nodejs npm icu-data-en python3 py3-pip ripgrep""".split()


def download(path, dest, size=0, digest=None):
    def valid(data):
        return (not size or len(data) == size) and (
            not digest or hashlib.sha256(data).hexdigest() == digest
        )

    if size and dest.exists() and valid(dest.read_bytes()):
        return dest
    for attempt in range(3):
        try:
            with urllib.request.urlopen(BASE + path, timeout=60) as response:
                data = response.read(64 * 1024 * 1024)
            if not valid(data):
                raise ValueError(f"Size or digest mismatch for {path}")
            dest.write_bytes(data)
            return dest
        except (OSError, ValueError):
            if attempt == 2:
                raise
            time.sleep(attempt + 1)


def packages(arch, cache):
    by_name, by_provide = {}, {}
    for repo in ("main", "community"):
        base = f"{BRANCH}/{repo}/{arch}/"
        index = download(base + "APKINDEX.tar.gz", cache / (repo + ".tgz"))
        with tarfile.open(index) as tar:
            data = tar.extractfile("APKINDEX").read().decode("utf-8", "replace")
        for stanza in data.strip().split("\n\n"):
            fields = dict(line.split(":", 1) for line in stanza.splitlines() if ":" in line)
            if "P" not in fields:
                continue
            name = fields["P"]
            fields["base"] = base
            by_name.setdefault(name, fields)
            for provides in fields.get("p", "").split():
                by_provide.setdefault(provides.split("=")[0], fields)
    queue, selected = WANTED[:], {}
    while queue:
        need = re.split(r"[<>=~]", queue.pop(0), maxsplit=1)[0]
        if need.startswith("!") or need == "/bin/sh":
            continue
        package = by_name.get(need) or by_provide.get(need)
        if not package:
            raise ValueError(f"Unresolved dependency {need!r}")
        name = package["P"]
        if name in selected:
            continue
        path = package["base"] + name + "-" + package["V"] + ".apk"
        selected[name] = (path, int(package["S"]), None)
        queue.extend(package.get("D", "").split())
    return selected.values()


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--arch", choices=["aarch64", "x86_64"])
    cli.add_argument("--cache", type=pathlib.Path, default=ROOT / "target/guest")
    cli.add_argument("--refresh", action="store_true", help="Resolve a new set of packages and write pins")
    args = cli.parse_args()
    for arch in [args.arch] if args.arch else ["x86_64", "aarch64"]:
        cache = args.cache / arch
        cache.mkdir(exist_ok=True, parents=True)
        lock = ROOT / f"android/assets/guest-{arch}.list"
        if args.refresh:
            items = list(packages(arch, cache))
        else:
            items = [(path, int(size), digest) for digest, size, path in (
                line.split() for line in lock.read_text().splitlines()
            )]

        def fetch(item):
            path, size, digest = item
            apk = download(path, cache / path.split("/")[-1], size, digest)
            return f"{hashlib.sha256(apk.read_bytes()).hexdigest()} {size} {path}\n"

        print(f"{arch}  {len(items)} packages  {sum(x[1] for x in items)/1e6:.1f} MB", flush=True)
        with concurrent.futures.ThreadPoolExecutor(max_workers=5) as pool:
            lines = list(pool.map(fetch, items))
        if args.refresh:
            lock.write_bytes("".join(lines).encode("ascii"))
        print(f"Verified {arch} packages in {cache}", flush=True)


if __name__ == "__main__":
    main()
