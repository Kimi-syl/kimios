import struct
import sys


def u16(b, o):
    return struct.unpack_from('<H', b, o)[0]


def u32(b, o):
    return struct.unpack_from('<I', b, o)[0]


def u64(b, o):
    return struct.unpack_from('<Q', b, o)[0]


def rva_to_off(sections, rva):
    for va, vs, raw, rawsz in sections:
        if va <= rva < va + max(vs, rawsz):
            return raw + (rva - va)
    return None


def cstr(b, o):
    end = b.index(b'\x00', o)
    return b[o:end].decode('latin-1')


def main(path):
    b = open(path, 'rb').read()
    pe = u32(b, 0x3C)
    machine = u16(b, pe + 4)
    nsec = u16(b, pe + 6)
    optsz = u16(b, pe + 20)
    opt = pe + 24
    magic = u16(b, opt)
    pe64 = magic == 0x20b
    base = u64(b, opt + 24) if pe64 else u32(b, opt + 28)
    ddoff = opt + (112 if pe64 else 96)
    imp_rva = u32(b, ddoff + 8)
    sec = opt + optsz
    sections = []
    for i in range(nsec):
        s = sec + i * 40
        sections.append((u32(b, s + 12), u32(b, s + 8), u32(b, s + 20), u32(b, s + 16)))
    print('%s: %s imagebase=0x%x imports_rva=0x%x' % (
        path, 'PE32+' if pe64 else 'PE32', base, imp_rva))
    off = rva_to_off(sections, imp_rva)
    total = 0
    while off is not None:
        name_rva = u32(b, off + 12)
        first = u32(b, off + 16)
        if name_rva == 0 and first == 0:
            break
        noff = rva_to_off(sections, name_rva)
        dll = cstr(b, noff) if noff is not None else '?'
        thunk_off = rva_to_off(sections, first)
        names = []
        step = 8 if pe64 else 4
        while thunk_off is not None:
            v = u64(b, thunk_off) if pe64 else u32(b, thunk_off)
            if v == 0:
                break
            if v & (1 << (63 if pe64 else 31)):
                names.append('ord#%d' % (v & 0xffff))
            else:
                hoff = rva_to_off(sections, (v & 0x7fffffff) + 2)
                names.append(cstr(b, hoff) if hoff is not None else '?')
            thunk_off += step
        total += len(names)
        print('  %s (%d): %s' % (dll, len(names), ' '.join(names[:40])))
        off += 20
    print('total imports', total)


main(sys.argv[1])