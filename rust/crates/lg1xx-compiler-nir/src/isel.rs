//! NIR to semantic IR instruction selection.
//!
//! This module ports the C++ `lg1xx_aco_isel.cpp` `select_nir` walk, the NIR to
//! semantic IR lowering for the VS and FS stages (`RUST_PORT.md` 6.2). The walk
//! is large and lands incrementally from unit 13d. This slice lays the
//! foundation: the register-file bounds and the mask-pair pool base as named
//! constants, and the compilation context [`Isel`] with its virtual temp
//! allocation. The allocation hands out consecutive virtual temp ids, the
//! invariant the register allocator's wide-def aliasing assumes.
//!
//! The instruction walk itself, the constant materialization, the VS vertex
//! fetch, the FS interpolation, the textures, the exports and the control flow
//! are later slices. Until they land, [`select_nir`] stays the unit 13b stub
//! that emits a single `s_endpgm`, so the pipeline and the C bridge remain
//! provable end to end.

use lg1xx_compiler_core::ir::{Instruction, Opcode, Operand, Program, RegClass};
use lg1xx_nir_bindings::generated::nir_shader;

/// The physical register bound. The encoder rejects register numbers of 103 or
/// more, so the 103 registers 0 through 102 are encodable per class. This
/// bounds the fixed hardware-ABI landing spots and the register allocator's
/// simultaneous-live-set gate, not the SSA virtual temp ids. Ported from
/// `lg1xx_aco_isel.cpp` `kMaxRegs` (`:68`).
pub const MAX_REGS: u32 = 103;

/// The virtual temp id cap for the isel's own allocator. The liveness register
/// allocator maps each virtual id to a physical register, so only the
/// simultaneous live set has to fit in [`MAX_REGS`]. Capping the virtual ids at
/// [`MAX_REGS`] rejected shaders whose live set fits easily with a bogus "spill
/// unsupported". Ported from `lg1xx_aco_isel.cpp` `kMaxVirtualRegs` (`:79`).
pub const MAX_VIRTUAL_REGS: u32 = 4096;

/// The base of the even-aligned mask-pair pool. A `v_cmp` result or a
/// `v_cndmask` mask is a 64-bit SGPR pair, so its base must be even, and the
/// linear-scan allocator searches only for the first free run and does not
/// align pair bases. The isel materializes every mask pair from this pool at a
/// fixed even base. The hardware-ABI fixed registers are the sampler and image
/// SRDs `s0` through `s15`, the exec save `s4:5` and `s16`, the descriptor
/// pointer `s6:7`, the interp param `s9`, the VS uniform `s8:9` and the vertex
/// offset `s10`. The mask-pair registers begin at `s18`, an even base, so that
/// is the pool base. Ported from `lg1xx_aco_isel.cpp` `kMaskPairPoolBase`
/// (`:92`).
pub const MASK_PAIR_POOL_BASE: u32 = 18;

/// The isel compilation context. This slice carries the virtual temp allocation
/// state. The program being built and the per-shader state (the shader stage,
/// the texture and interpolation state, the deferred compares) land with the
/// instruction walk.
#[derive(Debug)]
#[expect(
    clippy::struct_field_names,
    reason = "the field names mirror the C++ Isel allocation members (lg1xx_aco_isel.cpp:216, :217, :222), and the shared next_ prefix marks each counter as the next id or base to hand out in its register file"
)]
pub struct Isel {
    /// The next virtual VGPR temp id to hand out.
    next_vgpr: u32,
    /// The next virtual SGPR temp id to hand out.
    next_sgpr: u32,
    /// The next even SGPR pair base in the mask-pair pool.
    next_mask_pair: u32,
}

impl Default for Isel {
    fn default() -> Self {
        Self {
            next_vgpr: 0,
            next_sgpr: 0,
            next_mask_pair: MASK_PAIR_POOL_BASE,
        }
    }
}

impl Isel {
    /// Hand out the next virtual VGPR temp id, or `None` when the virtual id
    /// space is exhausted, a case where the C++ prints "spill unsupported" to
    /// stderr and returns false. Ported from `lg1xx_aco_isel.cpp` `alloc_vgpr`
    /// (`:305`).
    #[must_use]
    pub fn alloc_vgpr(&mut self) -> Option<u32> {
        if self.next_vgpr >= MAX_VIRTUAL_REGS {
            return None;
        }
        let id = self.next_vgpr;
        self.next_vgpr += 1;
        Some(id)
    }

    /// Hand out the next virtual SGPR temp id, or `None` when the virtual id
    /// space is exhausted, a case where the C++ prints "spill unsupported" to
    /// stderr and returns false. Ported from `lg1xx_aco_isel.cpp` `alloc_sgpr`
    /// (`:315`).
    #[must_use]
    pub fn alloc_sgpr(&mut self) -> Option<u32> {
        if self.next_sgpr >= MAX_VIRTUAL_REGS {
            return None;
        }
        let id = self.next_sgpr;
        self.next_sgpr += 1;
        Some(id)
    }

    /// Hand out the next fixed even SGPR pair for a lane mask, or `None` when
    /// the pool would exceed the encodable register bound. The register
    /// allocator pre-colours both lanes of a `v_cmp` result, so no SSA temp can
    /// alias them and the pair base stays even by construction, independent of
    /// the allocator's unaligned free-run search. Ported from
    /// `lg1xx_aco_isel.cpp` `alloc_mask_pair` (`:330`).
    #[must_use]
    pub fn alloc_mask_pair(&mut self) -> Option<Operand> {
        if self.next_mask_pair + 1 >= MAX_REGS {
            return None;
        }
        let pair = Operand::Fixed {
            phys: self.next_mask_pair,
            class: RegClass::Sgpr,
        };
        self.next_mask_pair += 2;
        Some(pair)
    }
}

/// Select a NIR shader into the semantic IR.
///
/// The stub ignores both the shader and the vertex-fetch formats and emits a
/// one-block program holding a single `s_endpgm`. It always succeeds. The
/// `attr_src_formats` argument is the VS vertex-fetch format array the real
/// isel reads. The stub does not.
///
/// Returns `None` when selection fails, the C++ `select_nir` false return.
/// The stub never returns `None`.
#[must_use]
pub fn select_nir(_nir: &nir_shader, _attr_src_formats: &[u32]) -> Option<Program> {
    let mut prog = Program::default();
    let _ = prog.add_block();
    prog.blocks[0].instructions.push(Instruction {
        opcode: Opcode::SEndpgm,
        ..Instruction::new()
    });
    Some(prog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lg1xx_nir_bindings::generated::nir_shader;

    #[test]
    fn alloc_vgpr_hands_out_consecutive_ids() {
        let mut ctx = Isel::default();
        assert_eq!(ctx.alloc_vgpr(), Some(0));
        assert_eq!(ctx.alloc_vgpr(), Some(1));
        assert_eq!(ctx.alloc_vgpr(), Some(2));
        assert_eq!(ctx.next_vgpr, 3);
    }

    #[test]
    fn alloc_sgpr_hands_out_consecutive_ids() {
        let mut ctx = Isel::default();
        assert_eq!(ctx.alloc_sgpr(), Some(0));
        assert_eq!(ctx.alloc_sgpr(), Some(1));
        assert_eq!(ctx.next_sgpr, 2);
    }

    #[test]
    fn alloc_vgpr_and_sgpr_count_independently() {
        let mut ctx = Isel::default();
        assert_eq!(ctx.alloc_vgpr(), Some(0));
        assert_eq!(ctx.alloc_vgpr(), Some(1));
        assert_eq!(ctx.alloc_sgpr(), Some(0));
        assert_eq!(ctx.next_vgpr, 2);
        assert_eq!(ctx.next_sgpr, 1);
    }

    #[test]
    fn alloc_vgpr_stops_at_the_virtual_cap() {
        let mut ctx = Isel {
            next_vgpr: MAX_VIRTUAL_REGS - 1,
            ..Default::default()
        };
        assert_eq!(ctx.alloc_vgpr(), Some(MAX_VIRTUAL_REGS - 1));
        assert_eq!(ctx.alloc_vgpr(), None);
    }

    #[test]
    fn alloc_sgpr_stops_at_the_virtual_cap() {
        let mut ctx = Isel {
            next_sgpr: MAX_VIRTUAL_REGS - 1,
            ..Default::default()
        };
        assert_eq!(ctx.alloc_sgpr(), Some(MAX_VIRTUAL_REGS - 1));
        assert_eq!(ctx.alloc_sgpr(), None);
    }

    #[test]
    fn alloc_mask_pair_starts_at_the_pool_base_on_even_bases() {
        let mut ctx = Isel::default();
        assert_eq!(
            ctx.alloc_mask_pair(),
            Some(Operand::Fixed {
                phys: MASK_PAIR_POOL_BASE,
                class: RegClass::Sgpr
            })
        );
        assert_eq!(
            ctx.alloc_mask_pair(),
            Some(Operand::Fixed {
                phys: MASK_PAIR_POOL_BASE + 2,
                class: RegClass::Sgpr
            })
        );
    }

    #[test]
    fn alloc_mask_pair_hands_out_the_highest_encodable_base() {
        // A pair at 101 uses 101 and 102, both encodable, so it is handed out.
        let mut ctx = Isel {
            next_mask_pair: MAX_REGS - 2,
            ..Default::default()
        };
        assert_eq!(
            ctx.alloc_mask_pair(),
            Some(Operand::Fixed {
                phys: MAX_REGS - 2,
                class: RegClass::Sgpr
            })
        );
    }

    #[test]
    fn alloc_mask_pair_refuses_a_base_above_the_bound() {
        // A pair at 102 would use 102 and 103, and 103 is not encodable.
        let mut ctx = Isel {
            next_mask_pair: MAX_REGS - 1,
            ..Default::default()
        };
        assert_eq!(ctx.alloc_mask_pair(), None);
    }

    #[test]
    fn select_nir_stub_emits_one_s_endpgm() {
        let nir = nir_shader::default();
        let prog = select_nir(&nir, &[]).expect("the stub always selects");
        assert_eq!(prog.blocks.len(), 1);
        assert_eq!(prog.blocks[0].instructions.len(), 1);
        assert_eq!(prog.blocks[0].instructions[0].opcode, Opcode::SEndpgm);
    }

    #[test]
    fn the_isel_constants_match_the_cpp_values() {
        // Literal pins against the C++ constants (lg1xx_aco_isel.cpp:68, :79,
        // :92), like max_temp_id_matches_the_cpp_ceiling in ir.rs. They are
        // literal pins, so they do not catch a C++-side change. MAX_REGS uses
        // 0x67 to match the encoder bound and the ra.rs register pin.
        assert_eq!(MAX_REGS, 0x67);
        assert_eq!(MAX_VIRTUAL_REGS, 4096);
        assert_eq!(MASK_PAIR_POOL_BASE, 18);
        assert_eq!(MASK_PAIR_POOL_BASE % 2, 0);
    }
}
