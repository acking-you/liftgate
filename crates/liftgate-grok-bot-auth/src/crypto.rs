//! Pure safe-Rust cryptographic primitives for Chromium/Electron `safeStorage` (`OSCrypt`)
//! credential decryption, with zero external crypto dependencies and zero raw slice indexing:
//!
//! - **SHA-1** (FIPS 180-4), **HMAC-SHA1** (RFC 2104), and **PBKDF2-HMAC-SHA1** (RFC 2898 / RFC 6070).
//! - **AES-128** and **AES-256** block ciphers (FIPS 197).
//! - **AES-128-CBC** with PKCS#7 unpadding (`IV = [0x20; 16]`, `"v10"` / `"v11"` prefix for macOS & Linux `OSCrypt`).
//! - **AES-256-GCM** authenticated decryption (NIST SP 800-38D, 12-byte nonce + ciphertext + 16-byte tag, `"v10"` prefix for Windows `OSCrypt`).

use thiserror::Error;

/// Chromium/Electron `OSCrypt` fixed 16-space IV (`[0x20; 16]`) for AES-128-CBC on macOS & Linux.
pub const OSCRYPT_CBC_IV: [u8; 16] = [0x20; 16];

/// Chromium/Electron `OSCrypt` PBKDF2 salt (`"saltysalt"`) on macOS & Linux.
pub const OSCRYPT_PBKDF2_SALT: &[u8] = b"saltysalt";

/// Chromium/Electron `OSCrypt` PBKDF2 iteration count on macOS (`1003`).
pub const OSCRYPT_MACOS_ITERATIONS: u32 = 1003;

/// Chromium/Electron `OSCrypt` PBKDF2 iteration count on Linux (`1`).
pub const OSCRYPT_LINUX_ITERATIONS: u32 = 1;

/// Chromium/Electron `OSCrypt` fallback `basic_text` password on Linux (`"peanuts"`).
pub const OSCRYPT_LINUX_PEANUTS_PASSWORD: &[u8] = b"peanuts";

/// AES block size in bytes (`128` bits).
pub const AES_BLOCK_BYTES: usize = 16;

/// AES-256-GCM standard 96-bit nonce length in bytes.
pub const AES_GCM_NONCE_BYTES: usize = 12;

/// AES-256-GCM 128-bit authentication tag length in bytes.
pub const AES_GCM_TAG_BYTES: usize = 16;

/// Errors returned by symmetric decryption or key derivation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum CryptoError {
    /// PBKDF2 was invoked with `iterations == 0`.
    #[error("PBKDF2 iteration count must be non-zero")]
    InvalidIterations,

    /// Encrypted `OSCrypt` blob did not carry the expected `"v10"` or `"v11"` prefix.
    #[error("encrypted safeStorage payload is missing expected version prefix")]
    MissingVersionPrefix,

    /// AES-CBC ciphertext is empty or not a multiple of 16 bytes, or AES-GCM payload is too short.
    #[error("ciphertext length ({len} bytes) is invalid for {algorithm}")]
    InvalidCiphertextLength { algorithm: &'static str, len: usize },

    /// AES-CBC PKCS#7 padding validation failed.
    #[error("invalid PKCS#7 padding in AES-128-CBC plaintext")]
    InvalidPadding,

    /// AES-256-GCM authentication tag verification failed.
    #[error("AES-256-GCM authentication tag mismatch")]
    AuthenticationFailed,
}

// ============================================================================
// SHA-1 (FIPS 180-4), HMAC-SHA1 (RFC 2104), and PBKDF2-HMAC-SHA1 (RFC 2898)
// ============================================================================

const SHA1_BLOCK_BYTES: usize = 64;
const SHA1_DIGEST_BYTES: usize = 20;

/// Streaming FIPS 180-4 SHA-1 hasher (used solely for Chromium `OSCrypt` PBKDF2-HMAC-SHA1 key derivation).
#[derive(Clone, Debug)]
pub struct Sha1 {
    state: [u32; 5],
    block: [u8; SHA1_BLOCK_BYTES],
    block_len: usize,
    total_bytes: u64,
}

impl Default for Sha1 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha1 {
    /// Creates a new SHA-1 state initialized with the FIPS 180-4 constants.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: [
                0x6745_2301,
                0xEFCD_AB89,
                0x98BA_DCFE,
                0x1032_5476,
                0xC3D2_E1F0,
            ],
            block: [0u8; SHA1_BLOCK_BYTES],
            block_len: 0,
            total_bytes: 0,
        }
    }

    /// Absorbs `data` into the hash state.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);

        if self.block_len > 0 {
            let need = SHA1_BLOCK_BYTES.saturating_sub(self.block_len);
            let take = need.min(data.len());
            if let (Some((head, tail)), Some(dst)) = (
                data.split_at_checked(take),
                self.block
                    .get_mut(self.block_len..self.block_len.saturating_add(take)),
            ) {
                dst.copy_from_slice(head);
                self.block_len = self.block_len.saturating_add(take);
                data = tail;
            }
            if self.block_len == SHA1_BLOCK_BYTES {
                let full = self.block;
                sha1_compress(&mut self.state, &full);
                self.block_len = 0;
            }
        }

        let (chunks, remainder) = data.as_chunks::<SHA1_BLOCK_BYTES>();
        for chunk in chunks {
            sha1_compress(&mut self.state, chunk);
        }

        if !remainder.is_empty()
            && let Some(dst) = self.block.get_mut(..remainder.len())
        {
            dst.copy_from_slice(remainder);
            self.block_len = remainder.len();
        }
    }

    /// Pads the stream and returns the 20-byte SHA-1 digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; SHA1_DIGEST_BYTES] {
        let bit_len = self.total_bytes.wrapping_mul(8);

        if let Some(slot) = self.block.get_mut(self.block_len) {
            *slot = 0x80;
            self.block_len = self.block_len.saturating_add(1);
        }

        if self.block_len > 56 {
            if let Some(tail) = self.block.get_mut(self.block_len..) {
                tail.fill(0);
            }
            let full = self.block;
            sha1_compress(&mut self.state, &full);
            self.block = [0u8; SHA1_BLOCK_BYTES];
            self.block_len = 0;
        }

        if let Some(zeros) = self.block.get_mut(self.block_len..56) {
            zeros.fill(0);
        }
        let len_bytes = bit_len.to_be_bytes();
        if let Some(len_slot) = self.block.get_mut(56..SHA1_BLOCK_BYTES) {
            len_slot.copy_from_slice(&len_bytes);
        }
        let final_block = self.block;
        sha1_compress(&mut self.state, &final_block);

        let [h0, h1, h2, h3, h4] = self.state;
        let [a0, a1, a2, a3] = h0.to_be_bytes();
        let [b0, b1, b2, b3] = h1.to_be_bytes();
        let [c0, c1, c2, c3] = h2.to_be_bytes();
        let [d0, d1, d2, d3] = h3.to_be_bytes();
        let [e0, e1, e2, e3] = h4.to_be_bytes();
        [
            a0, a1, a2, a3, b0, b1, b2, b3, c0, c1, c2, c3, d0, d1, d2, d3, e0, e1, e2, e3,
        ]
    }
}

/// Computes the 20-byte FIPS 180-4 SHA-1 digest of `data`.
#[must_use]
pub fn sha1(data: &[u8]) -> [u8; SHA1_DIGEST_BYTES] {
    let mut hasher = Sha1::new();
    hasher.update(data);
    hasher.finalize()
}

fn sha1_compress(state: &mut [u32; 5], block: &[u8; SHA1_BLOCK_BYTES]) {
    let mut w = [0u32; 80];
    let (word_chunks, _) = block.as_chunks::<4>();
    for (slot, chunk) in w.iter_mut().take(16).zip(word_chunks) {
        *slot = u32::from_be_bytes(*chunk);
    }
    for t in 16..80usize {
        let w_m3 = w.get(t - 3).copied().unwrap_or(0);
        let w_m8 = w.get(t - 8).copied().unwrap_or(0);
        let w_m14 = w.get(t - 14).copied().unwrap_or(0);
        let w_m16 = w.get(t - 16).copied().unwrap_or(0);
        let val = (w_m3 ^ w_m8 ^ w_m14 ^ w_m16).rotate_left(1);
        if let Some(slot) = w.get_mut(t) {
            *slot = val;
        }
    }

    let [mut a, mut b, mut c, mut d, mut e] = *state;

    for (t, &wt) in w.iter().enumerate() {
        let (f, k) = if t < 20 {
            ((b & c) | ((!b) & d), 0x5A82_7999u32)
        } else if t < 40 {
            (b ^ c ^ d, 0x6ED9_EBA1u32)
        } else if t < 60 {
            ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32)
        } else {
            (b ^ c ^ d, 0xCA62_C1D6u32)
        };
        let temp = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(wt);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = temp;
    }

    let [s0, s1, s2, s3, s4] = *state;
    *state = [
        s0.wrapping_add(a),
        s1.wrapping_add(b),
        s2.wrapping_add(c),
        s3.wrapping_add(d),
        s4.wrapping_add(e),
    ];
}

/// Precomputed inner/outer SHA-1 states for repeated HMAC-SHA1 evaluations with a single key.
#[derive(Clone, Debug)]
struct HmacSha1Key {
    inner_base: Sha1,
    outer_base: Sha1,
}

impl HmacSha1Key {
    fn new(key: &[u8]) -> Self {
        let mut key_block = [0u8; SHA1_BLOCK_BYTES];
        if key.len() > SHA1_BLOCK_BYTES {
            let hashed = sha1(key);
            for (dst, &src) in key_block.iter_mut().zip(&hashed) {
                *dst = src;
            }
        } else {
            for (dst, &src) in key_block.iter_mut().zip(key) {
                *dst = src;
            }
        }

        let ipad = key_block.map(|b| b ^ 0x36);
        let opad = key_block.map(|b| b ^ 0x5c);

        let mut inner_base = Sha1::new();
        inner_base.update(&ipad);

        let mut outer_base = Sha1::new();
        outer_base.update(&opad);

        Self {
            inner_base,
            outer_base,
        }
    }

    fn sign(&self, message: &[u8]) -> [u8; SHA1_DIGEST_BYTES] {
        let mut inner = self.inner_base.clone();
        inner.update(message);
        let inner_digest = inner.finalize();

        let mut outer = self.outer_base.clone();
        outer.update(&inner_digest);
        outer.finalize()
    }

    fn sign_two(&self, part1: &[u8], part2: &[u8]) -> [u8; SHA1_DIGEST_BYTES] {
        let mut inner = self.inner_base.clone();
        inner.update(part1);
        inner.update(part2);
        let inner_digest = inner.finalize();

        let mut outer = self.outer_base.clone();
        outer.update(&inner_digest);
        outer.finalize()
    }
}

/// Computes the 20-byte RFC 2104 HMAC-SHA1 tag over `message` under `key`.
#[must_use]
pub fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; SHA1_DIGEST_BYTES] {
    HmacSha1Key::new(key).sign(message)
}

/// Derives `out.len()` key bytes using RFC 2898 / RFC 6070 PBKDF2-HMAC-SHA1.
pub fn pbkdf2_hmac_sha1(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    out: &mut [u8],
) -> Result<(), CryptoError> {
    if iterations == 0 {
        return Err(CryptoError::InvalidIterations);
    }
    let prf = HmacSha1Key::new(password);
    for (idx, chunk) in out.chunks_mut(SHA1_DIGEST_BYTES).enumerate() {
        let block_num = u32::try_from(idx.saturating_add(1)).unwrap_or(u32::MAX);
        let mut u = prf.sign_two(salt, &block_num.to_be_bytes());
        let mut acc = u;
        for _ in 1..iterations {
            u = prf.sign(&u);
            for (a, &b) in acc.iter_mut().zip(&u) {
                *a ^= b;
            }
        }
        for (dst, &src) in chunk.iter_mut().zip(&acc) {
            *dst = src;
        }
    }
    Ok(())
}

/// Derives a fixed-size `[u8; N]` key array via PBKDF2-HMAC-SHA1.
pub fn pbkdf2_hmac_sha1_array<const N: usize>(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
) -> Result<[u8; N], CryptoError> {
    let mut key = [0u8; N];
    pbkdf2_hmac_sha1(password, salt, iterations, &mut key)?;
    Ok(key)
}

// ============================================================================
// FIPS-197 AES-128 & AES-256 Block Ciphers
// ============================================================================

#[rustfmt::skip]
const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

#[rustfmt::skip]
const INV_SBOX: [u8; 256] = [
    0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7, 0xfb,
    0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde, 0xe9, 0xcb,
    0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42, 0xfa, 0xc3, 0x4e,
    0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49, 0x6d, 0x8b, 0xd1, 0x25,
    0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c, 0xcc, 0x5d, 0x65, 0xb6, 0x92,
    0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15, 0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84,
    0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7, 0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06,
    0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02, 0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b,
    0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc, 0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73,
    0x96, 0xac, 0x74, 0x22, 0xe7, 0xad, 0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e,
    0x47, 0xf1, 0x1a, 0x71, 0x1d, 0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b,
    0xfc, 0x56, 0x3e, 0x4b, 0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4,
    0x1f, 0xdd, 0xa8, 0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f,
    0x60, 0x51, 0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef,
    0xa0, 0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
    0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c, 0x7d,
];

/// 1-based AES round constants `Rcon[1..=10]`.
const RCON: [u8; 11] = [
    0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36,
];

#[inline]
fn sbox(b: u8) -> u8 {
    SBOX.get(usize::from(b)).copied().unwrap_or(0)
}

#[inline]
fn inv_sbox(b: u8) -> u8 {
    INV_SBOX.get(usize::from(b)).copied().unwrap_or(0)
}

#[inline]
fn rcon(idx: usize) -> u8 {
    RCON.get(idx).copied().unwrap_or(0)
}

#[inline]
fn sub_word(word: u32) -> u32 {
    let [b0, b1, b2, b3] = word.to_be_bytes();
    u32::from_be_bytes([sbox(b0), sbox(b1), sbox(b2), sbox(b3)])
}

#[inline]
const fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    let mut i = 0;
    while i < 8 {
        let mask = 0u8.wrapping_sub(b & 1);
        p ^= a & mask;
        let hi = 0u8.wrapping_sub((a >> 7) & 1);
        a = (a << 1) ^ (0x1b & hi);
        b >>= 1;
        i += 1;
    }
    p
}

#[inline]
fn add_round_key(state: &mut [u8; 16], rk: &[u8; 16]) {
    for (s, &k) in state.iter_mut().zip(rk) {
        *s ^= k;
    }
}

#[inline]
fn sub_bytes(state: &mut [u8; 16]) {
    for s in state.iter_mut() {
        *s = sbox(*s);
    }
}

#[inline]
fn inv_sub_bytes(state: &mut [u8; 16]) {
    for s in state.iter_mut() {
        *s = inv_sbox(*s);
    }
}

#[inline]
const fn shift_rows(state: [u8; 16]) -> [u8; 16] {
    let [
        s0,
        s1,
        s2,
        s3,
        s4,
        s5,
        s6,
        s7,
        s8,
        s9,
        s10,
        s11,
        s12,
        s13,
        s14,
        s15,
    ] = state;
    [
        s0, s5, s10, s15, s4, s9, s14, s3, s8, s13, s2, s7, s12, s1, s6, s11,
    ]
}

#[inline]
const fn inv_shift_rows(state: [u8; 16]) -> [u8; 16] {
    let [
        s0,
        s1,
        s2,
        s3,
        s4,
        s5,
        s6,
        s7,
        s8,
        s9,
        s10,
        s11,
        s12,
        s13,
        s14,
        s15,
    ] = state;
    [
        s0, s13, s10, s7, s4, s1, s14, s11, s8, s5, s2, s15, s12, s9, s6, s3,
    ]
}

#[inline]
const fn mix_col([a0, a1, a2, a3]: [u8; 4]) -> [u8; 4] {
    [
        gf_mul(a0, 2) ^ gf_mul(a1, 3) ^ a2 ^ a3,
        a0 ^ gf_mul(a1, 2) ^ gf_mul(a2, 3) ^ a3,
        a0 ^ a1 ^ gf_mul(a2, 2) ^ gf_mul(a3, 3),
        gf_mul(a0, 3) ^ a1 ^ a2 ^ gf_mul(a3, 2),
    ]
}

#[inline]
const fn mix_columns(state: [u8; 16]) -> [u8; 16] {
    let [
        s0,
        s1,
        s2,
        s3,
        s4,
        s5,
        s6,
        s7,
        s8,
        s9,
        s10,
        s11,
        s12,
        s13,
        s14,
        s15,
    ] = state;
    let [c0, c1, c2, c3] = mix_col([s0, s1, s2, s3]);
    let [c4, c5, c6, c7] = mix_col([s4, s5, s6, s7]);
    let [c8, c9, c10, c11] = mix_col([s8, s9, s10, s11]);
    let [c12, c13, c14, c15] = mix_col([s12, s13, s14, s15]);
    [
        c0, c1, c2, c3, c4, c5, c6, c7, c8, c9, c10, c11, c12, c13, c14, c15,
    ]
}

#[inline]
const fn inv_mix_col([a0, a1, a2, a3]: [u8; 4]) -> [u8; 4] {
    [
        gf_mul(a0, 0x0e) ^ gf_mul(a1, 0x0b) ^ gf_mul(a2, 0x0d) ^ gf_mul(a3, 0x09),
        gf_mul(a0, 0x09) ^ gf_mul(a1, 0x0e) ^ gf_mul(a2, 0x0b) ^ gf_mul(a3, 0x0d),
        gf_mul(a0, 0x0d) ^ gf_mul(a1, 0x09) ^ gf_mul(a2, 0x0e) ^ gf_mul(a3, 0x0b),
        gf_mul(a0, 0x0b) ^ gf_mul(a1, 0x0d) ^ gf_mul(a2, 0x09) ^ gf_mul(a3, 0x0e),
    ]
}

#[inline]
const fn inv_mix_columns(state: [u8; 16]) -> [u8; 16] {
    let [
        s0,
        s1,
        s2,
        s3,
        s4,
        s5,
        s6,
        s7,
        s8,
        s9,
        s10,
        s11,
        s12,
        s13,
        s14,
        s15,
    ] = state;
    let [c0, c1, c2, c3] = inv_mix_col([s0, s1, s2, s3]);
    let [c4, c5, c6, c7] = inv_mix_col([s4, s5, s6, s7]);
    let [c8, c9, c10, c11] = inv_mix_col([s8, s9, s10, s11]);
    let [c12, c13, c14, c15] = inv_mix_col([s12, s13, s14, s15]);
    [
        c0, c1, c2, c3, c4, c5, c6, c7, c8, c9, c10, c11, c12, c13, c14, c15,
    ]
}

fn words_to_round_keys<const WORDS: usize, const ROUNDS_PLUS_ONE: usize>(
    words: &[u32; WORDS],
) -> [[u8; 16]; ROUNDS_PLUS_ONE] {
    let mut keys = [[0u8; 16]; ROUNDS_PLUS_ONE];
    let (word_groups, _) = words.as_chunks::<4>();
    for (rk, &[w0, w1, w2, w3]) in keys.iter_mut().zip(word_groups) {
        let [a0, a1, a2, a3] = w0.to_be_bytes();
        let [b0, b1, b2, b3] = w1.to_be_bytes();
        let [c0, c1, c2, c3] = w2.to_be_bytes();
        let [d0, d1, d2, d3] = w3.to_be_bytes();
        *rk = [
            a0, a1, a2, a3, b0, b1, b2, b3, c0, c1, c2, c3, d0, d1, d2, d3,
        ];
    }
    keys
}

fn aes_encrypt_with_keys<const ROUNDS_PLUS_ONE: usize>(
    block: &[u8; 16],
    round_keys: &[[u8; 16]; ROUNDS_PLUS_ONE],
) -> [u8; 16] {
    let mut state = *block;
    let Some((first_rk, rest)) = round_keys.split_first() else {
        return state;
    };
    let Some((last_rk, middle_rks)) = rest.split_last() else {
        return state;
    };
    add_round_key(&mut state, first_rk);
    for rk in middle_rks {
        sub_bytes(&mut state);
        state = shift_rows(state);
        state = mix_columns(state);
        add_round_key(&mut state, rk);
    }
    sub_bytes(&mut state);
    state = shift_rows(state);
    add_round_key(&mut state, last_rk);
    state
}

fn aes_decrypt_with_keys<const ROUNDS_PLUS_ONE: usize>(
    block: &[u8; 16],
    round_keys: &[[u8; 16]; ROUNDS_PLUS_ONE],
) -> [u8; 16] {
    let mut state = *block;
    let Some((first_rk, rest)) = round_keys.split_first() else {
        return state;
    };
    let Some((last_rk, middle_rks)) = rest.split_last() else {
        return state;
    };
    add_round_key(&mut state, last_rk);
    for rk in middle_rks.iter().rev() {
        state = inv_shift_rows(state);
        inv_sub_bytes(&mut state);
        add_round_key(&mut state, rk);
        state = inv_mix_columns(state);
    }
    state = inv_shift_rows(state);
    inv_sub_bytes(&mut state);
    add_round_key(&mut state, first_rk);
    state
}

/// FIPS-197 AES-128 block cipher (10 rounds).
#[derive(Clone)]
pub struct Aes128 {
    round_keys: [[u8; 16]; 11],
}

impl Aes128 {
    /// Expands a 16-byte AES-128 key into 11 round keys.
    #[must_use]
    pub fn new(key: &[u8; 16]) -> Self {
        let mut w = [0u32; 44];
        let (key_words, _) = key.as_chunks::<4>();
        for (slot, chunk) in w.iter_mut().take(4).zip(key_words) {
            *slot = u32::from_be_bytes(*chunk);
        }
        for i in 4..44usize {
            let mut temp = w.get(i - 1).copied().unwrap_or(0);
            if i % 4 == 0 {
                temp = sub_word(temp.rotate_left(8)) ^ (u32::from(rcon(i / 4)) << 24);
            }
            let prev = w.get(i - 4).copied().unwrap_or(0);
            if let Some(slot) = w.get_mut(i) {
                *slot = prev ^ temp;
            }
        }
        Self {
            round_keys: words_to_round_keys(&w),
        }
    }

    /// Encrypts a single 16-byte block.
    #[must_use]
    pub fn encrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        aes_encrypt_with_keys(block, &self.round_keys)
    }

    /// Decrypts a single 16-byte block.
    #[must_use]
    pub fn decrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        aes_decrypt_with_keys(block, &self.round_keys)
    }
}

/// FIPS-197 AES-256 block cipher (14 rounds).
#[derive(Clone)]
pub struct Aes256 {
    round_keys: [[u8; 16]; 15],
}

impl Aes256 {
    /// Expands a 32-byte AES-256 key into 15 round keys.
    #[must_use]
    pub fn new(key: &[u8; 32]) -> Self {
        let mut w = [0u32; 60];
        let (key_words, _) = key.as_chunks::<4>();
        for (slot, chunk) in w.iter_mut().take(8).zip(key_words) {
            *slot = u32::from_be_bytes(*chunk);
        }
        for i in 8..60usize {
            let mut temp = w.get(i - 1).copied().unwrap_or(0);
            if i % 8 == 0 {
                temp = sub_word(temp.rotate_left(8)) ^ (u32::from(rcon(i / 8)) << 24);
            } else if i % 8 == 4 {
                temp = sub_word(temp);
            }
            let prev = w.get(i - 8).copied().unwrap_or(0);
            if let Some(slot) = w.get_mut(i) {
                *slot = prev ^ temp;
            }
        }
        Self {
            round_keys: words_to_round_keys(&w),
        }
    }

    /// Encrypts a single 16-byte block.
    #[must_use]
    pub fn encrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        aes_encrypt_with_keys(block, &self.round_keys)
    }

    /// Decrypts a single 16-byte block.
    #[must_use]
    pub fn decrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        aes_decrypt_with_keys(block, &self.round_keys)
    }
}

// ============================================================================
// AES-128-CBC PKCS#7 & Chromium `OSCrypt` (`"v10"` / `"v11"`)
// ============================================================================

/// Decrypts `ciphertext` with AES-128-CBC under `key` and `iv`, validating and stripping PKCS#7 padding.
pub fn aes_128_cbc_pkcs7_decrypt(
    key: &[u8; 16],
    iv: &[u8; 16],
    ciphertext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(AES_BLOCK_BYTES) {
        return Err(CryptoError::InvalidCiphertextLength {
            algorithm: "AES-128-CBC",
            len: ciphertext.len(),
        });
    }

    let cipher = Aes128::new(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = *iv;

    let (ct_blocks, _) = ciphertext.as_chunks::<AES_BLOCK_BYTES>();
    for ct_block in ct_blocks {
        let mut pt_block = cipher.decrypt_block(ct_block);
        for (p, &iv_byte) in pt_block.iter_mut().zip(&prev) {
            *p ^= iv_byte;
        }
        prev = *ct_block;
        out.extend_from_slice(&pt_block);
    }

    let Some(&pad_byte) = out.last() else {
        return Err(CryptoError::InvalidPadding);
    };
    let pad_len = usize::from(pad_byte);
    if pad_len == 0 || pad_len > AES_BLOCK_BYTES || pad_len > out.len() {
        return Err(CryptoError::InvalidPadding);
    }
    let unpadded_len = out.len() - pad_len;
    let Some((_, pad_slice)) = out.split_at_checked(unpadded_len) else {
        return Err(CryptoError::InvalidPadding);
    };

    let mut diff = 0u8;
    for &b in pad_slice {
        diff |= b ^ pad_byte;
    }
    if diff != 0 {
        return Err(CryptoError::InvalidPadding);
    }
    out.truncate(unpadded_len);
    Ok(out)
}

/// Decrypts a macOS or Linux Chromium/Electron `safeStorage` blob (`"v10"` or `"v11"` prefix,
/// `IV = [0x20; 16]`, AES-128-CBC PKCS#7).
pub fn decrypt_oscrypt_aes128_cbc(
    key: &[u8; 16],
    encrypted: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let body = encrypted
        .strip_prefix(b"v10")
        .or_else(|| encrypted.strip_prefix(b"v11"))
        .ok_or(CryptoError::MissingVersionPrefix)?;
    aes_128_cbc_pkcs7_decrypt(key, &OSCRYPT_CBC_IV, body)
}

// ============================================================================
// NIST SP 800-38D AES-256-GCM & Windows `OSCrypt` (`"v10"`)
// ============================================================================

/// Constant-time multiplication in $GF(2^{128})$ modulo $1 + \alpha + \alpha^2 + \alpha^7 + \alpha^{128}$
/// (NIST SP 800-38D Section 6.3 Algorithm 1).
#[inline]
const fn ghash_mul(x: u128, y: u128) -> u128 {
    let mut z: u128 = 0;
    let mut v: u128 = y;
    let mut i = 0u32;
    while i < 128 {
        let bit = (x >> (127 - i)) & 1;
        let mask = 0u128.wrapping_sub(bit);
        z ^= v & mask;
        let lsb = v & 1;
        let r_mask = 0u128.wrapping_sub(lsb);
        v = (v >> 1) ^ (0xE100_0000_0000_0000_0000_0000_0000_0000u128 & r_mask);
        i += 1;
    }
    z
}

fn ghash_absorb(mut y: u128, h: u128, data: &[u8]) -> u128 {
    let (chunks, rem) = data.as_chunks::<AES_BLOCK_BYTES>();
    for chunk in chunks {
        let block = u128::from_be_bytes(*chunk);
        y = ghash_mul(y ^ block, h);
    }
    if !rem.is_empty() {
        let mut padded = [0u8; AES_BLOCK_BYTES];
        for (dst, &src) in padded.iter_mut().zip(rem) {
            *dst = src;
        }
        let block = u128::from_be_bytes(padded);
        y = ghash_mul(y ^ block, h);
    }
    y
}

#[inline]
const fn make_j0(nonce: &[u8; AES_GCM_NONCE_BYTES], counter: u32) -> [u8; AES_BLOCK_BYTES] {
    let [n0, n1, n2, n3, n4, n5, n6, n7, n8, n9, n10, n11] = *nonce;
    let [c0, c1, c2, c3] = counter.to_be_bytes();
    [
        n0, n1, n2, n3, n4, n5, n6, n7, n8, n9, n10, n11, c0, c1, c2, c3,
    ]
}

/// Decrypts `ciphertext` with NIST SP 800-38D AES-256-GCM (96-bit `nonce`, `aad`, 128-bit `tag`),
/// verifying `tag` in constant time before producing plaintext.
pub fn aes_256_gcm_decrypt(
    key: &[u8; 32],
    nonce: &[u8; AES_GCM_NONCE_BYTES],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; AES_GCM_TAG_BYTES],
) -> Result<Vec<u8>, CryptoError> {
    let cipher = Aes256::new(key);
    let h = u128::from_be_bytes(cipher.encrypt_block(&[0u8; AES_BLOCK_BYTES]));

    let mut y = 0u128;
    y = ghash_absorb(y, h, aad);
    y = ghash_absorb(y, h, ciphertext);

    let aad_bits = (aad.len() as u128).wrapping_mul(8);
    let ct_bits = (ciphertext.len() as u128).wrapping_mul(8);
    let len_block = (aad_bits << 64) | ct_bits;
    y = ghash_mul(y ^ len_block, h);

    let j0 = make_j0(nonce, 1);
    let s_j0 = u128::from_be_bytes(cipher.encrypt_block(&j0));
    let expected_tag = (s_j0 ^ y).to_be_bytes();

    let mut diff = 0u8;
    for (&expected, &actual) in expected_tag.iter().zip(tag) {
        diff |= expected ^ actual;
    }
    if diff != 0 {
        return Err(CryptoError::AuthenticationFailed);
    }

    let mut out = Vec::with_capacity(ciphertext.len());
    let mut counter = 2u32;
    for chunk in ciphertext.chunks(AES_BLOCK_BYTES) {
        let cb = make_j0(nonce, counter);
        counter = counter.wrapping_add(1);
        let keystream = cipher.encrypt_block(&cb);
        for (&c, &k) in chunk.iter().zip(&keystream) {
            out.push(c ^ k);
        }
    }
    Ok(out)
}

/// Decrypts a Windows Chromium/Electron `safeStorage` blob (`"v10"` + 12-byte nonce + ciphertext + 16-byte tag).
pub fn decrypt_oscrypt_aes256_gcm(
    key: &[u8; 32],
    encrypted: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let body = encrypted
        .strip_prefix(b"v10")
        .ok_or(CryptoError::MissingVersionPrefix)?;
    if body.len() < AES_GCM_NONCE_BYTES + AES_GCM_TAG_BYTES {
        return Err(CryptoError::InvalidCiphertextLength {
            algorithm: "AES-256-GCM",
            len: body.len(),
        });
    }
    let Some((nonce_slice, rest)) = body.split_at_checked(AES_GCM_NONCE_BYTES) else {
        return Err(CryptoError::InvalidCiphertextLength {
            algorithm: "AES-256-GCM",
            len: body.len(),
        });
    };
    let ct_len = rest.len() - AES_GCM_TAG_BYTES;
    let Some((ciphertext, tag_slice)) = rest.split_at_checked(ct_len) else {
        return Err(CryptoError::InvalidCiphertextLength {
            algorithm: "AES-256-GCM",
            len: body.len(),
        });
    };
    let Ok(nonce) = <&[u8; AES_GCM_NONCE_BYTES]>::try_from(nonce_slice) else {
        return Err(CryptoError::InvalidCiphertextLength {
            algorithm: "AES-256-GCM",
            len: body.len(),
        });
    };
    let Ok(tag) = <&[u8; AES_GCM_TAG_BYTES]>::try_from(tag_slice) else {
        return Err(CryptoError::InvalidCiphertextLength {
            algorithm: "AES-256-GCM",
            len: body.len(),
        });
    };
    aes_256_gcm_decrypt(key, nonce, b"", ciphertext, tag)
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;

    /// Test helper: encrypts `plaintext` with AES-128-CBC PKCS#7 and prepends `prefix` (`b"v10"` / `b"v11"`).
    pub fn encrypt_oscrypt_aes128_cbc(prefix: &[u8], key: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
        let cipher = Aes128::new(key);
        let pad_len = AES_BLOCK_BYTES - (plaintext.len() % AES_BLOCK_BYTES);
        let pad_byte = u8::try_from(pad_len).unwrap_or(16);
        let mut padded = Vec::with_capacity(plaintext.len() + pad_len);
        padded.extend_from_slice(plaintext);
        padded.resize(plaintext.len() + pad_len, pad_byte);

        let mut out = Vec::with_capacity(prefix.len() + padded.len());
        out.extend_from_slice(prefix);
        let mut prev = OSCRYPT_CBC_IV;
        let (padded_blocks, _) = padded.as_chunks::<AES_BLOCK_BYTES>();
        for chunk in padded_blocks {
            let mut block = *chunk;
            for (b, &iv_b) in block.iter_mut().zip(&prev) {
                *b ^= iv_b;
            }
            let ct = cipher.encrypt_block(&block);
            prev = ct;
            out.extend_from_slice(&ct);
        }
        out
    }

    /// Test helper: encrypts `plaintext` with AES-256-GCM and formats `"v10" || nonce || ciphertext || tag`.
    pub fn encrypt_oscrypt_aes256_gcm(
        key: &[u8; 32],
        nonce: &[u8; 12],
        plaintext: &[u8],
    ) -> Vec<u8> {
        let cipher = Aes256::new(key);
        let mut ciphertext = Vec::with_capacity(plaintext.len());
        let mut counter = 2u32;
        for chunk in plaintext.chunks(AES_BLOCK_BYTES) {
            let cb = make_j0(nonce, counter);
            counter = counter.wrapping_add(1);
            let ks = cipher.encrypt_block(&cb);
            for (&p, &k) in chunk.iter().zip(&ks) {
                ciphertext.push(p ^ k);
            }
        }

        let h = u128::from_be_bytes(cipher.encrypt_block(&[0u8; 16]));
        let mut y = 0u128;
        y = ghash_absorb(y, h, b"");
        y = ghash_absorb(y, h, &ciphertext);
        let len_block = (ciphertext.len() as u128) * 8;
        y = ghash_mul(y ^ len_block, h);
        let j0 = make_j0(nonce, 1);
        let s_j0 = u128::from_be_bytes(cipher.encrypt_block(&j0));
        let tag = (s_j0 ^ y).to_be_bytes();

        let mut out = Vec::with_capacity(3 + 12 + ciphertext.len() + 16);
        out.extend_from_slice(b"v10");
        out.extend_from_slice(nonce);
        out.extend_from_slice(&ciphertext);
        out.extend_from_slice(&tag);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::{encrypt_oscrypt_aes128_cbc, encrypt_oscrypt_aes256_gcm};
    use super::*;

    fn unhex(hex: &str) -> Vec<u8> {
        let clean: Vec<u8> = hex.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        assert!(clean.len().is_multiple_of(2), "hex length must be even");
        let (pairs, _) = clean.as_chunks::<2>();
        pairs
            .iter()
            .map(|pair| {
                let s = std::str::from_utf8(pair).expect("ascii hex");
                u8::from_str_radix(s, 16).expect("valid hex byte")
            })
            .collect()
    }

    fn hex_of(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }

    #[test]
    fn sbox_and_inv_sbox_are_exact_bijections() {
        for x in 0u8..=255 {
            assert_eq!(inv_sbox(sbox(x)), x);
            assert_eq!(sbox(inv_sbox(x)), x);
        }
    }

    #[test]
    fn sha1_matches_fips_180_4_vectors() {
        assert_eq!(
            hex_of(&sha1(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(
            hex_of(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex_of(&sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );

        // Incremental 1-byte updates match one-shot digest across multi-block boundary.
        let msg = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq0123456789abcdef";
        let mut streaming = Sha1::new();
        for b in msg.chunks(3) {
            streaming.update(b);
        }
        assert_eq!(streaming.finalize(), sha1(msg));
    }

    #[test]
    fn hmac_sha1_matches_rfc_2202_vectors() {
        assert_eq!(
            hex_of(&hmac_sha1(&[0x0b; 20], b"Hi There")),
            "b617318655057264e28bc0b6fb378c8ef146be00"
        );
        assert_eq!(
            hex_of(&hmac_sha1(b"Jefe", b"what do ya want for nothing?")),
            "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"
        );
        assert_eq!(
            hex_of(&hmac_sha1(
                &[0xaa; 80],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "aa4ae5e15272d00e95705637ce8a3b55ed402112"
        );
    }

    #[test]
    fn pbkdf2_hmac_sha1_matches_rfc_6070_and_chromium_oscrypt_vectors() {
        assert_eq!(
            pbkdf2_hmac_sha1(b"password", b"salt", 0, &mut [0u8; 16]),
            Err(CryptoError::InvalidIterations)
        );

        let v1 = pbkdf2_hmac_sha1_array::<20>(b"password", b"salt", 1).expect("c=1");
        assert_eq!(hex_of(&v1), "0c60c80f961f0e71f3a9b524af6012062fe037a6");

        let v2 = pbkdf2_hmac_sha1_array::<20>(b"password", b"salt", 2).expect("c=2");
        assert_eq!(hex_of(&v2), "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957");

        let v4096 = pbkdf2_hmac_sha1_array::<20>(b"password", b"salt", 4096).expect("c=4096");
        assert_eq!(hex_of(&v4096), "4b007901b765489abead49d926f721d065a429c1");

        let v25 = pbkdf2_hmac_sha1_array::<25>(
            b"passwordPASSWORDpassword",
            b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
            4096,
        )
        .expect("dkLen=25");
        assert_eq!(
            hex_of(&v25),
            "3d2eec4fe41c849b80c8d83662c0e44a8b291a964cf2f07038"
        );

        // Chromium OSCrypt Linux ("peanuts" / "saltysalt", iter=1, 16 bytes)
        let linux_peanuts = pbkdf2_hmac_sha1_array::<16>(
            OSCRYPT_LINUX_PEANUTS_PASSWORD,
            OSCRYPT_PBKDF2_SALT,
            OSCRYPT_LINUX_ITERATIONS,
        )
        .expect("linux peanuts");
        assert_eq!(hex_of(&linux_peanuts), "fd621fe5a2b402539dfa147ca9272778");

        // Chromium OSCrypt macOS ("peanuts" / "saltysalt", iter=1003, 16 bytes)
        let mac_peanuts = pbkdf2_hmac_sha1_array::<16>(
            OSCRYPT_LINUX_PEANUTS_PASSWORD,
            OSCRYPT_PBKDF2_SALT,
            OSCRYPT_MACOS_ITERATIONS,
        )
        .expect("mac peanuts");
        assert_eq!(hex_of(&mac_peanuts), "d9a09d499b4e1b7461f28e67972c6dbd");
    }

    #[test]
    fn aes_128_and_aes_256_match_nist_fips_197_vectors() {
        // FIPS-197 Appendix B (AES-128)
        let key_b: [u8; 16] = unhex("2b7e151628aed2a6abf7158809cf4f3c")
            .try_into()
            .expect("16B");
        let pt_b: [u8; 16] = unhex("3243f6a8885a308d313198a2e0370734")
            .try_into()
            .expect("16B");
        let ct_b: [u8; 16] = unhex("3925841d02dc09fbdc118597196a0b32")
            .try_into()
            .expect("16B");
        let aes128_b = Aes128::new(&key_b);
        assert_eq!(aes128_b.encrypt_block(&pt_b), ct_b);
        assert_eq!(aes128_b.decrypt_block(&ct_b), pt_b);

        // FIPS-197 Appendix C.1 (AES-128)
        let key_128: [u8; 16] = unhex("000102030405060708090a0b0c0d0e0f")
            .try_into()
            .expect("16B");
        let pt_128: [u8; 16] = unhex("00112233445566778899aabbccddeeff")
            .try_into()
            .expect("16B");
        let ct_128: [u8; 16] = unhex("69c4e0d86a7b0430d8cdb78070b4c55a")
            .try_into()
            .expect("16B");
        let aes128 = Aes128::new(&key_128);
        assert_eq!(aes128.encrypt_block(&pt_128), ct_128);
        assert_eq!(aes128.decrypt_block(&ct_128), pt_128);

        // FIPS-197 Appendix C.3 (AES-256)
        let key_256: [u8; 32] =
            unhex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f")
                .try_into()
                .expect("32B");
        let ct_256: [u8; 16] = unhex("8ea2b7ca516745bfeafc49904b496089")
            .try_into()
            .expect("16B");
        let aes256 = Aes256::new(&key_256);
        assert_eq!(aes256.encrypt_block(&pt_128), ct_256);
        assert_eq!(aes256.decrypt_block(&ct_256), pt_128);
    }

    #[test]
    fn aes_128_cbc_oscrypt_v10_and_v11_roundtrip_and_padding_checks() {
        let key = pbkdf2_hmac_sha1_array::<16>(
            OSCRYPT_LINUX_PEANUTS_PASSWORD,
            OSCRYPT_PBKDF2_SALT,
            OSCRYPT_LINUX_ITERATIONS,
        )
        .expect("key");

        for prefix in [b"v10".as_slice(), b"v11".as_slice()] {
            for msg in [
                b"".as_slice(),
                b"a".as_slice(),
                b"exact-16-bytes!!".as_slice(),
                b"eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.cursor-token-payload".as_slice(),
            ] {
                let blob = encrypt_oscrypt_aes128_cbc(prefix, &key, msg);
                let pt = decrypt_oscrypt_aes128_cbc(&key, &blob).expect("decrypt");
                assert_eq!(pt, msg);
            }
        }

        // Missing prefix rejected
        assert_eq!(
            decrypt_oscrypt_aes128_cbc(&key, b"v120123456789abcdef"),
            Err(CryptoError::MissingVersionPrefix)
        );
        // Bad block length rejected
        assert_eq!(
            decrypt_oscrypt_aes128_cbc(&key, b"v10short"),
            Err(CryptoError::InvalidCiphertextLength {
                algorithm: "AES-128-CBC",
                len: 5,
            })
        );
        // Corrupted padding rejected
        let mut tampered = encrypt_oscrypt_aes128_cbc(b"v10", &key, b"hello");
        if let Some(last) = tampered.last_mut() {
            *last ^= 0x01;
        }
        assert_eq!(
            decrypt_oscrypt_aes128_cbc(&key, &tampered),
            Err(CryptoError::InvalidPadding)
        );
    }

    #[test]
    fn aes_256_gcm_matches_nist_sp_800_38d_vectors_and_rejects_tampering() {
        // NIST SP 800-38D Test Case 13 (empty PT, empty AAD)
        let zero_key = [0u8; 32];
        let zero_iv = [0u8; 12];
        let tag_13: [u8; 16] = unhex("530f8afbc74536b9a963b4f1c4cb738b")
            .try_into()
            .expect("16B");
        assert_eq!(
            aes_256_gcm_decrypt(&zero_key, &zero_iv, b"", b"", &tag_13).expect("case 13"),
            b""
        );

        // NIST SP 800-38D Test Case 14 (16B zero PT, empty AAD)
        let ct_14 = unhex("cea7403d4d606b6e074ec5d3baf39d18");
        let tag_14: [u8; 16] = unhex("d0d1c8a799996bf0265b98b5d48ab919")
            .try_into()
            .expect("16B");
        assert_eq!(
            aes_256_gcm_decrypt(&zero_key, &zero_iv, b"", &ct_14, &tag_14).expect("case 14"),
            [0u8; 16]
        );

        // NIST SP 800-38D Test Case 15 (64B PT, empty AAD)
        let key_15: [u8; 32] =
            unhex("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308")
                .try_into()
                .expect("32B");
        let iv_15: [u8; 12] = unhex("cafebabefacedbaddecaf888").try_into().expect("12B");
        let pt_15 = unhex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255",
        );
        let ct_15 = unhex(
            "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
             8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662898015ad",
        );
        let tag_15: [u8; 16] = unhex("b094dac5d93471bdec1a502270e3cc6c")
            .try_into()
            .expect("16B");
        assert_eq!(
            aes_256_gcm_decrypt(&key_15, &iv_15, b"", &ct_15, &tag_15).expect("case 15"),
            pt_15
        );

        // NIST SP 800-38D Test Case 16 (60B PT + 20B AAD)
        let pt_16 = unhex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        );
        let aad_16 = unhex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let ct_16 = unhex(
            "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
             8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662",
        );
        let tag_16: [u8; 16] = unhex("76fc6ece0f4e1768cddf8853bb2d551b")
            .try_into()
            .expect("16B");
        assert_eq!(
            aes_256_gcm_decrypt(&key_15, &iv_15, &aad_16, &ct_16, &tag_16).expect("case 16"),
            pt_16
        );

        // Tampered tag rejected
        let mut bad_tag = tag_16;
        bad_tag[0] ^= 0x80;
        assert_eq!(
            aes_256_gcm_decrypt(&key_15, &iv_15, &aad_16, &ct_16, &bad_tag),
            Err(CryptoError::AuthenticationFailed)
        );

        // Windows OSCrypt "v10" envelope roundtrip
        let win_blob = encrypt_oscrypt_aes256_gcm(&key_15, &iv_15, b"cursor-win-secret");
        assert_eq!(
            decrypt_oscrypt_aes256_gcm(&key_15, &win_blob).expect("win v10"),
            b"cursor-win-secret"
        );
    }
}
