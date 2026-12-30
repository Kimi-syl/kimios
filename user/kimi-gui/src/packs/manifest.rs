//! Flat manifest fields with bounded strings. Unknown extension values are
//! skipped structurally, so a nested key cannot shadow a top-level filename.
use core::{
    fmt::{self, Write},
    str,
};

#[derive(Clone, Copy)]
pub(super) struct Text<const N: usize> {
    buf: [u8; N],
    len: usize,
}
impl<const N: usize> Text<N> {
    pub const fn empty() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }
    pub fn new(s: &str) -> Option<Self> {
        let mut out = Self::empty();
        out.write_str(s).ok()?;
        Some(out)
    }
    pub fn string(&self) -> &str {
        str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
    pub fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    fn decode(s: &str) -> Option<Self> {
        let mut out = Self::empty();
        let mut iter = s.chars();
        while let Some(c) = iter.next() {
            let c = match c {
                '\\' => match iter.next()? {
                    v @ ('\\' | '/' | '"') => v,
                    'u' => {
                        let hex = |it: &mut str::Chars| -> Option<u32> {
                            let mut v = 0;
                            for _ in 0..4 {
                                v = v * 16 + it.next()?.to_digit(16)?;
                            }
                            Some(v)
                        };
                        let mut cp = hex(&mut iter)?;
                        if (0xd800..=0xdbff).contains(&cp) {
                            if iter.next() != Some('\\') || iter.next() != Some('u') {
                                return None;
                            }
                            let low = hex(&mut iter)?;
                            if !(0xdc00..=0xdfff).contains(&low) {
                                return None;
                            }
                            cp = 0x10000 + (cp - 0xd800) * 1024 + low - 0xdc00;
                        }
                        char::from_u32(cp)?
                    }
                    _ => return None,
                },
                _ => c,
            };
            if c.is_control() {
                return None;
            }
            out.write_char(c).ok()?;
        }
        Some(out)
    }
}
impl<const N: usize> Write for Text<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        if end > N {
            return Err(fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

struct Parser<'a>(&'a [u8]);
impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while matches!(self.0.first(), Some(b' ' | b'\n' | b'\t' | b'\r')) {
            self.0 = &self.0[1..];
        }
    }
    fn take(&mut self, b: u8) -> bool {
        self.ws();
        if self.0.first() == Some(&b) {
            self.0 = &self.0[1..];
            true
        } else {
            false
        }
    }
    fn string(&mut self) -> Option<&'a str> {
        if !self.take(b'"') {
            return None;
        }
        let start = self.0;
        while let Some((&b, tail)) = self.0.split_first() {
            self.0 = tail;
            match b {
                b'"' => return str::from_utf8(&start[..start.len() - tail.len() - 1]).ok(),
                0..=31 => return None,
                b'\\' => {
                    let (&esc, rest) = self.0.split_first()?;
                    self.0 = rest;
                    match esc {
                        b'\\' | b'"' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' if self.0.get(..4)?.iter().all(u8::is_ascii_hexdigit) => {
                            self.0 = &self.0[4..]
                        }
                        _ => return None,
                    }
                }
                _ => {}
            }
        }
        None
    }
    fn value(&mut self, depth: usize) -> Option<(&'a str, bool)> {
        if depth > 8 {
            return None;
        }
        self.ws();
        if self.0.first() == Some(&b'"') {
            return Some((self.string()?, true));
        }
        let start = self.0;
        if matches!(start.first(), Some(b'{' | b'[')) {
            self.0 = &start[1..];
            let end = if start[0] == b'{' { b'}' } else { b']' };
            if !self.take(end) {
                loop {
                    if end == b'}' {
                        self.string()?;
                        if !self.take(b':') {
                            return None;
                        }
                    }
                    self.value(depth + 1)?;
                    if self.take(end) {
                        break;
                    }
                    if !self.take(b',') {
                        return None;
                    }
                }
            }
        } else {
            let n = start
                .iter()
                .position(|b| matches!(b, b',' | b']' | b'}' | b' ' | b'\n' | b'\t' | b'\r'))?;
            let value = str::from_utf8(&start[..n]).ok()?;
            if !matches!(value, "true" | "false" | "null") {
                let digits = value.strip_prefix('-').unwrap_or(value);
                if digits.is_empty()
                    || digits.len() > 1 && digits.starts_with('0')
                    || !digits.as_bytes().iter().all(u8::is_ascii_digit)
                {
                    return None;
                }
            }
            self.0 = &start[n..];
        }
        Some((
            str::from_utf8(&start[..start.len() - self.0.len()]).ok()?,
            false,
        ))
    }
}

pub(super) struct Document<'a> {
    fields: [(&'a str, &'a str, bool); 40],
    count: usize,
}
impl<'a> Document<'a> {
    pub fn parse(data: &'a [u8]) -> Option<Self> {
        str::from_utf8(data).ok()?;
        let mut p = Parser(data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data));
        let mut doc = Document {
            fields: [("", "", false); 40],
            count: 0,
        };
        if !p.take(b'{') {
            return None;
        }
        loop {
            let key = p.string()?;
            if key.contains('\\') || doc.get(key).is_some() || !p.take(b':') {
                return None;
            }
            let (value, quoted) = p.value(0)?;
            *doc.fields.get_mut(doc.count)? = (key, value, quoted);
            doc.count += 1;
            if p.take(b'}') {
                break;
            }
            if !p.take(b',') {
                return None;
            }
        }
        p.ws();
        p.0.is_empty().then_some(doc)
    }
    fn get(&self, key: &str) -> Option<(&'a str, bool)> {
        self.fields[..self.count]
            .iter()
            .find(|f| f.0 == key)
            .map(|f| (f.1, f.2))
    }
    pub fn text<const N: usize>(&self, key: &str, default: &str) -> Option<Text<N>> {
        match self.get(key) {
            Some((v, true)) => Text::decode(v),
            Some(("null", false)) | None => Text::new(default),
            _ => None,
        }
    }
    pub fn raw(&self, key: &str) -> Option<&'a str> {
        self.get(key).and_then(|(v, q)| (!q).then_some(v))
    }
}
