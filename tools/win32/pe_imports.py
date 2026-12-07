"""List the DLLs and imported symbols of a PE32+ image.

Usage: python pe_imports.py <file.exe>

Used to check whether a real-world Windows program only needs shims the
KimiOS Win32 layer already provides (see docs/win32-compat.md).
"""

import struct
import sys


def u16(b, o):
    return struct.unpack_from("<H", b, o)[0]


def u32(b, o):
    return struct.unpack_from("<I", b, o)[0]


def u64(b, o):
    return struct.unpack_from("<Q", b, o)[0]


def main(path):
    data = open(path, "rb").read()
    if data[:2] != b"MZ":
        print("not a PE file")
        return 1
    pe = u32(data, 0x3C)
    if data[pe:pe + 4] != b"PE\0\0":
        print("missing PE signature")
        return 1
    coff = pe + 4
    nsec = u16(data, coff + 2)
    opt_size = u16(data, coff + 16)
    opt = coff + 20
    magic = u16(data, opt)
    pe32plus = magic == 0x20B
    print("machine=0x%04x sections=%d %s" % (
        u16(data, coff), nsec, "PE32+" if pe32plus else "PE32"))
    if not pe32plus:
        print("KimiOS only runs PE32+ (x86_64)")
        return 1
    # Data directories: optional header + 112 for PE32+.
    dd = opt + (112 if pe32plus else 96)
    imp_rva = u32(data, dd + 8)
    if imp_rva == 0:
        print("no import directory")
        return 0
    # Section table for RVA -> file offset.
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

    total = 0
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
        total += len(names)
        print("\n%s (%d)" % (dll, len(names)))
        for i in range(0, len(names), 6):
            print("  " + " ".join(names[i:i + 6]))
        desc += 20
    print("\ntotal imports=%d" % total)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))