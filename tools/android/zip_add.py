#!/usr/bin/env python3
"""Add DEX + native library entries to an unsigned APK built by aapt2.

Usage:  zip_add.py <apk> <classes.dex> <libkimios.so>

* every ``classes*.dex`` next to the given dex file is added at the archive root
  (Android expects them there and they may be deflated);
* the native library is added as ``lib/x86_64/libkimios.so`` **stored**
  (uncompressed) so that the package works with ``extractNativeLibs="false"``.

The script is intentionally dependency-free (stdlib ``zipfile`` only) because it
runs inside the adb/aapt2 package step of tools/android/build-x86-apk.ps1.
"""

import os
import sys
import zipfile


def main(argv):
    if len(argv) != 4:
        sys.stderr.write(__doc__)
        return 2
    apk, dex, solib = argv[1], argv[2], argv[3]
    if not os.path.isfile(apk):
        sys.stderr.write("zip_add: no such apk: %s\n" % apk)
        return 1
    if not os.path.isfile(dex):
        sys.stderr.write("zip_add: no such dex: %s\n" % dex)
        return 1
    if not os.path.isfile(solib):
        sys.stderr.write("zip_add: no such library: %s\n" % solib)
        return 1

    dexdir = os.path.dirname(os.path.abspath(dex))
    dexes = sorted(
        name
        for name in os.listdir(dexdir)
        if name.startswith("classes") and name.endswith(".dex")
    )
    if not dexes:
        dexes = [os.path.basename(dex)]

    with zipfile.ZipFile(apk, "a", zipfile.ZIP_DEFLATED) as zf:
        existing = set(zf.namelist())
        for name in dexes:
            if name in existing:
                sys.stderr.write("zip_add: %s already present\n" % name)
                continue
            zf.write(os.path.join(dexdir, name), name)
        # Native library: deflated. The manifest sets
        # android:extractNativeLibs="true", so the loader extracts the file at
        # install time and there is no reason to ship 55 MB of mostly-zero
        # segments verbatim (it compresses by roughly 4x).
        info = zipfile.ZipInfo("lib/x86_64/libkimios.so")
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = 0o100644 << 16
        info.create_system = 3
        with open(solib, "rb") as fh:
            data = fh.read()
        info.file_size = len(data)
        zf.writestr(info, data)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))