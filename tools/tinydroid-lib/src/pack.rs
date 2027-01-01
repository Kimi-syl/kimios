//! On-demand boot pack: the Android image lives OUTSIDE the KimiOS base.
//!
//! Measured upstream image: 105,811,610 bytes. Embedding it breaks the
//! 100 MiB base cap before KimiOS itself. So the image ships as a
//! user-downloaded `.tdpack` file (compressed upstream ~37.5 MB) and the
//! base carries only this loader. Entries are classified so boot can
//! materialise the essential set and leave optional payloads (fonts,
//! ICU, extra native libs) unloaded until asked — RAM is the second cap.
//!
//! Format (little-endian, no dependencies):
//!   magic "KTD1" | u32 entry_count
//!   per entry: u16 path_len, path, u8 class, u64 offset, u64 len, u32 crc32
//!   then blobs concatenated. Offsets are absolute from file start.

use crate::{BootImage, MemFs, BASE_CAP_BYTES};

pub const PACK_MAGIC: &[u8; 4] = b"KTD1";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PackClass { Essential = 0, Optional = 1 }
impl PackClass {
    fn from_u8(v: u8) -> Result<Self, String> {
        match v { 0 => Ok(Self::Essential), 1 => Ok(Self::Optional),
            _ => Err(format!("bad pack class {v}")) }
    }
}

/// Boot-critical paths stay essential; bulky payloads are optional.
/// Anything unrecognised defaults essential — trimming must never
/// silently drop a file the framework expects at boot.
pub fn classify(path: &str) -> PackClass {
    let p = path.trim_start_matches('/');
    if p.starts_with("system/fonts/") || p.contains("/icu/")
        || p.starts_with("system/lib64/") && !p.contains("libicu")
        || p.ends_with(".ttf") || p.ends_with(".otf") {
        PackClass::Optional
    } else { PackClass::Essential }
}

#[derive(Clone, Debug)]
pub struct PackEntry { pub path: String, pub class: PackClass, pub offset: u64, pub len: u64, pub crc32: u32 }

#[derive(Clone, Debug, Default)]
pub struct PackStats {
    pub pack_bytes: u64, pub essential_bytes: u64, pub optional_bytes: u64,
    pub entries: usize, pub base_bytes: u64,
}
impl PackStats {
    /// Base carries the loader only; the pack is external by design.
    pub fn fits_base_cap(&self) -> bool { self.base_bytes <= BASE_CAP_BYTES }
}

pub struct BootPack { bytes: Vec<u8>, pub entries: Vec<PackEntry> }

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 { crc = (crc >> 1) ^ (0xedb8_8320 & (0u32).wrapping_sub(crc & 1)); }
    }
    !crc
}

impl BootPack {
    /// Build a pack from (path, bytes) pairs, e.g. a walked image tree.
    pub fn build(files: &[(String, Vec<u8>)]) -> Vec<u8> {
        let mut header_len = 8usize;
        for (p, _) in files { header_len += 2 + p.len() + 1 + 8 + 8 + 4; }
        let mut out = Vec::new();
        out.extend_from_slice(PACK_MAGIC);
        out.extend_from_slice(&(files.len() as u32).to_le_bytes());
        let mut offset = header_len as u64;
        for (p, b) in files {
            out.extend_from_slice(&(p.len() as u16).to_le_bytes());
            out.extend_from_slice(p.as_bytes());
            out.push(classify(p) as u8);
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(&(b.len() as u64).to_le_bytes());
            out.extend_from_slice(&crc32(b).to_le_bytes());
            offset += b.len() as u64;
        }
        for (_, b) in files { out.extend_from_slice(b); }
        out
    }

    pub fn open(bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.len() < 8 || &bytes[..4] != PACK_MAGIC {
            return Err("not a KTD1 boot pack".into());
        }
        let count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let mut pos = 8usize;
        let mut entries = Vec::with_capacity(count);
        let take = |bytes: &[u8], pos: &mut usize, n: usize| -> Result<Vec<u8>, String> {
            let end = pos.checked_add(n).filter(|e| *e <= bytes.len())
                .ok_or("truncated pack header")?;
            let v = bytes[*pos..end].to_vec(); *pos = end; Ok(v)
        };
        for _ in 0..count {
            let plen = u16::from_le_bytes(take(&bytes, &mut pos, 2)?.try_into().unwrap()) as usize;
            let path = String::from_utf8(take(&bytes, &mut pos, plen)?)
                .map_err(|_| "pack path not utf8")?;
            if path.contains("..") { return Err(format!("pack path escapes: {path}")); }
            let class = PackClass::from_u8(take(&bytes, &mut pos, 1)?[0])?;
            let offset = u64::from_le_bytes(take(&bytes, &mut pos, 8)?.try_into().unwrap());
            let len = u64::from_le_bytes(take(&bytes, &mut pos, 8)?.try_into().unwrap());
            let crc = u32::from_le_bytes(take(&bytes, &mut pos, 4)?.try_into().unwrap());
            if offset.checked_add(len).map_or(true, |e| e > bytes.len() as u64) {
                return Err(format!("pack entry {path} out of bounds"));
            }
            entries.push(PackEntry { path, class, offset, len, crc32: crc });
        }
        Ok(BootPack { bytes, entries })
    }

    pub fn stats(&self) -> PackStats {
        let mut s = PackStats { pack_bytes: self.bytes.len() as u64,
            entries: self.entries.len(), base_bytes: 0, ..Default::default() };
        for e in &self.entries {
            match e.class { PackClass::Essential => s.essential_bytes += e.len,
                PackClass::Optional => s.optional_bytes += e.len }
        }
        s
    }

    pub fn entry_bytes(&self, e: &PackEntry) -> Result<&[u8], String> {
        let data = &self.bytes[e.offset as usize..(e.offset + e.len) as usize];
        if crc32(data) != e.crc32 { return Err(format!("pack entry {} crc mismatch", e.path)); }
        Ok(data)
    }

    /// Materialise essential entries only into a BootImage-shaped pair:
    /// boot classpath (dex order preserved) + guest fs. Optional payloads
    /// stay in the pack until `seed_optional` is called — that is the
    /// RAM saving vs seeding the whole 100.9 MiB tree.
    pub fn boot_image(&self) -> Result<BootImage, String> {
        let get = |path: &str| -> Result<Vec<u8>, String> {
            let e = self.entries.iter().find(|e| e.path == path)
                .ok_or_else(|| format!("pack missing {path}"))?;
            Ok(self.entry_bytes(e)?.to_vec())
        };
        let own = get("system/framework/tinydroid.dex")?;
        if own.len() < 8 || &own[..4] != b"dex\n" { return Err("tinydroid.dex not dex".into()); }
        let mut boot = vec![("/system/framework/tinydroid.jar".to_string(), own)];
        for i in 1.. {
            let name = if i == 1 { "classes.dex".into() } else { format!("classes{i}.dex") };
            match get(&format!("system/framework/{name}")) {
                Ok(b) => {
                    if b.len() < 8 || &b[..4] != b"dex\n" { return Err(format!("{name} not dex")); }
                    boot.push(("/system/framework/framework.jar".into(), b));
                }
                Err(_) if i == 1 => return Err("pack missing classes.dex".into()),
                Err(_) => break,
            }
        }
        let _ = get("system/app/home.apk")?;
        let _ = get("NOTICE.txt")?;
        let mut fs = MemFs::new();
        let mut seeded = 0u64;
        for e in &self.entries {
            if e.class == PackClass::Essential && !crate::is_boot_dex(&e.path) {
                fs.seed(&format!("/{}", e.path), self.entry_bytes(e)?.to_vec());
                seeded += e.len;
            }
        }
        let dex_bytes = boot.iter().map(|(_, b)| b.len() as u64).sum();
        Ok(BootImage { boot, fs, image_bytes: seeded + dex_bytes, dex_bytes,
            file_count: self.entries.len() })
    }

    /// Load optional payloads matching a prefix into an existing guest fs
    /// on demand (fonts before first text draw, ICU before locale use).
    pub fn seed_optional(&self, fs: &mut MemFs, prefix: &str) -> Result<u64, String> {
        let mut n = 0u64;
        for e in &self.entries {
            if e.class == PackClass::Optional && e.path.starts_with(prefix) {
                fs.seed(&format!("/{}", e.path), self.entry_bytes(e)?.to_vec());
                n += e.len;
            }
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Vec<(String, Vec<u8>)> {
        vec![
            ("system/framework/tinydroid.dex".into(), b"dex\n035\0own".to_vec()),
            ("system/framework/classes.dex".into(), b"dex\n035\0fw".to_vec()),
            ("system/app/home.apk".into(), b"PKhome".to_vec()),
            ("NOTICE.txt".into(), b"lic".to_vec()),
            ("system/fonts/Roboto.ttf".into(), vec![7u8; 1000]),
            ("apex/x/etc/icu/icudt.dat".into(), vec![9u8; 500]),
        ]
    }
    #[test]
    fn pack_roundtrip_trim_and_stats() {
        let pack = BootPack::open(BootPack::build(&sample())).unwrap();
        let s = pack.stats();
        assert_eq!(s.entries, 6);
        assert_eq!(s.optional_bytes, 1500);
        assert!(s.essential_bytes < s.pack_bytes);
        assert_eq!(s.base_bytes, 0);
        assert!(s.fits_base_cap());
        let img = pack.boot_image().unwrap();
        // Optional payloads not seeded; boot dex not duplicated in fs.
        assert!(img.fs.read_file("/system/fonts/Roboto.ttf").is_none());
        assert!(img.fs.read_file("/system/framework/classes.dex").is_none());
        assert!(img.fs.read_file("/system/app/home.apk").is_some());
        let mut fs = img.fs;
        assert_eq!(pack.seed_optional(&mut fs, "system/fonts/").unwrap(), 1000);
        assert!(fs.read_file("/system/fonts/Roboto.ttf").is_some());
    }
    #[test]
    fn pack_rejects_garbage_and_corruption() {
        assert!(BootPack::open(b"nope".to_vec()).is_err());
        let mut bytes = BootPack::build(&sample());
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        let pack = BootPack::open(bytes).unwrap();
        let e = pack.entries.last().unwrap().clone();
        assert!(pack.entry_bytes(&e).is_err());
    }
}
