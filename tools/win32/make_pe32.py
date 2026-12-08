#!/usr/bin/env python3
"""Rewrite a PE32+ fixture's machine field to i386.

The loader must refuse 32-bit images with an explicit message instead of a
confusing "not an AMD64 image" one, and that needs a real file to feed it.
Usage: make_pe32.py <in.exe> <out.exe>
"""
import struct
import sys


def main(argv):
    if len(argv) != 3:
        print("usage: make_pe32.py <in.exe> <out.exe>", file=sys.stderr)
        return 2
    with open(argv[1], "rb") as f:
        data = bytearray(f.read())
    if data[:2] != b"MZ":
        print("not a PE file", file=sys.stderr)
        return 1
    lfanew = struct.unpack_from("<I", data, 0x3C)[0]
    if data[lfanew:lfanew + 4] != b"PE\0\0":
        print("no PE signature", file=sys.stderr)
        return 1
    struct.pack_into("<H", data, lfanew + 4, 0x014C)  # IMAGE_FILE_MACHINE_I386
    with open(argv[2], "wb") as f:
        f.write(data)
    print("wrote %s (machine=0x014c)" % argv[2])
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))