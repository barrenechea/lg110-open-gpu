//! The B3 gate: prove the correct `BSTRINS.D` semantics from the closed compiler's own
//! emitted bytes, independent of Ghidra. This is a test-only Rust port of
//! `truth/isa/verify_bstrins_semantics.py`, run by `cargo test`. Gate B3 in `verify-core.py`
//! runs that script and checks that the words `0xe8102001`, `0xf8100003` and
//! `0x1122330011667788` appear in its output.
//!
//! Ghidra issue #9434: `bstrins.w/d` must replace `rd[msb:lsb]` with the low source bits of
//! `rj`, so `repl = rj & mask`. The previous L0 fix took the wrong source bits,
//! `repl = (rj >> lsb) & mask`, which reads `rj[msb:lsb]` instead of `rj[msb-lsb:0]`.

/// The low `count` bits, guarding the width-64 case where a bare `1u64 << 64` would panic.
fn mask_of(count: u32) -> u64 {
    if count >= 64 {
        u64::MAX
    } else {
        (1u64 << count) - 1
    }
}

/// The correct `BSTRINS.D` semantics: `rd[msb:lsb]` becomes the low source bits of `rj`.
fn bstrins_correct(rd: u64, rj: u64, msb: u32, lsb: u32) -> u64 {
    // INFALLIBLE: msb <= 63 and lsb <= msb for every BSTRINS.D form, so the shifts below stay in range.
    let mask = mask_of(msb + 1 - lsb);
    let repl = rj & mask;
    (rd & !(mask << lsb)) | (repl << lsb)
}

/// The previous L0 fix from Ghidra issue #9434: it takes `rj[msb:lsb]`, the wrong source bits.
fn bstrins_l0fix(rd: u64, rj: u64, msb: u32, lsb: u32) -> u64 {
    let mask = mask_of(msb + 1 - lsb);
    let repl = (rj >> lsb) & mask;
    (rd & !(mask << lsb)) | (repl << lsb)
}

/// Decodes a VOP3 word pair the way `decode_VOP3` at `0x1a4b5c8` does, then returns the low and
/// high 32-bit halves. The words are 32 bits each, so u32 arithmetic truncates exactly where the
/// Python source masks with `& 0xffffffff`.
fn decode_vop3(w: u32, w1: u32) -> (u32, u32) {
    let lo = 0xe800_0000
        | (w >> 9 & 1) << 1
        | (w1 >> 8 & 1)
        | (w1 >> 27 & 3) << 9
        | (w1 >> 26 & 1) << 6
        | (w1 >> 30 & 1) << 5
        | (w1 >> 17 & 1) << 3
        | (w1 >> 29 & 1) << 2
        | (w1 >> 31 & 1) << 8
        | ((w >> 16) & 0x3ff) << 12
        | (w >> 15 & 1) << 11
        | (w >> 10 & 1) << 7
        | (w >> 9 & 1) << 4;
    let hi = (w1 & 0xff) | ((w1 >> 9 & 0xff) << 8) | ((w1 >> 18 & 0xff) << 16) | ((w & 0xff) << 24);
    (lo, hi)
}

/// Decodes a MUBUF word pair the way `decode_MUBUF` at `0x1a4b6b8` does. u32 arithmetic truncates
/// exactly where the Python source masks with `& 0xffffffff`, including `(w1 << 11) & 0xffffffff`.
fn decode_mubuf(w: u32, w1: u32) -> (u32, u32) {
    let lo = 0xf800_0000
        | (w & 0xfff) << 8
        | (w >> 18 & 0x7f)
        | (w >> 12 & 1) << 20
        | (w >> 13 & 1) << 21;
    let hi =
        ((w1 >> 24 & 0xff) << 24) | ((w1 << 11 >> 27) << 18) | (w1 >> 8 & 0xff) << 8 | (w1 & 0xff);
    (lo, hi)
}

/// Builds the 64-bit result the way the script does: `a0 = 0`, then two `bstrins.d` steps that
/// place `lo` at bits 31..0 and `hi` at bits 63..32, so the correct semantics give `(hi << 32) | lo`.
fn assemble(lo: u32, hi: u32, sem: fn(u64, u64, u32, u32) -> u64) -> u64 {
    let mut a0 = 0u64;
    a0 = sem(a0, u64::from(lo), 31, 0);
    a0 = sem(a0, u64::from(hi), 63, 32);
    a0
}

mod tests {
    use super::{assemble, bstrins_correct, bstrins_l0fix, decode_mubuf, decode_vop3};

    /// The MUBUF sample word pair for `buffer_load_format_xyzw v[1:4],v0,s[4:7],s8 offen`,
    /// with `op3=8`, `op2=4`, `op0=1`.
    fn mubuf_sample() -> (u32, u32) {
        let w1 = (8u32 << 24) | ((4 & 0x7c) << 14) | (1 << 8);
        (0xe00c_1000, w1)
    }

    #[test]
    fn correct_bstrins_reproduces_the_three_oracle_words() {
        // Sample 1: decode_VOP3 v_sub_f32_e64 v0,v0,s2, oracle 0xe8102001 0x00000200. Here
        // w1 = 0x500 carries src0 v0 at 0x100 and src1 s2 at 2 << 9.
        let (lo, hi) = decode_vop3(0xd102_0000, 0x500);
        assert_eq!(assemble(lo, hi, bstrins_correct), 0x0000_0200_e810_2001);

        // Sample 2: decode_MUBUF buffer_load_format_xyzw, oracle 0xf8100003 0x08040100.
        let (w, w1) = mubuf_sample();
        let (lo, hi) = decode_mubuf(w, w1);
        assert_eq!(assemble(lo, hi, bstrins_correct), 0x0804_0100_f810_0003);

        // Sample 3: Ghidra issue #9434 bstrins.d a0,a1,40,24, oracle 0x1122330011667788.
        assert_eq!(
            bstrins_correct(0x1122_3344_5566_7788, 0xaabb_ccdd_eeff_0011, 40, 24),
            0x1122_3300_1166_7788
        );
    }

    #[test]
    fn the_l0fix_takes_the_wrong_source_bits() {
        // The first bstrins step has lsb 0, where rj & mask equals (rj >> 0) & mask, so the low
        // word is identical under both semantics. The difference shows in the high word, the
        // second bstrins step with lsb 32, which is what makes the correct semantics load-bearing.
        let (lo, hi) = decode_vop3(0xd102_0000, 0x500);
        assert_eq!(assemble(lo, hi, bstrins_l0fix), 0x0000_0000_e810_2001);
        assert_ne!(
            assemble(lo, hi, bstrins_l0fix),
            assemble(lo, hi, bstrins_correct)
        );

        let (w, w1) = mubuf_sample();
        let (lo, hi) = decode_mubuf(w, w1);
        assert_eq!(assemble(lo, hi, bstrins_l0fix), 0x0000_0000_f810_0003);

        assert_eq!(
            bstrins_l0fix(0x1122_3344_5566_7788, 0xaabb_ccdd_eeff_0011, 40, 24),
            0x1122_32dd_ee66_7788
        );
    }

    #[test]
    fn the_full_width_form_copies_the_whole_source() {
        // Width 64 is the one special-cased mask and no oracle word carries it, so pin the
        // branch here, mirroring the lib.rs width-64 test. A regression to a bare
        // `(1u64 << 64) - 1` panics in a debug build.
        assert_eq!(
            bstrins_correct(0xdead_beef_cafe_f00d, 0x1234_5678_9abc_def0, 63, 0),
            0x1234_5678_9abc_def0
        );
    }
}
