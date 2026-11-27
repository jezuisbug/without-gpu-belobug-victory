//! Sums of doubles on a host without doubles (Intel's integrated GPUs: no
//! `DoublePrecisionFloatShaderOps`), from 32- and 64-bit integers.
//!
//! The only doubles the translator emits are the console's whole-wave
//! `v_add_f64` sums ([`Lower::active_f64_sum`]). Here each lane's double
//! becomes a fixed-point integer on the grid of the wave's largest
//! exponent:
//!
//! - 53 bits of mantissa;
//! - 3 more below, the lowest a sticky bit, as a hardware adder's guard,
//!   round and sticky bits;
//! - a sign.
//!
//! The wave sums it in three 20-bit pieces with 32-bit wave sums, and the
//! total is rounded to nearest even once.
//!
//! - Two doubles (the halves of a wave of 64 on two host waves) add
//!   correctly rounded.
//! - A wave's sum is within an ulp or so of the largest term: the console's
//!   tree of adds rounds after each, so it can differ in the last bit or so.
//! - A sum that cancels is exact.
//! - Subnormals are kept.
//! - Infinities and NaN come out as an add would give them: NaN for
//!   +inf + -inf, and the default quiet NaN for any NaN in.
use super::*;

/// The guard bits below a mantissa on the common grid (the lowest one
/// sticky).
const GUARD: i64 = 3;

/// A double taken apart for [`Lower::fixed_on`].
#[derive(Clone, Copy)]
pub(super) struct F64Parts {
    /// Negative (`i1`).
    sign: V,
    /// The biased exponent, 1 for a subnormal or a zero (`i32`, 1..=2046),
    /// and 1 for an infinity or a NaN too, which [`F64Parts::nan`] and
    /// [`F64Parts::inf`] carry instead.
    exp: V,
    /// The mantissa with its leading bit (`i64`, below 2^53); 0 for an
    /// infinity or a NaN.
    mant: V,
    /// A NaN (`i1`).
    nan: V,
    /// An infinity (`i1`).
    inf: V,
    /// Negative zero (`i1`).
    neg_zero: V,
}

impl Lower<'_> {
    fn k64(&mut self, v: i64) -> V {
        let t = self.s.m.int(64);
        self.s.m.int_const(t, v)
    }

    /// The double whose dwords are `lo` and `hi`, taken apart.
    pub(super) fn f64_parts(&mut self, lo: V, hi: V) -> F64Parts {
        let c = self.cur;
        let (k0, k1) = (self.s.m.i32(0), self.s.m.i32(1));
        let (k20, k7ff) = (self.s.m.i32(20), self.s.m.i32(0x7FF));
        let e = self.s.m.bin(c, Bin::LShr, hi, k20);
        let e = self.s.m.bin(c, Bin::And, e, k7ff);
        let sign = self.s.m.cmp(c, pred::SLT, hi, k0);
        let frac_mask = self.s.m.i32(0x000F_FFFF);
        let frac_hi = self.s.m.bin(c, Bin::And, hi, frac_mask);
        let any = self.s.m.bin(c, Bin::Or, frac_hi, lo);
        let frac_nz = self.s.m.cmp(c, pred::NE, any, k0);
        let special = self.s.m.cmp(c, pred::EQ, e, k7ff);
        let nan = self.s.m.bin(c, Bin::And, special, frac_nz);
        let no_frac = self.s.m.cmp(c, pred::EQ, any, k0);
        let inf = self.s.m.bin(c, Bin::And, special, no_frac);
        let normal = self.s.m.cmp(c, pred::NE, e, k0);
        let normal = {
            let finite = self.s.m.cmp(c, pred::NE, e, k7ff);
            self.s.m.bin(c, Bin::And, normal, finite)
        };
        let lead = self.s.m.i32(0x0010_0000);
        let lead = self.s.m.select(c, normal, lead, k0);
        let top = self.s.m.bin(c, Bin::Or, frac_hi, lead);
        let mant = self.join64(lo, top);
        let zero = self.k64(0);
        let mant = self.s.m.select(c, special, zero, mant);
        let exp = self.s.m.select(c, normal, e, k1);
        let is_zero = {
            let m0 = self.s.m.cmp(c, pred::EQ, mant, zero);
            let e0 = self.s.m.cmp(c, pred::EQ, e, k0);
            self.s.m.bin(c, Bin::And, m0, e0)
        };
        let neg_zero = self.s.m.bin(c, Bin::And, is_zero, sign);
        F64Parts {
            sign,
            exp,
            mant,
            nan,
            inf,
            neg_zero,
        }
    }

    /// `p` on the grid of exponent `top` (at least `p`'s): a signed `i64`
    /// of the mantissa shifted to `top`, [`GUARD`] bits more, the bits
    /// shifted out kept as a sticky bit. Its magnitude is below 2^56.
    pub(super) fn fixed_on(&mut self, p: &F64Parts, top: V) -> V {
        let c = self.cur;
        let t64 = self.s.m.int(64);
        let guard = self.k64(GUARD);
        let a = self.s.m.bin(c, Bin::Shl, p.mant, guard);
        let shift = self.s.m.bin(c, Bin::Sub, top, p.exp);
        let k56 = self.s.m.i32(56);
        let k0 = self.s.m.i32(0);
        let gone = self.s.m.cmp(c, pred::IUGE, shift, k56);
        let shift = self.s.m.select(c, gone, k0, shift);
        let shift = self.s.m.cast(c, Cast::ZExt, shift, t64);
        let q = self.s.m.bin(c, Bin::LShr, a, shift);
        let one = self.k64(1);
        let mask = self.s.m.bin(c, Bin::Shl, one, shift);
        let mask = self.s.m.bin(c, Bin::Sub, mask, one);
        let lost = self.s.m.bin(c, Bin::And, a, mask);
        let zero = self.k64(0);
        let sticky = self.s.m.cmp(c, pred::NE, lost, zero);
        let any = self.s.m.cmp(c, pred::NE, p.mant, zero);
        let q = self.s.m.select(c, gone, zero, q);
        let sticky = self.s.m.select(c, gone, any, sticky);
        let sticky = self.s.m.cast(c, Cast::ZExt, sticky, t64);
        let q = self.s.m.bin(c, Bin::Or, q, sticky);
        let neg = self.s.m.bin(c, Bin::Sub, zero, q);
        self.s.m.select(c, p.sign, neg, q)
    }

    /// The bit number of `x`'s top bit (`i32`, below 64; anything for 0).
    fn top_bit64(&mut self, x: V) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let k32 = self.k64(32);
        let hi = self.s.m.bin(c, Bin::LShr, x, k32);
        let hi = self.s.m.cast(c, Cast::Trunc, hi, i32t);
        let lo = self.s.m.cast(c, Cast::Trunc, x, i32t);
        // DXIL's FirstbitHi counts from the top bit.
        let from_top =
            |l: &mut Self, v: V| l.s.op(c, "unaryBits.i32", Attr::ReadNone, i32t, 33, &[v]);
        let (fh, fl) = (from_top(self, hi), from_top(self, lo));
        let (k31, k63, k0) = (self.s.m.i32(31), self.s.m.i32(63), self.s.m.i32(0));
        let in_hi = self.s.m.bin(c, Bin::Sub, k63, fh);
        let in_lo = self.s.m.bin(c, Bin::Sub, k31, fl);
        let high = self.s.m.cmp(c, pred::NE, hi, k0);
        self.s.m.select(c, high, in_hi, in_lo)
    }

    /// The double nearest `sum` on the grid of exponent `top`
    /// ([`Self::fixed_on`]; its magnitude below 2^62), rounded to nearest
    /// even, with the specials given (`i1`s): its dwords `(lo, hi)`.
    /// `neg_zero`: an exact zero is `-0.0` (every term was).
    pub(super) fn f64_from_fixed(
        &mut self,
        sum: V,
        top: V,
        (nan, pos_inf, neg_inf, neg_zero): (V, V, V, V),
    ) -> (V, V) {
        let c = self.cur;
        let (i32t, t64) = (self.s.t.i32, self.s.m.int(64));
        let zero = self.k64(0);
        let neg = self.s.m.cmp(c, pred::SLT, sum, zero);
        let minus = self.s.m.bin(c, Bin::Sub, zero, sum);
        let mag = self.s.m.select(c, neg, minus, sum);
        let is_zero = self.s.m.cmp(c, pred::EQ, mag, zero);
        let p = self.top_bit64(mag);
        // The biased exponent of a double whose top bit is `p` on the grid.
        let base = self.s.m.i32(52 + GUARD as u32);
        let er = self.s.m.bin(c, Bin::Add, p, top);
        let er = self.s.m.bin(c, Bin::Sub, er, base);
        let (k0, k1) = (self.s.m.i32(0), self.s.m.i32(1));
        let under = self.s.m.cmp(c, pred::SLT, er, k1);
        let ec = self.s.m.select(c, under, k1, er);
        // The right shift to 53 bits (more for a subnormal); a left shift
        // when negative.
        let k52 = self.s.m.i32(52);
        let r = self.s.m.bin(c, Bin::Sub, p, k52);
        let more = self.s.m.bin(c, Bin::Sub, ec, er);
        let r = self.s.m.bin(c, Bin::Add, r, more);
        let right = self.s.m.cmp(c, pred::SGT, r, k0);
        let k63 = self.s.m.i32(63);
        let wide = self.s.m.cmp(c, pred::SGT, r, k63);
        let rr = self.s.m.select(c, wide, k63, r);
        let rr = self.s.m.select(c, right, rr, k1);
        let rr = self.s.m.cast(c, Cast::ZExt, rr, t64);
        let q = self.s.m.bin(c, Bin::LShr, mag, rr);
        let one = self.k64(1);
        let mask = self.s.m.bin(c, Bin::Shl, one, rr);
        let half = self.s.m.bin(c, Bin::LShr, mask, one);
        let mask = self.s.m.bin(c, Bin::Sub, mask, one);
        let rem = self.s.m.bin(c, Bin::And, mag, mask);
        let above = self.s.m.cmp(c, pred::IUGT, rem, half);
        let tie = self.s.m.cmp(c, pred::EQ, rem, half);
        let odd = self.s.m.bin(c, Bin::And, q, one);
        let odd = self.s.m.cmp(c, pred::NE, odd, zero);
        let tie_up = self.s.m.bin(c, Bin::And, tie, odd);
        let up = self.s.m.bin(c, Bin::Or, above, tie_up);
        let up = self.s.m.cast(c, Cast::ZExt, up, t64);
        let rounded = self.s.m.bin(c, Bin::Add, q, up);
        let l = self.s.m.bin(c, Bin::Sub, k0, r);
        let l = self.s.m.select(c, right, k0, l);
        let l_wide = self.s.m.cmp(c, pred::SGT, l, k63);
        let l = self.s.m.select(c, l_wide, k63, l);
        let l = self.s.m.cast(c, Cast::ZExt, l, t64);
        let shifted = self.s.m.bin(c, Bin::Shl, mag, l);
        let m = self.s.m.select(c, right, rounded, shifted);
        // Rounding up to 2^53: one bit more of exponent.
        let two53 = self.k64(1 << 53);
        let over = self.s.m.cmp(c, pred::IUGE, m, two53);
        let halved = self.s.m.bin(c, Bin::LShr, m, one);
        let m = self.s.m.select(c, over, halved, m);
        let ec1 = self.s.m.bin(c, Bin::Add, ec, k1);
        let ec = self.s.m.select(c, over, ec1, ec);
        let two52 = self.k64(1 << 52);
        let sub = self.s.m.cmp(c, pred::IULT, m, two52);
        let field = self.s.m.select(c, sub, k0, ec);
        let k2047 = self.s.m.i32(2047);
        let overflow = self.s.m.cmp(c, pred::SGE, ec, k2047);
        let frac_mask = self.k64((1 << 52) - 1);
        let frac = self.s.m.bin(c, Bin::And, m, frac_mask);
        let k32 = self.k64(32);
        let frac_hi = self.s.m.bin(c, Bin::LShr, frac, k32);
        let frac_hi = self.s.m.cast(c, Cast::Trunc, frac_hi, i32t);
        let lo = self.s.m.cast(c, Cast::Trunc, frac, i32t);
        let k20 = self.s.m.i32(20);
        let field = self.s.m.bin(c, Bin::Shl, field, k20);
        let sign_bit = self.s.m.i32(0x8000_0000);
        let sign = self.s.m.select(c, neg, sign_bit, k0);
        let hi = self.s.m.bin(c, Bin::Or, frac_hi, field);
        let hi = self.s.m.bin(c, Bin::Or, hi, sign);
        // An overflow is an infinity of the sum's sign.
        let inf_hi = self.s.m.i32(0x7FF0_0000);
        let signed_inf = self.s.m.bin(c, Bin::Or, inf_hi, sign);
        let hi = self.s.m.select(c, overflow, signed_inf, hi);
        let lo = self.s.m.select(c, overflow, k0, lo);
        let zero_hi = self.s.m.select(c, neg_zero, sign_bit, k0);
        let hi = self.s.m.select(c, is_zero, zero_hi, hi);
        let lo = self.s.m.select(c, is_zero, k0, lo);
        // The specials, as an add gives them.
        let ninf_hi = self.s.m.i32(0xFFF0_0000);
        let any_inf = self.s.m.bin(c, Bin::Or, pos_inf, neg_inf);
        let inf_hi = self.s.m.select(c, pos_inf, inf_hi, ninf_hi);
        let hi = self.s.m.select(c, any_inf, inf_hi, hi);
        let lo = self.s.m.select(c, any_inf, k0, lo);
        let both = self.s.m.bin(c, Bin::And, pos_inf, neg_inf);
        let nan = self.s.m.bin(c, Bin::Or, nan, both);
        let qnan = self.s.m.i32(0x7FF8_0000);
        let hi = self.s.m.select(c, nan, qnan, hi);
        let lo = self.s.m.select(c, nan, k0, lo);
        (lo, hi)
    }

    /// The sum of the host wave's active lanes' doubles `(lo, hi)`, from
    /// 32-bit wave operations: its dwords.
    pub(super) fn wave_f64_sum_soft(&mut self, lo: V, hi: V) -> (V, V) {
        let c = self.cur;
        let (i1t, i32t, t64) = (self.s.t.i1, self.s.t.i32, self.s.m.int(64));
        self.s.flags |= flags::WAVE_OPS | flags::INT64;
        let p = self.f64_parts(lo, hi);
        let wave = |l: &mut Self, v: V, code: u8, unsigned: u8| {
            let (k, u) = (l.s.m.i8(code), l.s.m.i8(unsigned));
            l.s.op(c, "waveActiveOp.i32", Attr::NoUnwind, i32t, 119, &[v, k, u])
        };
        let top = wave(self, p.exp, 3, 1);
        let a = self.fixed_on(&p, top);
        // Three pieces of 20 bits: 64 lanes' sums of the lower two stay
        // below 2^26, the top one (signed) below 2^22 in magnitude.
        let piece = |l: &mut Self, at: i64, signed: bool| {
            let sh = l.k64(at);
            let v =
                l.s.m
                    .bin(c, if signed { Bin::AShr } else { Bin::LShr }, a, sh);
            let v = l.s.m.cast(c, Cast::Trunc, v, i32t);
            if signed {
                v
            } else {
                let mask = l.s.m.i32(0xF_FFFF);
                l.s.m.bin(c, Bin::And, v, mask)
            }
        };
        let (p0, p1, p2) = (
            piece(self, 0, false),
            piece(self, 20, false),
            piece(self, 40, true),
        );
        let (s0, s1, s2) = (
            wave(self, p0, 0, 1),
            wave(self, p1, 0, 1),
            wave(self, p2, 0, 0),
        );
        let s0 = self.s.m.cast(c, Cast::ZExt, s0, t64);
        let s1 = self.s.m.cast(c, Cast::ZExt, s1, t64);
        let s2 = self.s.m.cast(c, Cast::SExt, s2, t64);
        let (k20, k40) = (self.k64(20), self.k64(40));
        let s1 = self.s.m.bin(c, Bin::Shl, s1, k20);
        let s2 = self.s.m.bin(c, Bin::Shl, s2, k40);
        let sum = self.s.m.bin(c, Bin::Add, s0, s1);
        let sum = self.s.m.bin(c, Bin::Add, sum, s2);
        let any = |l: &mut Self, v: V| l.s.op(c, "waveAnyTrue", Attr::NoUnwind, i1t, 113, &[v]);
        let nan = any(self, p.nan);
        let not_sign = {
            let t = self.s.m.bool(true);
            self.s.m.bin(c, Bin::Xor, p.sign, t)
        };
        let pos = self.s.m.bin(c, Bin::And, p.inf, not_sign);
        let neg = self.s.m.bin(c, Bin::And, p.inf, p.sign);
        let (pos, neg) = (any(self, pos), any(self, neg));
        let neg_zero = self
            .s
            .op(c, "waveAllTrue", Attr::NoUnwind, i1t, 114, &[p.neg_zero]);
        self.f64_from_fixed(sum, top, (nan, pos, neg, neg_zero))
    }

    /// `a + b` of two doubles' dwords, correctly rounded: the dwords of the
    /// sum.
    pub(super) fn f64_add_soft(&mut self, a: (V, V), b: (V, V)) -> (V, V) {
        let c = self.cur;
        self.s.flags |= flags::INT64;
        let (pa, pb) = (self.f64_parts(a.0, a.1), self.f64_parts(b.0, b.1));
        let larger = self.s.m.cmp(c, pred::IUGT, pa.exp, pb.exp);
        let top = self.s.m.select(c, larger, pa.exp, pb.exp);
        let (fa, fb) = (self.fixed_on(&pa, top), self.fixed_on(&pb, top));
        let sum = self.s.m.bin(c, Bin::Add, fa, fb);
        let either = |l: &mut Self, x: V, y: V| l.s.m.bin(c, Bin::Or, x, y);
        let nan = either(self, pa.nan, pb.nan);
        let t = self.s.m.bool(true);
        let pos = |l: &mut Self, p: &F64Parts| {
            let ns = l.s.m.bin(c, Bin::Xor, p.sign, t);
            l.s.m.bin(c, Bin::And, p.inf, ns)
        };
        let negi = |l: &mut Self, p: &F64Parts| l.s.m.bin(c, Bin::And, p.inf, p.sign);
        let (pa_pos, pb_pos) = (pos(self, &pa), pos(self, &pb));
        let (pa_neg, pb_neg) = (negi(self, &pa), negi(self, &pb));
        let pos = either(self, pa_pos, pb_pos);
        let neg = either(self, pa_neg, pb_neg);
        let neg_zero = self.s.m.bin(c, Bin::And, pa.neg_zero, pb.neg_zero);
        self.f64_from_fixed(sum, top, (nan, pos, neg, neg_zero))
    }
}
