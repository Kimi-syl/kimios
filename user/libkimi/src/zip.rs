//! Bounded ZIP interchange for data-only packs. The caller supplies all storage.
//! Archive paths are keys, never destinations. No ZIP64, encryption or links.
use core::str;

const MAX_FILES: usize = 64;
const MAX_EXPANDED: usize = 24 << 20;
const LOCAL: u32 = 0x04034b50;
const CENTRAL: u32 = 0x02014b50;
const END: u32 = 0x06054b50;

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            c = (c >> 1) ^ if c & 1 != 0 { 0xedb88320 } else { 0 };
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

pub fn crc32(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = crc_table();
    !bytes
        .iter()
        .fold(!0u32, |c, &b| (c >> 8) ^ TABLE[((c as u8) ^ b) as usize])
}

fn word(data: &[u8], off: usize) -> usize {
    u16::from_le_bytes([data[off], data[off + 1]]) as usize
}
fn long(data: &[u8], off: usize) -> u32 {
    word(data, off) as u32 | (word(data, off + 2) as u32) << 16
}
fn safe(name: &str) -> bool {
    let file = name.strip_suffix('/').unwrap_or(name);
    name.len() <= 255
        && !name.contains(['\\', ':'])
        && !name.chars().any(char::is_control)
        && file.split('/').all(|s| !matches!(s, "" | "." | ".."))
}

#[derive(Clone, Copy, Default)]
struct Entry<'a> {
    name: &'a str,
    bytes: &'a [u8],
    size: usize,
    crc: u32,
    deflate: bool,
}

pub struct Archive<'a> {
    entries: [Entry<'a>; MAX_FILES],
    count: usize,
}

impl<'a> Archive<'a> {
    pub fn open(data: &'a [u8]) -> Option<Self> {
        // The end record may be followed by a ZIP comment.
        let start = data.len().checked_sub(22)?;
        let end = (start.saturating_sub(65535)..=start)
            .rev()
            .find(|&pos| long(data, pos) == END && word(data, pos + 20) == start - pos)?;
        let footer = &data[end..];
        let count = word(footer, 10);
        let cd = long(footer, 16) as usize;
        if count == 0
            || count > MAX_FILES
            || long(footer, 4) != 0
            || word(footer, 8) != count
            || cd.checked_add(long(footer, 12) as usize)? != end
        {
            return None;
        }
        let mut archive = Self {
            entries: [Entry::default(); MAX_FILES],
            count,
        };
        let mut rest = data.get(cd..end)?;
        let mut total = 0usize;
        for idx in 0..count {
            let c = rest.get(..46)?;
            let flags = word(c, 8);
            let method = word(c, 10);
            if long(c, 0) != CENTRAL
                || flags & !0x080e != 0
                || !matches!(method, 0 | 8)
                || word(c, 34) != 0
                || long(c, 38) >> 28 == 10
            {
                return None;
            }
            let packed = long(c, 20) as usize;
            let size = long(c, 24) as usize;
            total = total.checked_add(size)?;
            if total > MAX_EXPANDED || (method == 0 && size != packed) {
                return None;
            }
            let len = word(c, 28);
            let name = str::from_utf8(rest.get(46..46 + len)?).ok()?;
            if !safe(name)
                || archive.entries[..idx]
                    .iter()
                    .any(|e| e.name.eq_ignore_ascii_case(name))
            {
                return None;
            }
            rest = rest.get(46 + len + word(c, 30) + word(c, 32)..)?;
            let offset = long(c, 42) as usize;
            let local = data.get(offset..cd)?;
            let h = local.get(..30)?;
            if long(h, 0) != LOCAL
                || word(h, 6) != flags
                || word(h, 8) != method
                || word(h, 26) != len
                || local.get(30..30 + len)? != name.as_bytes()
            {
                return None;
            }
            if flags & 8 == 0 && h[14..26] != c[16..28] {
                return None;
            }
            let bytes = local.get(30 + len + word(h, 28)..)?.get(..packed)?;
            archive.entries[idx] = Entry {
                name,
                bytes,
                size,
                crc: long(c, 16),
                deflate: method == 8,
            };
        }
        rest.is_empty().then_some(archive)
    }

    fn find(&self, name: &str) -> Option<Entry<'a>> {
        self.entries[..self.count]
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
            .copied()
    }
    pub fn has(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// Return stored assets without a copy, or inflate into a bounded buffer.
    pub fn read<'b>(&'b self, name: &str, out: &'b mut [u8]) -> Option<&'b [u8]> {
        let e = self.find(name)?;
        let dst = out.get_mut(..e.size)?;
        let value = if e.deflate {
            if !crate::apk::inflate_exact(e.bytes, dst) {
                return None;
            }
            &*dst
        } else {
            e.bytes
        };
        (crc32(value) == e.crc).then_some(value)
    }
}

/// The wallpapers and atlas are already compressed. Writing STORE records is
/// fast, deterministic and readable by standard unzip tools.
pub fn encode(entries: &[(&str, &[u8])], out: &mut [u8]) -> Option<usize> {
    if entries.is_empty() || entries.len() > MAX_FILES {
        return None;
    }
    let mut offsets = [0u32; MAX_FILES];
    let mut at = 0usize;
    for (i, &(name, bytes)) in entries.iter().enumerate() {
        if !safe(name)
            || bytes.len() > MAX_EXPANDED
            || entries[..i].iter().any(|v| v.0.eq_ignore_ascii_case(name))
        {
            return None;
        }
        offsets[i] = u32::try_from(at).ok()?;
        let len = 30 + name.len() + bytes.len();
        let record = out.get_mut(at..at + len)?;
        record[..30].fill(0);
        record[..4].copy_from_slice(&LOCAL.to_le_bytes());
        record[4] = 20;
        record[7] = 8; // UTF-8 names
        record[12] = 33; // DOS epoch, 1980-01-01
        record[14..18].copy_from_slice(&crc32(bytes).to_le_bytes());
        let size = (bytes.len() as u32).to_le_bytes();
        record[18..22].copy_from_slice(&size);
        record[22..26].copy_from_slice(&size);
        record[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        record[30..30 + name.len()].copy_from_slice(name.as_bytes());
        record[30 + name.len()..].copy_from_slice(bytes);
        at += len;
    }
    let start = at;
    for (i, &(name, _)) in entries.iter().enumerate() {
        let pos = offsets[i] as usize;
        let (before, after) = out.split_at_mut(at);
        let row = after.get_mut(..46 + name.len())?;
        row[..46].fill(0);
        row[..4].copy_from_slice(&CENTRAL.to_le_bytes());
        row[4] = 20;
        row[6..32].copy_from_slice(&before[pos + 4..pos + 30]);
        row[42..46].copy_from_slice(&offsets[i].to_le_bytes());
        row[46..].copy_from_slice(name.as_bytes());
        at += row.len();
    }
    let end = out.get_mut(at..at + 22)?;
    end.fill(0);
    end[..4].copy_from_slice(&END.to_le_bytes());
    end[8] = entries.len() as u8;
    end[10] = end[8];
    end[12..16].copy_from_slice(&((at - start) as u32).to_le_bytes());
    end[16..20].copy_from_slice(&(start as u32).to_le_bytes());
    Some(at + 22)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_corruption() {
        let mut data = [0; 1024];
        let n = encode(
            &[("manifest.json", b"{}"), ("images/夜.png", b"abc")],
            &mut data,
        )
        .unwrap();
        let mut tmp = [0; 4];
        let z = Archive::open(&data[..n]).unwrap();
        assert_eq!(z.read("images/夜.png", &mut tmp), Some(&b"abc"[..]));
        assert!(z.read("images/夜.png", &mut [0; 2]).is_none());
        for at in 0..n {
            assert!(Archive::open(&data[..at]).is_none());
        }
        data[43] ^= 1;
        assert!(Archive::open(&data[..n])
            .unwrap()
            .read("manifest.json", &mut tmp)
            .is_none());
        data[30] = b'/';
        assert!(Archive::open(&data[..n]).is_none());
    }
    #[test]
    fn no_ambiguous_paths() {
        for bad in [
            "", "../x", "f/../p", "/abs", "a\\b", ".", "a//b", "C:bad", "nul\0x",
        ] {
            assert!(encode(&[(bad, b"1")], &mut [0; 256]).is_none());
        }
        assert!(encode(&[("X", b"a"), ("x", b"b")], &mut [0; 256]).is_none());
    }
    #[test]
    fn rejects_truncated_deflate() {
        let bytes = [0xcb, 0x48, 0xcd, 0xc9, 0xc9, 7, 0];
        let mut buf = [0u8; 5];
        assert!(crate::apk::inflate_exact(&bytes, &mut buf));
        assert_eq!(&buf, b"hello");
        assert!(!crate::apk::inflate_exact(&bytes[..6], &mut buf));
        assert_eq!(crc32(b"123456789"), 0xcbf43926);
    }
}
