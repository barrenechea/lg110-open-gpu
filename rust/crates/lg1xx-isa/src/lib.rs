#![no_std]
#![forbid(unsafe_code)]

mod generated;

pub use generated::*;

/// The LG1xx hardware family encoders, a typed-operand port of the C
/// `lg1xx_encoder.c`. See the [`encoder`] module for details.
pub mod encoder;

/// The number of instruction operand slots the VI encoding uses, `op0..op12`. The
/// generator in `xtask/src/gen_isa.rs` mirrors this value.
pub const OPERAND_SLOTS: usize = 13;

/// One bitfield move of an `encode_vi` formula: take the `width` bits starting at
/// `src_start` of operand `src` and place them at bit `dst`. The field order is
/// `(src, src_start, width, dst)`. The generator emits these from
/// `truth/isa/opcode_formulas.tsv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViMove(pub u8, pub u8, pub u8, pub u8);

/// Encodes one instruction's 64-bit word from its operands: the opcode's `InstBits` base
/// OR'd with the `VI_MOVES` bitfield moves that the closed compiler's formula decomposes
/// into. Returns `None` for an opcode the closed compiler left as `UNK`, which has no
/// closed-form encoding.
#[must_use]
#[expect(
    clippy::as_conversions,
    reason = "McOpcode is repr(u16), so its discriminant casts to u16 to index the tables"
)]
pub fn encode_vi(opcode: McOpcode, operands: &[u64; OPERAND_SLOTS]) -> Option<u64> {
    let index = opcode as u16;
    let moves = VI_MOVES[usize::from(index)]?;
    Some(apply_vi_moves(
        INSTBITS[usize::from(index)],
        moves,
        operands,
    ))
}

/// OR's every bitfield move onto the `InstBits` base, the move loop `encode_vi` runs.
fn apply_vi_moves(base: u64, moves: &[ViMove], operands: &[u64; OPERAND_SLOTS]) -> u64 {
    // INFALLIBLE: the generator emits src_start and dst below 64 and width at most 64, so
    // these shifts stay in range and the width-64 mask is the only special case.
    let mut result = base;
    for &ViMove(src, src_start, width, dst) in moves {
        let mask = if width == 64 {
            u64::MAX
        } else {
            (1u64 << width) - 1
        };
        let value = (operands[usize::from(src)] >> src_start) & mask;
        result |= value << dst;
    }
    result
}

#[cfg(test)]
mod bstrins;

#[cfg(test)]
mod tests {
    use crate::{INSTBITS, McOpcode, OPERAND_SLOTS, ViMove, apply_vi_moves, encode_vi};

    #[test]
    #[expect(
        clippy::as_conversions,
        reason = "the enum is repr(u16), so a discriminant casts to u16 and to usize to index"
    )]
    fn opcode_tables_pin_the_source_tsv_values() {
        assert_eq!(INSTBITS.len(), 3669);

        assert_eq!(McOpcode::PHI as u16, 0);
        assert_eq!(INSTBITS[McOpcode::PHI as usize], 0);

        let atomic = McOpcode::BUFFER_ATOMIC_ADD_BOTHEN_RTN_vi;
        assert_eq!(atomic as u16, 1356);
        assert_eq!(INSTBITS[atomic as usize], 0xe108_7000);

        let last = McOpcode::V_XOR_B32_e64_vi;
        assert_eq!(last as u16, 3668);
        assert_eq!(INSTBITS[last as usize], 0xd115_0000);
    }

    #[test]
    fn encode_vi_returns_none_for_an_unimplemented_opcode() {
        // PHI is UNK(bl), so the closed compiler left no formula and there is nothing to
        // encode. None marks that, distinct from an opcode whose moves list is empty.
        assert_eq!(encode_vi(McOpcode::PHI, &[0u64; OPERAND_SLOTS]), None);
    }

    #[test]
    fn encode_vi_with_zero_operands_stays_at_the_instbits_base() {
        // S_BARRIER's formula is just InstBits, so it has zero moves and every operand
        // set encodes to the base.
        let ops = [0u64; OPERAND_SLOTS];
        assert_eq!(encode_vi(McOpcode::S_BARRIER, &ops), Some(0xbf8a_0000));
        // Zero operands also leave a move-bearing opcode at its base, since each move
        // reads from an operand that is zero.
        assert_eq!(encode_vi(McOpcode::S_NOP, &ops), Some(0xbf80_0000));
    }

    #[test]
    fn encode_vi_applies_the_moves_over_the_base() {
        // S_NOP's formula is (InstBits | (op0 & 0xffff)): only the low 16 bits of op0
        // move, OR'd onto the 0xbf80_0000 base.
        let mut ops = [0u64; OPERAND_SLOTS];
        ops[0] = 0x1234_5678_9abc_cdef;
        assert_eq!(encode_vi(McOpcode::S_NOP, &ops), Some(0xbf80_cdef));
    }

    #[test]
    fn apply_vi_moves_copies_a_full_width_move_without_truncation() {
        // Width 64 is the one special-cased mask and no shipped row carries it, so pin the
        // branch here. A regression to a bare `(1u64 << 64) - 1` panics in a debug build.
        let ops = [0xdead_beef_cafe_f00d; OPERAND_SLOTS];
        assert_eq!(
            apply_vi_moves(0, &[ViMove(0, 0, 64, 0)], &ops),
            0xdead_beef_cafe_f00d
        );
    }
}
