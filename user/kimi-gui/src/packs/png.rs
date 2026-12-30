//! Lossless snapshot for the five procedural wallpapers. The six illustrated
//! designs and imported artwork are always exported as their original bytes.
use libkimi::zip::crc32;

pub(super) fn procedural(style: u8, out: &mut [u8]) -> Option<usize> {
    const W: usize = 1080;
    const H: usize = 1920;
    const ROW: usize = W * 3 + 1;
    const BLOCK: usize = 65535 / ROW;
    let idat = 2 + H * ROW + H.div_ceil(BLOCK) * 5 + 4;
    let end = 41 + idat;
    let out = out.get_mut(..end + 16)?;
    out[..16].copy_from_slice(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
    out[16..20].copy_from_slice(&(W as u32).to_be_bytes());
    out[20..24].copy_from_slice(&(H as u32).to_be_bytes());
    out[24..29].copy_from_slice(&[8, 2, 0, 0, 0]);
    let crc = crc32(&out[12..29]);
    out[29..33].copy_from_slice(&crc.to_be_bytes());
    out[33..37].copy_from_slice(&(idat as u32).to_be_bytes());
    out[37..43].copy_from_slice(b"IDAT\x78\x01");
    let mut at = 43;
    let (mut a, mut b) = (1u32, 0u32);
    crate::wallpaper::with_plate(|pixels| {
        let screen = crate::draw::Screen::new(
            pixels.as_mut_ptr() as u64,
            W as u64,
            H as u64,
            (W * 4) as u64,
        );
        crate::wallpaper::draw(&screen, style);
        for y in 0..H {
            if y % BLOCK == 0 {
                let n = ((H - y).min(BLOCK) * ROW) as u16;
                out[at] = u8::from(y + BLOCK >= H);
                out[at + 1..at + 3].copy_from_slice(&n.to_le_bytes());
                out[at + 3..at + 5].copy_from_slice(&(!n).to_le_bytes());
                at += 5;
            }
            out[at] = 0;
            let start = at;
            at += 1;
            for &pixel in &pixels[y * W..(y + 1) * W] {
                out[at..at + 3].copy_from_slice(&pixel.to_be_bytes()[1..]);
                at += 3;
            }
            for &v in &out[start..at] {
                a += v as u32;
                b += a;
            }
            a %= 65521;
            b %= 65521;
        }
    });
    out[at..end].copy_from_slice(&((b << 16) | a).to_be_bytes());
    let crc = crc32(&out[37..end]);
    out[end..end + 4].copy_from_slice(&crc.to_be_bytes());
    out[end + 4..].copy_from_slice(b"\0\0\0\0IEND\xaeB\x60\x82");
    Some(out.len())
}
