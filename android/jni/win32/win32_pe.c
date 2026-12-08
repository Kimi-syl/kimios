/* KimiOS Windows compatibility layer - PE32+ reader and mapper.
 *
 * The loader maps a PE32+ (AMD64) image into the host address space, copies the
 * headers and sections, applies base relocations in place and afterwards sets
 * the final page protections.  It never executes guest-provided code itself.
 */
#define _GNU_SOURCE
#include "win32_internal.h"

#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#ifndef MAP_FIXED_NOREPLACE
#define MAP_FIXED_NOREPLACE 0x100000
#endif

#define IMAGE_FILE_MACHINE_AMD64 0x8664u
#define IMAGE_FILE_MACHINE_I386 0x014cu
#define IMAGE_NT_OPTIONAL_HDR64_MAGIC 0x20Bu
#define IMAGE_SUBSYSTEM_WINDOWS_GUI 2u
#define IMAGE_SUBSYSTEM_WINDOWS_CUI 3u
#define IMAGE_FILE_DLL 0x2000u

#define SCN_MEM_EXECUTE 0x20000000u
#define SCN_MEM_READ 0x40000000u
#define SCN_MEM_WRITE 0x80000000u

#define DIR_EXPORT 0
#define DIR_IMPORT 1
#define DIR_BASERELOC 5
#define DIR_TLS 9

static uint16_t rd16(const uint8_t *p)
{
    return (uint16_t)(p[0] | ((uint16_t)p[1] << 8));
}

static uint32_t rd32(const uint8_t *p)
{
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) |
           ((uint32_t)p[3] << 24);
}

static uint64_t rd64(const uint8_t *p)
{
    return (uint64_t)rd32(p) | ((uint64_t)rd32(p + 4) << 32);
}

static size_t page_size(void)
{
    static size_t ps;

    if (!ps) {
        long v = sysconf(_SC_PAGESIZE);

        ps = v > 0 ? (size_t)v : 4096;
    }
    return ps;
}

static uint64_t align_up(uint64_t v, uint64_t a)
{
    return (v + a - 1) / a * a;
}

static int read_whole_file(kimi_w32_ctx *c, const char *path, uint8_t **data,
                           size_t *size)
{
    FILE *f;
    long n;
    uint8_t *buf;

    f = fopen(path, "rb");
    if (!f)
        return kimi_err(c, KIMI_W32_ERR_IO, "cannot open image '%s': %s\n", path,
                        strerror(errno));
    if (fseek(f, 0, SEEK_END) != 0) {
        fclose(f);
        return kimi_err(c, KIMI_W32_ERR_IO, "cannot seek image '%s'\n", path);
    }
    n = ftell(f);
    if (n <= 0) {
        fclose(f);
        return kimi_err(c, KIMI_W32_ERR_FORMAT, "image '%s' is empty\n", path);
    }
    if ((unsigned long)n > 256ul * 1024 * 1024) {
        fclose(f);
        return kimi_err(c, KIMI_W32_ERR_FORMAT, "image '%s' is too large (%ld bytes)\n",
                        path, n);
    }
    if (fseek(f, 0, SEEK_SET) != 0) {
        fclose(f);
        return kimi_err(c, KIMI_W32_ERR_IO, "cannot rewind image '%s'\n", path);
    }
    buf = (uint8_t *)malloc((size_t)n);
    if (!buf) {
        fclose(f);
        return kimi_err(c, KIMI_W32_ERR_IO, "out of memory reading '%s'\n", path);
    }
    if (fread(buf, 1, (size_t)n, f) != (size_t)n) {
        free(buf);
        fclose(f);
        return kimi_err(c, KIMI_W32_ERR_IO, "short read on image '%s'\n", path);
    }
    fclose(f);
    *data = buf;
    *size = (size_t)n;
    return 0;
}

int kimi_pe_load(kimi_w32_ctx *c, const char *path, kimi_pe_image *img)
{
    return kimi_pe_load_module(c, path, img, 0);
}

/* Load an image, optionally a DLL.  Companion DLLs are mapped at their
 * preferred base like the main image, so their imports can be patched with
 * plain host addresses. */
int kimi_pe_load_module(kimi_w32_ctx *c, const char *path, kimi_pe_image *img,
                        int allow_dll)
{
    uint8_t *file = NULL;
    size_t file_len = 0, hdr_off, opt_off, sec_off, i;
    uint32_t lfanew, nsec, opt_size, machine;
    uint64_t image_base, span, map_len, off;
    uint8_t *map = NULL;
    int rc, mapped_at_preferred = 0;

    memset(img, 0, sizeof(*img));

    rc = read_whole_file(c, path, &file, &file_len);
    if (rc)
        return rc;

    if (file_len < 0x40 || rd16(file) != 0x5A4D) {
        kimi_err(c, KIMI_W32_ERR_FORMAT, "'%s' is not a PE image (no MZ header)\n", path);
        goto fail;
    }
    lfanew = rd32(file + 0x3C);
    if (lfanew < 0x40 || (size_t)lfanew + 0x18 > file_len ||
        memcmp(file + lfanew, "PE\0\0", 4) != 0) {
        kimi_err(c, KIMI_W32_ERR_FORMAT, "'%s' has no PE signature\n", path);
        goto fail;
    }
    hdr_off = lfanew + 4;
    machine = rd16(file + hdr_off);
    if (machine != IMAGE_FILE_MACHINE_AMD64) {
        if (machine == IMAGE_FILE_MACHINE_I386) {
            kimi_err(c, KIMI_W32_ERR_FORMAT,
                     "'%s' is a 32-bit PE (machine 0x%04x): 32-bit PE unsupported, "
                     "only PE32+ x86_64 executables can run here\n",
                     path, machine);
        } else if (machine == 0x01c0u || machine == 0xaa64u) {
            kimi_err(c, KIMI_W32_ERR_FORMAT,
                     "'%s' is an ARM image (machine 0x%04x): ARM binaries are not "
                     "supported, only PE32+ x86_64 executables can run here\n",
                     path, machine);
        } else {
            kimi_err(c, KIMI_W32_ERR_FORMAT,
                     "'%s' is not an AMD64 image (machine 0x%04x); only PE32+ "
                     "x86_64 executables are supported\n",
                     path, machine);
        }
        goto fail;
    }
    nsec = rd16(file + hdr_off + 2);
    opt_size = rd16(file + hdr_off + 16);
    opt_off = hdr_off + 20;
    if (nsec == 0 || nsec > KIMI_PE_MAX_SECTIONS) {
        kimi_err(c, KIMI_W32_ERR_FORMAT, "'%s' has an invalid section count (%u)\n",
                 path, nsec);
        goto fail;
    }
    if ((size_t)opt_off + opt_size > file_len || opt_size < 112) {
        kimi_err(c, KIMI_W32_ERR_FORMAT, "'%s' has a truncated optional header\n", path);
        goto fail;
    }
    if (rd16(file + opt_off) != IMAGE_NT_OPTIONAL_HDR64_MAGIC) {
        kimi_err(c, KIMI_W32_ERR_FORMAT,
                 "'%s' is not PE32+ (optional header magic 0x%04x)\n", path,
                 rd16(file + opt_off));
        goto fail;
    }

    img->size_image = rd32(file + opt_off + 56);
    img->size_headers = rd32(file + opt_off + 60);
    img->entry_rva = rd32(file + opt_off + 16);
    img->subsystem = rd16(file + opt_off + 68);
    img->dll_chars = rd16(file + opt_off + 70);
    img->preferred = rd64(file + opt_off + 24);
    img->file_chars = rd16(file + hdr_off + 18);

    img->dir_count = rd32(file + opt_off + 108);
    if (img->dir_count > KIMI_PE_MAX_DIRS)
        img->dir_count = KIMI_PE_MAX_DIRS;
    for (i = 0; i < img->dir_count; i++) {
        img->dirs[i].rva = rd32(file + opt_off + 112 + i * 8);
        img->dirs[i].size = rd32(file + opt_off + 112 + i * 8 + 4);
    }
    img->has_relocs = img->dir_count > DIR_BASERELOC && img->dirs[DIR_BASERELOC].size != 0;

    if (img->size_headers == 0 || img->size_headers > 0x100000) {
        kimi_err(c, KIMI_W32_ERR_FORMAT, "'%s' has a bad SizeOfHeaders (%u)\n", path,
                 img->size_headers);
        goto fail;
    }

    sec_off = opt_off + opt_size;
    if (sec_off + (size_t)nsec * 40 > file_len) {
        kimi_err(c, KIMI_W32_ERR_FORMAT, "'%s' has a truncated section table\n", path);
        goto fail;
    }
    img->nsec = (int)nsec;
    span = img->size_image;
    for (i = 0; i < nsec; i++) {
        const uint8_t *s = file + sec_off + i * 40;
        kimi_pe_section *ps = &img->sec[i];
        uint64_t end;

        memcpy(ps->name, s, 8);
        ps->name[8] = '\0';
        ps->vsize = rd32(s + 8);
        ps->va = rd32(s + 12);
        ps->raw_size = rd32(s + 16);
        ps->raw_off = rd32(s + 20);
        ps->chars = rd32(s + 36);

        end = (uint64_t)ps->va + (ps->vsize > ps->raw_size ? ps->vsize : ps->raw_size);
        if (end > span)
            span = end;
        if (ps->raw_size && (uint64_t)ps->raw_off + ps->raw_size > file_len) {
            kimi_err(c, KIMI_W32_ERR_FORMAT,
                     "'%s': section %s raw data lies outside the file\n", path, ps->name);
            goto fail;
        }
    }
    if (img->size_image == 0)
        img->size_image = (uint32_t)span;
    if (span > img->size_image) {
        kimi_err(c, KIMI_W32_ERR_FORMAT,
                 "'%s': sections extend past SizeOfImage (0x%x > 0x%x)\n", path,
                 (unsigned)span, img->size_image);
        goto fail;
    }

    if (img->dll_chars & IMAGE_FILE_DLL) {
        if (!allow_dll) {
            kimi_err(c, KIMI_W32_ERR_UNSUP,
                     "'%s' is a DLL; only console executables can be started\n", path);
            goto fail;
        }
    } else if (img->subsystem != IMAGE_SUBSYSTEM_WINDOWS_CUI &&
               (!allow_dll || (img->subsystem != 2 && img->subsystem != 3))) {
        kimi_err(c, KIMI_W32_ERR_UNSUP,
                 "'%s' uses subsystem %u; only console (CUI) images are supported\n",
                 path, img->subsystem);
        goto fail;
    }

    image_base = img->preferred & ~(uint64_t)0xfff;
    off = img->preferred & 0xfffull;
    map_len = align_up(off + img->size_image, page_size());

    /* Preferred base first: PE images are usually linked at 0x140000000 and
     * that is free in the host process, which avoids relocating at all. */
    map = (uint8_t *)mmap((void *)(uintptr_t)image_base, (size_t)map_len,
                          PROT_READ | PROT_WRITE,
                          MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
    if (map == MAP_FAILED)
        map = NULL;
    if (map) {
        mapped_at_preferred = 1;
    } else {
        map = (uint8_t *)mmap(NULL, (size_t)map_len, PROT_READ | PROT_WRITE,
                              MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (map == MAP_FAILED) {
            kimi_err(c, KIMI_W32_ERR_MAP, "cannot reserve 0x%llx bytes for image: %s\n",
                     (unsigned long long)map_len, strerror(errno));
            goto fail;
        }
    }

    img->map = map;
    img->map_len = (size_t)map_len;
    img->base = map + off;
    img->delta = (uint64_t)(uintptr_t)img->base - img->preferred;
    img->rebased = img->delta != 0;
    kimi_region_add((uint64_t)(uintptr_t)map, map_len);

    memcpy(img->base, file, img->size_headers < file_len ? img->size_headers : file_len);
    for (i = 0; i < nsec; i++) {
        const kimi_pe_section *ps = &img->sec[i];

        if (ps->raw_size)
            memcpy(img->base + ps->va, file + ps->raw_off, ps->raw_size);
    }

    /* TLS directory: record it now, instantiate it during process setup. */
    if (img->dir_count > DIR_TLS && img->dirs[DIR_TLS].rva) {
        const uint8_t *t = img->base + img->dirs[DIR_TLS].rva;

        if (img->dirs[DIR_TLS].rva + 40 <= img->size_image) {
            /* The TLS directory holds preferred-base virtual addresses.  They
             * are stored as RVAs here so that the process setup code can add
             * the (possibly rebased) image base at use time. */
            uint64_t rs = rd64(t), re = rd64(t + 8), ia = rd64(t + 16), cb = rd64(t + 24);

            img->has_tls = 1;
            img->tls_raw_start = rs > img->preferred ? rs - img->preferred : 0;
            img->tls_raw_end = re > img->preferred ? re - img->preferred : 0;
            img->tls_index_addr = ia > img->preferred ? ia - img->preferred : 0;
            img->tls_callbacks = cb > img->preferred ? cb - img->preferred : 0;
            img->tls_zero_fill = rd32(t + 32);
            img->tls_chars = rd32(t + 36);
        }
    }

    kimi_dbg("mapped '%s' at %p (preferred 0x%llx, delta 0x%llx, image 0x%x, secs %u)\n",
             path, (void *)img->base, (unsigned long long)img->preferred,
             (unsigned long long)img->delta, img->size_image, nsec);
    (void)mapped_at_preferred;
    free(file);
    return 0;

fail:
    if (map) {
        munmap(map, (size_t)map_len);
        img->map = NULL;
    }
    free(file);
    return -1;
}

void kimi_pe_unload(kimi_pe_image *img)
{
    if (img && img->map) {
        kimi_region_del((uint64_t)(uintptr_t)img->map);
        munmap(img->map, img->map_len);
        img->map = NULL;
        img->base = NULL;
    }
}

int kimi_pe_relocate(kimi_w32_ctx *c, kimi_pe_image *img)
{
    const uint8_t *p, *end;

    if (!img->has_relocs) {
        if (img->delta != 0) {
            kimi_err(c, KIMI_W32_ERR_RELOC,
                     "image has no base relocations and could not be mapped at its "
                     "preferred address 0x%llx (placed at %p)\n",
                     (unsigned long long)img->preferred, (void *)img->base);
            return KIMI_W32_ERR_RELOC;
        }
        return 0;
    }
    if (img->delta == 0)
        return 0;

    p = img->base + img->dirs[DIR_BASERELOC].rva;
    end = p + img->dirs[DIR_BASERELOC].size;
    while (p + 8 <= end) {
        uint32_t page_rva = rd32(p);
        uint32_t block = rd32(p + 4);
        uint32_t n, k;

        if (block < 8 || p + block > end) {
            kimi_err(c, KIMI_W32_ERR_RELOC, "corrupt base relocation block at rva 0x%x\n",
                     page_rva);
            return KIMI_W32_ERR_RELOC;
        }
        n = (block - 8) / 2;
        for (k = 0; k < n; k++) {
            uint16_t e = rd16(p + 8 + k * 2);
            uint32_t type = e >> 12;
            uint32_t rva = page_rva + (e & 0xfff);
            uint64_t target = rva;

            switch (type) {
            case 0:
                break;
            case 10: { /* IMAGE_REL_BASED_DIR64 */
                uint64_t *slot;

                if (target + 8 > img->size_image) {
                    kimi_err(c, KIMI_W32_ERR_RELOC,
                             "relocation at rva 0x%x is outside the image\n", rva);
                    return KIMI_W32_ERR_RELOC;
                }
                slot = (uint64_t *)(img->base + target);
                *slot += img->delta;
                break;
            }
            case 3: { /* IMAGE_REL_BASED_HIGHLOW, not expected in PE32+ */
                uint32_t *slot;

                if (target + 4 > img->size_image) {
                    kimi_err(c, KIMI_W32_ERR_RELOC,
                             "relocation at rva 0x%x is outside the image\n", rva);
                    return KIMI_W32_ERR_RELOC;
                }
                slot = (uint32_t *)(img->base + target);
                *slot += (uint32_t)img->delta;
                break;
            }
            default:
                kimi_err(c, KIMI_W32_ERR_RELOC,
                         "unsupported base relocation type %u at rva 0x%x\n", type, rva);
                return KIMI_W32_ERR_RELOC;
            }
        }
        p += block;
    }
    kimi_dbg("applied base relocations for delta 0x%llx\n",
             (unsigned long long)img->delta);
    return 0;
}

int kimi_pe_protect(kimi_w32_ctx *c, kimi_pe_image *img)
{
    size_t ps = page_size();
    int i;

    (void)c;
    for (i = 0; i < img->nsec; i++) {
        const kimi_pe_section *s = &img->sec[i];
        uint64_t lo, hi, len;
        int prot;

        len = s->vsize > s->raw_size ? s->vsize : s->raw_size;
        if (!len)
            continue;
        if ((s->chars & SCN_MEM_EXECUTE) && (s->chars & SCN_MEM_WRITE))
            prot = PROT_READ | PROT_WRITE | PROT_EXEC;
        else if (s->chars & SCN_MEM_EXECUTE)
            prot = (s->chars & SCN_MEM_WRITE) ? (PROT_READ | PROT_WRITE | PROT_EXEC)
                                              : (PROT_READ | PROT_EXEC);
        else if (s->chars & SCN_MEM_WRITE)
            prot = PROT_READ | PROT_WRITE;
        else
            prot = PROT_READ;

        lo = (uint64_t)(uintptr_t)img->base + s->va;
        hi = (uint64_t)(uintptr_t)img->base + s->va + len;
        lo &= ~(uint64_t)(ps - 1);
        hi = align_up(hi, ps);
        if (mprotect((void *)(uintptr_t)lo, (size_t)(hi - lo), prot) != 0)
            kimi_dbg("mprotect(%s) failed: %s\n", s->name, strerror(errno));
    }
    /* Headers are read-only once loaded. */
    if (img->size_headers) {
        uint64_t lo = (uint64_t)(uintptr_t)img->base;
        uint64_t hi = align_up((uint64_t)(uintptr_t)img->base + img->size_headers, ps);

        if (mprotect((void *)(uintptr_t)lo, (size_t)(hi - lo), PROT_READ) != 0)
            kimi_dbg("mprotect(headers) failed: %s\n", strerror(errno));
    }
    return 0;
}