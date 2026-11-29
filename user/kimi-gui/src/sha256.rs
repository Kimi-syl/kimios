//! SHA-256 and base64url, both `no_std` and allocation-free.
//!
//! These exist for one reason: VRoid Hub's OAuth endpoint only accepts
//! `code_challenge_method=S256` (see `docs/vroid-hub-api.md`), so the client
//! cannot begin the authorization flow without a PKCE challenge. Keeping the
//! implementation here also means it is testable on the host, away from the
//! emulator.
//!
//! No heap, no `std` — the caller supplies the output buffer.

/// Round constants: the first 32 bits of the fractional parts of the cube roots
/// of the first 64 primes.
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// Compress one 64-byte block into the state.
fn compress(state: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        let o = i * 4;
        w[i] = u32::from_be_bytes([block[o], block[o + 1], block[o + 2], block[o + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let (mut a, mut b, mut c, mut d) = (state[0], state[1], state[2], state[3]);
    let (mut e, mut f, mut g, mut h) = (state[4], state[5], state[6], state[7]);

    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

/// SHA-256 of `input`, with the length encoded in bits as the spec requires.
///
/// Padding is built one 64-byte block at a time so no temporary buffer is
/// needed for the whole message.
pub fn sha256(input: &[u8]) -> [u8; 32] {
    let mut state = H0;
    let mut i = 0;

    // Whole blocks straight from the input.
    while i + 64 <= input.len() {
        compress(&mut state, &input[i..i + 64]);
        i += 64;
    }

    // Tail: the remaining bytes, then 0x80, then zeros, then the bit length.
    let mut tail = [0u8; 128];
    let rest = input.len() - i;
    tail[..rest].copy_from_slice(&input[i..]);
    tail[rest] = 0x80;
    let tail_len = if rest + 1 + 8 <= 64 { 64 } else { 128 };

    let bits = (input.len() as u64).wrapping_mul(8);
    tail[tail_len - 8..tail_len].copy_from_slice(&bits.to_be_bytes());

    compress(&mut state, &tail[..64]);
    if tail_len == 128 {
        compress(&mut state, &tail[64..128]);
    }

    let mut out = [0u8; 32];
    for (n, word) in state.iter().enumerate() {
        out[n * 4..n * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// base64url (RFC 4648 §5) **without** padding, which is what RFC 7636 asks for.
///
/// Writes into `out` and returns the number of bytes written, or 0 if `out` is
/// too small. `out` needs `ceil(src.len() * 4 / 3)` bytes.
pub fn base64url(src: &[u8], out: &mut [u8]) -> usize {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

    let mut n = 0;
    let mut i = 0;
    while i + 3 <= src.len() {
        let v = ((src[i] as u32) << 16) | ((src[i + 1] as u32) << 8) | (src[i + 2] as u32);
        if n + 4 > out.len() {
            return 0;
        }
        out[n] = ALPHABET[((v >> 18) & 63) as usize];
        out[n + 1] = ALPHABET[((v >> 12) & 63) as usize];
        out[n + 2] = ALPHABET[((v >> 6) & 63) as usize];
        out[n + 3] = ALPHABET[(v & 63) as usize];
        n += 4;
        i += 3;
    }

    let rem = src.len() - i;
    if rem == 1 {
        if n + 2 > out.len() {
            return 0;
        }
        let v = (src[i] as u32) << 16;
        out[n] = ALPHABET[((v >> 18) & 63) as usize];
        out[n + 1] = ALPHABET[((v >> 12) & 63) as usize];
        n += 2;
    } else if rem == 2 {
        if n + 3 > out.len() {
            return 0;
        }
        let v = ((src[i] as u32) << 16) | ((src[i + 1] as u32) << 8);
        out[n] = ALPHABET[((v >> 18) & 63) as usize];
        out[n + 1] = ALPHABET[((v >> 12) & 63) as usize];
        out[n + 2] = ALPHABET[((v >> 6) & 63) as usize];
        n += 3;
    }
    n
}

/// Length of the base64url encoding of `len` bytes, without padding.
pub fn base64url_len(len: usize) -> usize {
    len / 3 * 4 + match len % 3 {
        0 => 0,
        1 => 2,
        _ => 3,
    }
}

/// PKCE challenge for a verifier: `base64url(sha256(verifier))`.
///
/// A SHA-256 digest is 32 bytes, so the challenge is always 43 characters.
pub fn pkce_challenge(verifier: &[u8]) -> [u8; 43] {
    let digest = sha256(verifier);
    let mut buf = [0u8; 44];
    let n = base64url(&digest, &mut buf);
    let mut out = [0u8; 43];
    out.copy_from_slice(&buf[..n]);
    out
}

/// Fill `out` with a PKCE verifier of the allowed shape, derived from `seed`.
///
/// RFC 7636 wants 43–128 characters from `[A-Za-z0-9-._~]`, so 64 characters
/// from the base64url alphabet is comfortably inside the range. Deterministic
/// from `seed` purely so the host harness can assert on it; on the device the
/// seed is the clock, which is enough for a one-shot verifier that is never
/// reused.
pub fn make_verifier(seed: u64, out: &mut [u8]) -> usize {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let n = out.len().min(64);
    let mut x = seed ^ 0x9e37_79b9_7f4a_7c15;
    for slot in out.iter_mut().take(n) {
        // xorshift64*, cheap and good enough for a nonce.
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        let r = x.wrapping_mul(0x2545_f491_4f6c_dd1d);
        *slot = ALPHABET[(r >> 58) as usize & 63];
    }
    n
}
