"""List the DLLs and imported symbols of a PE32+ image.

Usage:
  python pe_imports.py <file.exe>                 print every import
  python pe_imports.py --missing <file.exe>       compare against the shims

With --missing the shim registry in android/jni/win32/win32_shims.h is parsed
and the image's imports are folded to module keys exactly like
kimi_module_key() does in win32_imports.c.  The output names every import the
loader would report as unresolved, grouped by module, which is how the gap for
a real-world binary (curl.exe) is measured.
"""

import os
import re
import struct
import sys


def u16(b, o):
    return struct.unpack_from("<H", b, o)[0]


def u32(b, o):
    return struct.unpack_from("<I", b, o)[0]


def u64(b, o):
    return struct.unpack_from("<Q", b, o)[0]


def read_imports(path):
    data = open(path, "rb").read()
    if data[:2] != b"MZ":
        raise SystemExit("not a PE file")
    pe = u32(data, 0x3C)
    if data[pe:pe + 4] != b"PE\0\0":
        raise SystemExit("missing PE signature")
    coff = pe + 4
    nsec = u16(data, coff + 2)
    opt_size = u16(data, coff + 16)
    opt = coff + 20
    machine = u16(data, coff)
    magic = u16(data, opt)
    pe32plus = magic == 0x20B
    if not pe32plus:
        raise SystemExit("KimiOS only runs PE32+ (x86_64)")
    dd = opt + 112
    imp_rva = u32(data, dd + 8)
    info = {"machine": machine, "sections": nsec, "imports": []}
    if imp_rva == 0:
        return info
    secs = []
    st = opt + opt_size
    for i in range(nsec):
        s = st + i * 40
        vsize = u32(data, s + 8)
        vaddr = u32(data, s + 12)
        rawsize = u32(data, s + 16)
        rawptr = u32(data, s + 20)
        secs.append((vaddr, vsize, rawptr, rawsize))

    def off(rva):
        for vaddr, vsize, rawptr, rawsize in secs:
            if vaddr <= rva < vaddr + max(vsize, rawsize):
                return rawptr + (rva - vaddr)
        return None

    desc = off(imp_rva)
    while desc is not None:
        name_rva = u32(data, desc + 12)
        thunk_rva = u32(data, desc + 16)
        if name_rva == 0 and thunk_rva == 0:
            break
        no = off(name_rva)
        end = data.index(b"\0", no)
        dll = data[no:end].decode("ascii", "replace")
        names = []
        t = off(thunk_rva)
        while t is not None:
            ent = u64(data, t)
            if ent == 0:
                break
            if not (ent & (1 << 63)):
                hn = off(u32(data, t) + 2)
                if hn is not None:
                    names.append(data[hn:data.index(b"\0", hn)].decode("ascii", "replace"))
            t += 8
        info["imports"].append((dll, names))
        desc += 20
    return info


def fold_module(dll):
    """Mirror kimi_module_key(): lowercase basename, API set folding."""
    base = dll.replace("\\", "/").rsplit("/", 1)[-1].lower()
    if base.endswith(".dll"):
        base = base[:-4]
    if base.startswith("api-ms-win-crt"):
        return "ucrt"
    if (base.startswith("api-ms-win-core-winsock") or base in ("ws2_32", "wsock32")):
        return "ws2"
    if base.startswith("api-ms-win-core"):
        return "kernel32"
    if base.startswith("api-ms-win-security-cryptoapi"):
        return "cryptoapi"
    if base in ("kernelbase", "ntdll"):
        return "kernel32"
    if base == "ucrtbase":
        return "ucrt"
    return base


def read_shims(repo):
    path = os.path.join(repo, "android", "jni", "win32", "win32_shims.h")
    text = open(path, encoding="utf-8").read()
    entries = {}
    for m in re.finditer(r"^\s*X\((\w+),\s*([^,]+),\s*([^)\s]+)\)", text, re.M):
        entries.setdefault(m.group(1), set()).add(m.group(2).strip())
    for m in re.finditer(r"^\s*O\((\w+),\s*(\d+),\s*([^,]+),\s*([^)\s]+)\)", text, re.M):
        entries.setdefault(m.group(1), set()).add(m.group(3).strip())
    # Module keys that exist in the layer at all (bcrypt and the honest
    # unsupported modules are separate .c files; their registries follow the
    # same X()/O() shape, so every entry is found above).
    return entries


def main(argv):
    missing_mode = "--missing" in argv
    args = [a for a in argv[1:] if not a.startswith("--")]
    if not args:
        print(__doc__)
        return 2
    path = args[0]
    info = read_imports(path)
    print("machine=0x%04x sections=%d PE32+" % (info["machine"], info["sections"]))
    total = sum(len(n) for _, n in info["imports"])
    print("total imports=%d" % total)
    if not missing_mode:
        for dll, names in info["imports"]:
            print("\n%s (%d)" % (dll, len(names)))
            for i in range(0, len(names), 6):
                print("  " + " ".join(names[i:i + 6]))
        return 0
    repo = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
    shims = read_shims(repo)
    missing = []
    for dll, names in info["imports"]:
        key = fold_module(dll)
        have = shims.get(key, set())
        for name in names:
            if name not in have:
                missing.append((dll, key, name))
    print("resolved=%d missing=%d" % (total - len(missing), len(missing)))
    per = {}
    for dll, key, name in missing:
        per.setdefault((key, dll), []).append(name)
    for (key, dll), names in sorted(per.items()):
        print("\n%s -> %s (%d)" % (dll, key, len(names)))
        for i in range(0, len(names), 6):
            print("  " + " ".join(names[i:i + 6]))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
