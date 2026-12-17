import io

p = 'user/kimi-gui/src/draw.rs'
s = io.open(p, encoding='utf-8').read()

old = """    /// Integer square root, used by the rounded-image mask.
    fn isqrt(value: i64) -> i64 {
        let mut v = value.max(0);
        let mut result = 0i64;
        let mut bit = 1i64 << 30;"""
new = """    /// Integer square root, shared with the painter's rounded-corner masks.
    pub fn isqrt(value: u64) -> u64 {
        let mut v = value;
        let mut result = 0u64;
        let mut bit = 1u64 << 62;"""
assert old in s, 'isqrt header not found'
s = s.replace(old, new)

old2 = "                let cover = (r - Self::isqrt(dxl * dxl + dyl * dyl) + 8).clamp(0, 16);"
new2 = """                let dist = Self::isqrt((dxl * dxl + dyl * dyl) as u64) as i64;
                let cover = (r - dist + 8).clamp(0, 16);"""
assert old2 in s, 'isqrt call not found'
s = s.replace(old2, new2)

io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('ok')