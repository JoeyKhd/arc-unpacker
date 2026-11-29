//! The checksum of FitGirl's modified FreeArc unarc.dll (the same build in every FitGirl repack):
//! reflected CRC-32 with init 0xFFFFFFFF and a final NOT, exactly like zlib's CRC-32, but with the
//! reflected polynomial 0x0895171B instead of 0xEDB88320. unarc.dll derives that polynomial at run
//! time from 0xEDB88320 and a key in its .rdata (reverse-engineered: FUN_61090b44). It covers file
//! data, control blocks (header, directory, footer) and descriptors alike.
//!
//! Two implementations, bit for bit the same: slicing-by-8 tables (every target, and short inputs),
//! and on x86_64 CPUs with PCLMULQDQ carry-less multiplication folding after Intel's "Fast CRC
//! Computation for Generic Polynomials Using PCLMULQDQ Instruction" (Gopal et al., 2009). Every
//! folding and Barrett constant is computed from `FG_POLY` at compile time (`clmul::Keys::new`).

/// Reflected (LSB-first) polynomial, as used in the table recurrence.
pub const FG_POLY: u32 = 0x0895_171B;

const fn make_tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut r = i as u32;
        let mut k = 0;
        while k < 8 {
            r = (r >> 1) ^ (FG_POLY & (r & 1).wrapping_neg());
            k += 1;
        }
        t[0][i] = r;
        i += 1;
    }
    let mut s = 1;
    while s < 8 {
        let mut i = 0;
        while i < 256 {
            let p = t[s - 1][i];
            t[s][i] = (p >> 8) ^ t[0][(p & 0xff) as usize];
            i += 1;
        }
        s += 1;
    }
    t
}

static T: [[u32; 256]; 8] = make_tables();

/// Streaming hasher with the same shape as `crc32fast::Hasher`.
#[derive(Clone)]
pub struct Hasher(u32);

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Hasher {
    pub fn new() -> Self {
        Hasher(!0)
    }

    pub fn update(&mut self, data: &[u8]) {
        self.0 = update(self.0, data);
    }

    pub fn finalize(self) -> u32 {
        !self.0
    }
}

pub fn hash(data: &[u8]) -> u32 {
    let mut h = Hasher::new();
    h.update(data);
    h.finalize()
}

/// Inputs shorter than this stay on the tables. The carry-less path has a fixed cost (key setup
/// and the 128 -> 32 bit reduction) and hands a tail of up to 15 bytes to the tables anyway.
/// Measured with `bench_throughput` on an i9-13900K, ns per call, tables vs carry-less:
/// P-core 16 B 2.5 vs 2.9, 24 B 3.6 vs 3.6, 32 B 5.0 vs 3.6, 64 B 11.5 vs 3.7;
/// E-core 16 B 5.2 vs 5.8, 24 B 6.6 vs 6.2, 32 B 8.0 vs 6.3, 64 B 17.9 vs 7.1.
/// From 32 bytes on the carry-less path wins on both kinds of core.
#[cfg(target_arch = "x86_64")]
const CLMUL_MIN: usize = 32;

/// Advances the CRC register `c` (not inverted: `Hasher`'s state) over `data`.
#[inline]
fn update(c: u32, data: &[u8]) -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        if data.len() >= CLMUL_MIN && clmul::available() {
            // SAFETY: available() checked that this CPU has PCLMULQDQ.
            return unsafe { clmul::update(c, data) };
        }
    }
    update_table(c, data)
}

/// Slicing-by-8: the fallback, and the reference the carry-less path must match.
fn update_table(mut c: u32, data: &[u8]) -> u32 {
    let mut chunks = data.chunks_exact(8);
    for ch in &mut chunks {
        let lo = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) ^ c;
        let hi = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        c = T[7][(lo & 0xff) as usize]
            ^ T[6][((lo >> 8) & 0xff) as usize]
            ^ T[5][((lo >> 16) & 0xff) as usize]
            ^ T[4][(lo >> 24) as usize]
            ^ T[3][(hi & 0xff) as usize]
            ^ T[2][((hi >> 8) & 0xff) as usize]
            ^ T[1][((hi >> 16) & 0xff) as usize]
            ^ T[0][(hi >> 24) as usize];
    }
    for &b in chunks.remainder() {
        c = (c >> 8) ^ T[0][((c ^ b as u32) & 0xff) as usize];
    }
    c
}

/// Carry-less multiplication folding.
///
/// Conventions (all in GF(2)[x], P = the 33-bit polynomial behind `FG_POLY`). The stream is
/// LSB-first, so a 16-byte block loaded little-endian into an xmm register ("lane") holds stream
/// bit b at register bit b, and bit b is the coefficient of x^(127-b): the first bit is the highest
/// power. The low qword H therefore holds the higher powers and the lane is H·x^64 + L, with each
/// qword read as a reflected 64-bit polynomial (bit i = x^(63-i)). The CRC register after a
/// message M is M·x^32 mod P, reflected (bit i = x^(31-i)), and the register `c` it starts from
/// enters as an XOR into the first 32 stream bits, exactly as the tables take it.
///
/// PCLMULQDQ of reflected qwords a and k sets result bit i+j for a_i·k_j, so read as a lane (bit
/// m = x^(127-m)) it is a·K where K = sum k_j·x^(64-j). `key(e)` is the k whose K is
/// x^32·(x^(e-32) mod P) ≡ x^e (mod P): x^(e-32) mod P reflected, shifted left by one. So
/// `clmul(a, key(e))` is a lane ≡ a·x^e of degree < 127, which is all folding needs.
#[cfg(target_arch = "x86_64")]
mod clmul {
    use super::{FG_POLY, update_table};
    use std::arch::x86_64::*;
    use std::sync::atomic::{AtomicU8, Ordering};

    /// Lanes folded in parallel over the bulk of the data (each 128 bits).
    const LANES: usize = 4;

    pub(super) struct Keys {
        /// [low-qword key, high-qword key] to move a lane forward over LANES lanes (F bits):
        /// the low qword H needs x^(F+64), the high qword L needs x^F.
        fold_n: [u64; 2],
        /// The same for one lane (F = 128).
        fold_1: [u64; 2],
        /// x^96, for the 96 -> 64 bit step of the final reduction.
        k96: u64,
        /// Barrett: floor(x^64 / P) and P, both as reflected 33-bit values (bit i = x^(32-i)).
        mu: u64,
        poly: u64,
    }

    impl Keys {
        pub(super) const fn new(poly: u32) -> Keys {
            let f = 128 * LANES as u32;
            Keys {
                fold_n: [key(poly, f + 64), key(poly, f)],
                fold_1: [key(poly, 128 + 64), key(poly, 128)],
                k96: key(poly, 96),
                mu: reflect33(div_x64(poly)),
                poly: ((poly as u64) << 1) | 1,
            }
        }
    }

    pub(super) static FG_KEYS: Keys = Keys::new(FG_POLY);

    /// x^n mod P, reflected (bit i = x^(31-i)): x^0 is bit 31, and each step multiplies by x the
    /// way the table recurrence does.
    pub(super) const fn xpow_mod(poly: u32, n: u32) -> u32 {
        let mut r = 0x8000_0000u32;
        let mut i = 0;
        while i < n {
            r = (r >> 1) ^ (poly & (r & 1).wrapping_neg());
            i += 1;
        }
        r
    }

    /// The multiplier for x^e (e >= 32), see the module docs.
    pub(super) const fn key(poly: u32, e: u32) -> u64 {
        (xpow_mod(poly, e - 32) as u64) << 1
    }

    /// floor(x^64 / P) in normal bit order (bit k = x^k; degree 32), by long division.
    pub(super) const fn div_x64(poly: u32) -> u64 {
        let p = (1u128 << 32) | poly.reverse_bits() as u128;
        let mut rem = 1u128 << 64;
        let mut q = 0u64;
        let mut k = 64;
        while k >= 32 {
            if rem & (1u128 << k) != 0 {
                rem ^= p << (k - 32);
                q |= 1 << (k - 32);
            }
            k -= 1;
        }
        q
    }

    /// Reflects a polynomial of degree <= 32 (bit k -> bit 32-k).
    pub(super) const fn reflect33(v: u64) -> u64 {
        v.reverse_bits() >> 31
    }

    const UNKNOWN: u8 = 0;
    const NO: u8 = 1;
    const YES: u8 = 2;
    static HAVE: AtomicU8 = AtomicU8::new(UNKNOWN);

    /// Whether this CPU has PCLMULQDQ (SSE2 is part of x86_64), detected once.
    #[inline]
    pub(super) fn available() -> bool {
        match HAVE.load(Ordering::Relaxed) {
            YES => true,
            NO => false,
            _ => detect(),
        }
    }

    #[cold]
    fn detect() -> bool {
        let yes = std::arch::is_x86_feature_detected!("pclmulqdq");
        HAVE.store(if yes { YES } else { NO }, Ordering::Relaxed);
        yes
    }

    /// `super::update` on the carry-less path: whole 16-byte blocks here, the last 0..15 bytes on
    /// the tables.
    ///
    /// # Safety
    /// The CPU must have PCLMULQDQ (`available()`).
    #[target_feature(enable = "pclmulqdq")]
    pub(super) unsafe fn update(c: u32, data: &[u8]) -> u32 {
        let (blocks, tail) = data.as_chunks::<16>();
        update_table(crc_blocks(c, blocks, &FG_KEYS), tail)
    }

    #[target_feature(enable = "pclmulqdq")]
    fn load(b: &[u8; 16]) -> __m128i {
        // SAFETY: `b` is 16 readable bytes, and loadu takes any alignment.
        unsafe { _mm_loadu_si128(b.as_ptr().cast()) }
    }

    #[target_feature(enable = "pclmulqdq")]
    fn keys(k: [u64; 2]) -> __m128i {
        _mm_set_epi64x(k[1] as i64, k[0] as i64)
    }

    /// The lane times x^F (mod P), for the F that `k` was made for: H·x^(F+64) + L·x^F.
    #[target_feature(enable = "pclmulqdq")]
    fn fold(x: __m128i, k: __m128i) -> __m128i {
        _mm_xor_si128(_mm_clmulepi64_si128(x, k, 0x00), _mm_clmulepi64_si128(x, k, 0x11))
    }

    /// The CRC register after `blocks`, from register `c`, for the polynomial `k` was made for.
    #[target_feature(enable = "pclmulqdq")]
    pub(super) fn crc_blocks(c: u32, blocks: &[[u8; 16]], k: &Keys) -> u32 {
        let k1 = keys(k.fold_1);
        let crc = _mm_cvtsi32_si128(c as i32);
        // Fold until one lane X is left that is ≡ everything so far (mod P), aligned to its end.
        let (mut x, rest) = if let Some((head, tail)) = blocks.split_first_chunk::<LANES>() {
            let mut v = [_mm_setzero_si128(); LANES];
            for i in 0..LANES {
                v[i] = load(&head[i]);
            }
            v[0] = _mm_xor_si128(v[0], crc);
            let kn = keys(k.fold_n);
            let (groups, rest) = tail.as_chunks::<LANES>();
            for g in groups {
                for i in 0..LANES {
                    v[i] = _mm_xor_si128(fold(v[i], kn), load(&g[i]));
                }
            }
            let mut x = v[0];
            for &lane in &v[1..] {
                x = _mm_xor_si128(fold(x, k1), lane);
            }
            (x, rest)
        } else if let Some((first, rest)) = blocks.split_first() {
            (_mm_xor_si128(load(first), crc), rest)
        } else {
            return c;
        };
        for b in rest {
            x = _mm_xor_si128(fold(x, k1), load(b));
        }
        reduce(x, k)
    }

    /// X·x^32 mod P, reflected: the CRC register for a message ≡ X.
    #[target_feature(enable = "pclmulqdq")]
    fn reduce(x: __m128i, k: &Keys) -> u32 {
        let mask32 = _mm_set_epi32(0, 0, 0, -1);
        // 128 -> 96 bits: H·x^128 + L·x^64 = X·x^64 (mod P), in lane bits 0..95.
        let k128 = _mm_set_epi64x(0, k.fold_1[1] as i64);
        let x = _mm_xor_si128(_mm_clmulepi64_si128(x, k128, 0x00), _mm_srli_si128(x, 8));
        // 96 -> 64 bits: the top 32 bits A (lane value A·x^64) become A·x^96, the other 64 move
        // up by x^32; together ≡ X·x^96, in lane bits 0..63. That lane is U·x^64 for the low
        // qword U, so U ≡ X·x^32.
        let k96 = _mm_set_epi64x(0, k.k96 as i64);
        let x = _mm_xor_si128(_mm_clmulepi64_si128(_mm_and_si128(x, mask32), k96, 0x00), _mm_srli_si128(x, 4));
        // Barrett, U = U1·x^32 + U0: q = floor(U1·mu / x^32) sits in bits 0..31 of t1, and
        // U mod P = U0 + (q·P mod x^32) in bits 32..63 of U ^ t2.
        let mu_p = _mm_set_epi64x(k.mu as i64, k.poly as i64);
        let t1 = _mm_clmulepi64_si128(_mm_and_si128(x, mask32), mu_p, 0x10);
        let t2 = _mm_clmulepi64_si128(_mm_and_si128(t1, mask32), mu_p, 0x00);
        (_mm_cvtsi128_si64(_mm_xor_si128(x, t2)) as u64 >> 32) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitwise_step(mut c: u32, b: u8) -> u32 {
        c ^= b as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ (FG_POLY & (c & 1).wrapping_neg());
        }
        c
    }

    fn bitwise(data: &[u8]) -> u32 {
        !data.iter().fold(!0u32, |c, &b| bitwise_step(c, b))
    }

    /// SplitMix64 bytes: deterministic, no dependency.
    fn random_bytes(seed: u64, n: usize) -> Vec<u8> {
        let mut s = seed;
        let mut v = Vec::with_capacity(n + 8);
        while v.len() < n {
            s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            v.extend_from_slice(&(z ^ (z >> 31)).to_le_bytes());
        }
        v.truncate(n);
        v
    }

    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    type Path = fn(u32, &[u8]) -> u32;

    #[cfg(target_arch = "x86_64")]
    fn clmul_path(c: u32, data: &[u8]) -> u32 {
        assert!(clmul::available());
        // SAFETY: checked just above.
        unsafe { clmul::update(c, data) }
    }

    /// The forced table path, the forced carry-less path (when the CPU has it) and the dispatcher.
    fn paths() -> Vec<(&'static str, Path)> {
        let mut v: Vec<(&'static str, Path)> = vec![("table", update_table), ("dispatch", update)];
        #[cfg(target_arch = "x86_64")]
        {
            if clmul::available() {
                v.push(("clmul", clmul_path));
            }
        }
        v
    }

    /// Every length 0..=4096 at every offset 0..16 (so every alignment), from two start registers,
    /// against the bitwise reference (advanced one byte per length).
    fn every_length_and_offset(name: &str, f: Path) {
        for (seed, start) in [(1u64, !0u32), (2, 0x1234_5678)] {
            let buf = random_bytes(seed, 4096 + 16);
            for off in 0..16 {
                let mut want = start;
                for len in 0..=4096 {
                    if len > 0 {
                        want = bitwise_step(want, buf[off + len - 1]);
                    }
                    assert_eq!(f(start, &buf[off..off + len]), want, "{name}: len {len} offset {off} start {start:#x}");
                }
            }
        }
    }

    #[test]
    fn vectors() {
        assert_eq!(hash(b""), 0x0000_0000);
        assert_eq!(hash(b"a"), 0xF6A5_E1A4);
        assert_eq!(hash(b"123456789"), 0xF9CD_CB20);
        assert_eq!(hash(&[0xFF; 32]), 0xF7FA_67B7);
        assert_eq!(hash(&vec![0u8; 1 << 20]), 0xFF34_35BA);
        // FreeArc header block "ArC\x01" 00 00 06 07: stored CRC in every FitGirl archive.
        assert_eq!(hash(&[0x41, 0x72, 0x43, 0x01, 0x00, 0x00, 0x06, 0x07]), 0xF664_DCE3);
        // Its descriptor (everything but the trailing descriptor CRC) -> stored f6d0be5a.
        let desc = [
            0x41, 0x72, 0x43, 0x01, 0x02, b's', b't', b'o', b'r', b'i', b'n', b'g', 0x00, 0x10, 0x10, 0xe3, 0xdc,
            0x64, 0xf6,
        ];
        assert_eq!(hash(&desc), 0xF6D0_BE5A);
        assert_eq!(T[0][128], FG_POLY);
        assert_eq!(T[0][1], 0x029F_6AC5);
    }

    #[test]
    fn slicing_matches_bitwise_and_streaming() {
        let data: Vec<u8> = (0..100_003u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let want = bitwise(&data);
        assert_eq!(hash(&data), want);
        for split in [1usize, 3, 7, 8, 9, 4096, 65_537] {
            let mut h = Hasher::new();
            for c in data.chunks(split) {
                h.update(c);
            }
            assert_eq!(h.finalize(), want, "split {split}");
        }
    }

    #[test]
    fn fallback_forced_every_length_and_offset() {
        every_length_and_offset("table", update_table);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn clmul_forced_every_length_and_offset() {
        if !clmul::available() {
            eprintln!("skipped: this CPU has no PCLMULQDQ");
            return;
        }
        every_length_and_offset("clmul", clmul_path);
    }

    #[test]
    fn dispatch_every_length_and_offset() {
        every_length_and_offset("dispatch", update);
    }

    #[test]
    fn big_buffers() {
        let data = random_bytes(3, (64 << 20) + 13);
        let whole = !bitwise(&data[..64 << 20]);
        let odd = !bitwise(&data[5..]);
        for (name, f) in paths() {
            assert_eq!(f(!0, &data[..64 << 20]), whole, "{name}: 64 MiB");
            assert_eq!(f(!0, &data[5..]), odd, "{name}: 64 MiB + 8 at offset 5");
        }
        assert_eq!(hash(&data[..64 << 20]), !whole);
    }

    #[test]
    fn all_zero_and_all_ff() {
        for fill in [0x00u8, 0xFF] {
            let data = vec![fill; (16 << 20) + 7];
            for (name, f) in paths() {
                let mut want = !0u32;
                for len in 0..=4096 {
                    if len > 0 {
                        want = bitwise_step(want, fill);
                    }
                    assert_eq!(f(!0, &data[..len]), want, "{name}: {fill:#x} x {len}");
                }
            }
            let want = !bitwise(&data);
            for (name, f) in paths() {
                assert_eq!(f(!0, &data), want, "{name}: {fill:#x} x 16 MiB + 7");
            }
        }
        // Four 0xFF bytes cancel the initial register: the lanes start out all zero.
        assert_eq!(hash(&[0xFF; 4]), 0xFFFF_FFFF);
        assert_eq!(hash(&[0xFF; 64]), bitwise(&[0xFF; 64]));
    }

    #[test]
    fn streaming_random_splits() {
        let data = random_bytes(4, (1 << 20) + 333);
        let want = bitwise(&data);
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for round in 0..120 {
            // Mostly short pieces around the thresholds, some longer ones, now and then empty.
            let mut cuts = Vec::new();
            let mut at = 0;
            while at < data.len() {
                let n = match rng.below(10) {
                    0 => 0,
                    1..=5 => rng.below(150),
                    6..=8 => rng.below(5000),
                    _ => rng.below(300_000),
                }
                .min(data.len() - at);
                cuts.push((at, at + n));
                at += n;
            }
            let mut h = Hasher::new();
            let mut twin = None;
            for (i, &(a, b)) in cuts.iter().enumerate() {
                h.update(&data[a..b]);
                if i == cuts.len() / 2 {
                    twin = Some((h.clone(), i));
                }
            }
            assert_eq!(h.finalize(), want, "round {round}: Hasher");
            if let Some((mut t, i)) = twin {
                for &(a, b) in &cuts[i + 1..] {
                    t.update(&data[a..b]);
                }
                assert_eq!(t.finalize(), want, "round {round}: clone");
            }
            for (name, f) in paths() {
                let c = cuts.iter().fold(!0, |c, &(a, b)| f(c, &data[a..b]));
                assert_eq!(!c, want, "round {round}: {name}");
            }
        }
    }

    /// The key derivation, run on zlib's polynomial, gives the constants published for it (Linux
    /// arch/x86/crypto/crc32-pclmul_asm.S, Intel's paper): R1..R5, u' and P'.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn keys_match_published_zlib_constants() {
        use clmul::*;
        let p = 0xEDB8_8320;
        assert_eq!(key(p, 4 * 128 + 64), 0x1_5444_2bd4); // R1
        assert_eq!(key(p, 4 * 128), 0x1_c6e4_1596); // R2
        assert_eq!(key(p, 128 + 64), 0x1_7519_97d0); // R3
        assert_eq!(key(p, 128), 0x0_ccaa_009e); // R4
        assert_eq!(key(p, 96), 0x1_63cd_6124); // R5
        assert_eq!(div_x64(p), 0x1_04D1_01DF); // mu, normal order (Intel's paper)
        assert_eq!(reflect33(div_x64(p)), 0x1_F701_1641); // u'
        assert_eq!((p as u64) << 1 | 1, 0x1_DB71_0641); // P'
        // FitGirl's: x^32 mod P is P itself without the x^32 term; x^31 is just bit 0.
        assert_eq!(xpow_mod(FG_POLY, 32), FG_POLY);
        assert_eq!(xpow_mod(FG_POLY, 31), 1);
    }

    /// The same kernel with zlib's constants against crc32fast: the folding and reduction are
    /// right for a second polynomial too, not tuned to one.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn clmul_kernel_on_zlib_poly_matches_crc32fast() {
        if !clmul::available() {
            eprintln!("skipped: this CPU has no PCLMULQDQ");
            return;
        }
        let zlib = clmul::Keys::new(0xEDB8_8320);
        let data = random_bytes(5, 1 << 20);
        let (blocks, _) = data.as_chunks::<16>();
        for n in (0..=300).chain([1000, 4095, 4096, blocks.len()]) {
            // SAFETY: checked above that the CPU has PCLMULQDQ.
            let got = !unsafe { clmul::crc_blocks(!0, &blocks[..n], &zlib) };
            assert_eq!(got, crc32fast::hash(&data[..n * 16]), "{n} blocks");
        }
    }

    fn best_of_3(mut f: impl FnMut()) -> f64 {
        (0..3)
            .map(|_| {
                let t = std::time::Instant::now();
                f();
                t.elapsed().as_secs_f64()
            })
            .fold(f64::INFINITY, f64::min)
    }

    /// cargo test --release fgcrc::tests::bench -- --ignored --nocapture --test-threads 1
    #[test]
    #[ignore]
    fn bench_throughput() {
        use std::hint::black_box;
        let gib = random_bytes(6, 1 << 30);
        for (name, f) in paths() {
            let s = best_of_3(|| {
                black_box(f(!0, black_box(&gib)));
            });
            println!("1 GiB, {name:>8}: {:6.2} GB/s", (1u64 << 30) as f64 / s / 1e9);
        }
        // Cache-resident: 256 KiB pieces, like freshly written chunks, 4096 times (1 GiB).
        let piece = &gib[..256 << 10];
        for (name, f) in paths() {
            let s = best_of_3(|| {
                for _ in 0..4096 {
                    black_box(f(!0, black_box(piece)));
                }
            });
            println!("256 KiB x 4096, {name:>8}: {:6.2} GB/s", (1u64 << 30) as f64 / s / 1e9);
        }
        // Short inputs, for CLMUL_MIN: ns per call.
        for len in [8usize, 16, 24, 32, 48, 64, 96, 128, 256, 1024, 4096] {
            let reps = (64 << 20) / len.max(64);
            let mut line = format!("{len:>5} B:");
            for (name, f) in paths() {
                let s = best_of_3(|| {
                    for i in 0..reps {
                        black_box(f(!0, black_box(&gib[i & 4095..][..len])));
                    }
                });
                line += &format!("  {name} {:6.2} ns", s / reps as f64 * 1e9);
            }
            println!("{line}");
        }
    }
}
