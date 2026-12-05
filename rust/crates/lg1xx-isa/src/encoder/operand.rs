//! Typed operands and the shared resolution logic behind the `LG1xx` family encoders.
//!
//! The C encoder (`lg1xx_encoder.c`) takes each source as an `lg1xx_operand`
//! (a kind plus a union of a register-name `const char *`, an `int32_t` or a
//! `float`) and each destination as a `const char *`, then resolves names and
//! immediates into 8-bit fields inside every family function. This module carries
//! the same information typed: a register is a [`Reg`], a source is an [`Operand`],
//! and the field resolution mirrors the C `parse_reg` and `resolve_operand` rules.

/// A physical register. The SGPR and VGPR namespaces are separate and the special
/// scalar registers are GCN-verbatim, which is the set the C `parse_reg` accepts.
/// The C `parse_reg` also takes group spellings like `s[4:7]` and reduces them to
/// the base number, so the typed model carries that as an `Sgpr` or `Vgpr` of the
/// number and needs no separate group variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reg {
    /// A scalar General Purpose Register, encoded as its number below 0x67.
    Sgpr(u8),
    /// A vector General Purpose Register, encoded as its number below 0x67.
    Vgpr(u8),
    /// One of the special scalar registers.
    Special(SpecialReg),
}

/// The special scalar registers, with the GCN-verbatim names the C `parse_reg`
/// recognises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialReg {
    /// `m0`, the mask register, field 0x7C.
    M0,
    /// `vcc`, the vector condition flags, field 0x6A.
    Vcc,
    /// `exec`, the executable mask, field 0x7E.
    Exec,
    /// `scc`, the scalar condition flags, field 0xFD.
    Scc,
}

/// A source operand, mirroring the C `lg1xx_operand` kinds: an unused slot, a
/// register, an integer immediate or a float immediate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Operand {
    /// An unused source slot: field 0, no literal, not a VGPR.
    None,
    /// A register operand.
    Reg(Reg),
    /// An integer immediate, inline when small and a trailing literal otherwise.
    Imm(i32),
    /// A float immediate, one of eight specials or a trailing literal otherwise.
    FImm(f32),
}

/// The words one instruction family encoded to, in order. `count` is the number of
/// valid leading entries in `buf`. The hard ceiling is three words (a two-source
/// family plus two trailing literals). The in-tree invariant GOV-0053 (6) caps
/// literals at one, so two is the realistic ceiling, and the array keeps one slot
/// of headroom. The fields are crate-visible so the family encoders build an `Inst`
/// directly with the count they computed, with no fallible constructor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inst {
    pub(crate) buf: [u32; 4],
    pub(crate) count: usize,
}

impl Inst {
    /// The encoded words, in order.
    #[must_use]
    pub fn words(&self) -> &[u32] {
        &self.buf[..self.count]
    }

    /// The number of encoded words.
    #[must_use]
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether nothing was encoded. No family emits zero words, so this pairs
    /// with [`Inst::len`].
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// Why a family encode failed. Each variant is one of the C encoder's `-1` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncError {
    /// A register was outside the encodable range. The C `parse_reg` rejects
    /// numbers at or above 0x67 and names it does not recognise. The typed model
    /// makes the unknown-name case unrepresentable, so this is the number bound.
    BadRegister,
    /// A family that forbids 32-bit literals (VOP3, VOPC) was given one.
    LiteralNotAllowed,
    /// MTBUF was called while disabled.
    MtbufDisabled,
    /// DS was given neither a vdst nor a data register.
    DsOperandMissing,
    /// MUBUF or MTBUF was given a non-register vaddr, which must be a VGPR index.
    VaddrNotRegister,
}

/// A resolved source operand: the 8-bit field plus an optional trailing 32-bit
/// literal. This is the C `resolve_operand` output triple (`field`, `literal`,
/// `has_literal`) with the literal as an `Option`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub(crate) field: u8,
    pub(crate) literal: Option<u32>,
}

/// The 8-bit operand field a register encodes to. Mirrors the C `parse_reg`: the
/// register number must be below 0x67 and the specials are GCN-verbatim. Returns
/// `None` for a number at or above 0x67, which `parse_reg` rejects. The `& 0x7F`
/// the C code applies is a no-op below 0x67, so the field is the number itself.
pub(crate) fn reg_field(reg: Reg) -> Option<u8> {
    match reg {
        Reg::Sgpr(n) | Reg::Vgpr(n) => (n < 0x67).then_some(n),
        Reg::Special(SpecialReg::M0) => Some(0x7C),
        Reg::Special(SpecialReg::Vcc) => Some(0x6A),
        Reg::Special(SpecialReg::Exec) => Some(0x7E),
        Reg::Special(SpecialReg::Scc) => Some(0xFD),
    }
}

/// Whether an operand counts as a VGPR for the "src0 is VGPR" prefix bit. Mirrors
/// the C `operand_is_vgpr`, which tests whether the register name starts with `v`.
/// That makes both VGPR registers and the vcc special count, and nothing else, so
/// vcc is included here even though it is a scalar, to stay byte-exact with C.
pub(crate) fn operand_is_vgpr(op: Operand) -> bool {
    matches!(
        op,
        Operand::Reg(Reg::Vgpr(_) | Reg::Special(SpecialReg::Vcc))
    )
}

/// Resolve a source operand into its field and optional literal. `None` means the
/// register was unencodable, the C `resolve_operand` returning -1.
pub(crate) fn resolve_operand(op: Operand) -> Option<Resolved> {
    match op {
        Operand::None => Some(Resolved {
            field: 0,
            literal: None,
        }),
        Operand::Reg(r) => Some(Resolved {
            field: reg_field(r)?,
            literal: None,
        }),
        Operand::Imm(v) => resolve_imm(v),
        Operand::FImm(f) => Some(resolve_fimm(f)),
    }
}

/// Resolve an integer immediate: inline 0..64 and -16..-1, otherwise a 0xFF field
/// with a trailing literal. Mirrors the C `resolve_operand` IMM case.
#[expect(
    clippy::as_conversions,
    clippy::cast_sign_loss,
    reason = "the literal is the C (uint32_t)(int32_t) v reinterpretation, a wrapping cast"
)]
fn resolve_imm(v: i32) -> Option<Resolved> {
    if (0..=64).contains(&v) {
        // INFALLIBLE: v is in [0, 64], so u8::try_from always succeeds and
        // 0x80 + v stays in [0x80, 0xC0], inside a u8.
        let field = u8::try_from(v).ok()?.checked_add(0x80)?;
        Some(Resolved {
            field,
            literal: None,
        })
    } else if (-16..=-1).contains(&v) {
        // INFALLIBLE: -v is in [1, 16], so 0xC0 + (-v) stays in [0xC1, 0xD0],
        // inside a u8.
        let field = u8::try_from(-v).ok()?.checked_add(0xC0)?;
        Some(Resolved {
            field,
            literal: None,
        })
    } else {
        Some(Resolved {
            field: 0xFF,
            literal: Some(v as u32),
        })
    }
}

/// Resolve a float immediate: the eight GCN specials map to 0xF0..0xF7, anything
/// else becomes a 0xFF field with the IEEE-754 bit pattern as a trailing literal.
/// Mirrors the C `resolve_operand` FIMM case, whose `memcpy` of the float is the
/// same bit pattern `f32::to_bits` yields.
#[expect(
    clippy::float_cmp,
    reason = "the specials are exact f32 constants, so equality is the intended exact test, \
              matching the C == comparisons"
)]
fn resolve_fimm(v: f32) -> Resolved {
    let field = if v == 0.5 {
        0xF0
    } else if v == -0.5 {
        0xF1
    } else if v == 1.0 {
        0xF2
    } else if v == -1.0 {
        0xF3
    } else if v == 2.0 {
        0xF4
    } else if v == -2.0 {
        0xF5
    } else if v == 4.0 {
        0xF6
    } else if v == -4.0 {
        0xF7
    } else {
        0xFF
    };
    if field == 0xFF {
        Resolved {
            field,
            literal: Some(v.to_bits()),
        }
    } else {
        Resolved {
            field,
            literal: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Operand, Reg, SpecialReg, operand_is_vgpr, reg_field, resolve_operand};

    #[test]
    fn reg_field_accepts_numbers_below_0x67_and_rejects_the_rest() {
        assert_eq!(reg_field(Reg::Vgpr(0)), Some(0));
        assert_eq!(reg_field(Reg::Sgpr(0x66)), Some(0x66));
        assert_eq!(reg_field(Reg::Vgpr(0x67)), None);
        assert_eq!(reg_field(Reg::Sgpr(255)), None);
    }

    #[test]
    fn reg_field_maps_the_specials_gcn_verbatim() {
        assert_eq!(reg_field(Reg::Special(SpecialReg::M0)), Some(0x7C));
        assert_eq!(reg_field(Reg::Special(SpecialReg::Vcc)), Some(0x6A));
        assert_eq!(reg_field(Reg::Special(SpecialReg::Exec)), Some(0x7E));
        assert_eq!(reg_field(Reg::Special(SpecialReg::Scc)), Some(0xFD));
    }

    #[test]
    fn operand_is_vgpr_counts_vgprs_and_vcc_only() {
        assert!(operand_is_vgpr(Operand::Reg(Reg::Vgpr(3))));
        // The C operand_is_vgpr tests the first name byte, so vcc counts as a VGPR.
        assert!(operand_is_vgpr(Operand::Reg(Reg::Special(SpecialReg::Vcc))));
        assert!(!operand_is_vgpr(Operand::Reg(Reg::Sgpr(3))));
        assert!(!operand_is_vgpr(Operand::Reg(Reg::Special(SpecialReg::M0))));
        assert!(!operand_is_vgpr(Operand::None));
        assert!(!operand_is_vgpr(Operand::Imm(1)));
    }

    #[test]
    fn resolve_imm_covers_the_inline_boundaries_and_the_literal_fallback() {
        // 0 and 64 are the inline ends, 65 falls through to a literal.
        assert_eq!(
            resolve_operand(Operand::Imm(0)),
            Some(super::Resolved {
                field: 0x80,
                literal: None
            })
        );
        assert_eq!(
            resolve_operand(Operand::Imm(64)),
            Some(super::Resolved {
                field: 0xC0,
                literal: None
            })
        );
        assert_eq!(
            resolve_operand(Operand::Imm(65)),
            Some(super::Resolved {
                field: 0xFF,
                literal: Some(65)
            })
        );
        // -1 and -16 are the negative inline ends, -17 falls through.
        assert_eq!(
            resolve_operand(Operand::Imm(-1)),
            Some(super::Resolved {
                field: 0xC1,
                literal: None
            })
        );
        assert_eq!(
            resolve_operand(Operand::Imm(-16)),
            Some(super::Resolved {
                field: 0xD0,
                literal: None
            })
        );
        assert_eq!(
            resolve_operand(Operand::Imm(-17)),
            Some(super::Resolved {
                field: 0xFF,
                // -17 wrapped to its u32 bit pattern, the C (uint32_t)(int32_t) cast.
                literal: Some(0xFFFF_FFEFu32)
            })
        );
    }

    #[test]
    fn resolve_fimm_covers_the_eight_specials_and_the_literal_fallback() {
        let cases = [
            (0.5f32, 0xF0u8),
            (-0.5, 0xF1),
            (1.0, 0xF2),
            (-1.0, 0xF3),
            (2.0, 0xF4),
            (-2.0, 0xF5),
            (4.0, 0xF6),
            (-4.0, 0xF7),
        ];
        for (value, field) in cases {
            assert_eq!(
                resolve_operand(Operand::FImm(value)),
                Some(super::Resolved {
                    field,
                    literal: None
                })
            );
        }
        // A non-special float becomes a literal of its bit pattern.
        assert_eq!(
            resolve_operand(Operand::FImm(3.0)),
            Some(super::Resolved {
                field: 0xFF,
                literal: Some(3.0f32.to_bits())
            })
        );
    }

    #[test]
    fn resolve_none_and_reg_operands() {
        assert_eq!(
            resolve_operand(Operand::None),
            Some(super::Resolved {
                field: 0,
                literal: None
            })
        );
        assert_eq!(
            resolve_operand(Operand::Reg(Reg::Vgpr(5))),
            Some(super::Resolved {
                field: 5,
                literal: None
            })
        );
        // An out-of-range register number fails to resolve, the C -1 path.
        assert_eq!(resolve_operand(Operand::Reg(Reg::Vgpr(0x67))), None);
    }
}
