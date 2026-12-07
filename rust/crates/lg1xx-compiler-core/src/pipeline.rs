//! The pipeline glue: the non-NIR end-to-end compile, the last piece of the
//! compiler core. This is the LG110 pipeline, ported from the C++
//! `lg1xx_aco_pipeline.cpp`, the reference it is diffed against for parity.
//!
//! The C++ `compile_program` chains four stages: `select_program` (the isel M2a
//! validating pass-through), `schedule`, `allocate_registers` (the identity
//! allocator), and `assemble`. Instruction selection itself lives in
//! `lg1xx-compiler-nir` (the NIR path, a later phase), so this crate cannot call
//! the C++ `select_program`. The pipeline performs the same validate-and-copy
//! itself: it validates the input and clones it to a working copy, so the
//! caller's `Program` is never scheduled, matching the C++ where `select_program`
//! copies the input into `selected` and leaves the original untouched.
//!
//! The identity allocator is deliberate. The C++ `compile_program` is the M2a
//! standalone scaffold and calls `allocate_registers` (temp N maps to phys N),
//! not the production liveness allocator. The liveness path is `compile_nir`,
//! the NIR pipeline, which is not ported here.
//!
//! The C++ returns `bool` and reports failures on stderr. This crate is `no_std`
//! with no stderr sink, so `compile_program` returns a [`Result`] whose error
//! names the failing stage, the unit 9/10/11 precedent.
//!
//! Deferred, recorded as watch items. The C++ `compile_nir`, the `extern "C"`
//! `lg1xx_aco_compile_nir` bridge and the `LG1XX_DUMP_IR` dump helpers
//! (`dump_program`, `dump_operand`, `opcode_name`) need the NIR instruction
//! selection and a stderr sink, so they are not ported here. They belong to the
//! `lg1xx-compiler-nir` phase.

use alloc::vec::Vec;

use crate::asm::{AsmError, assemble};
use crate::ir::{Program, validate};
use crate::ra::{AllocResult, RaError, allocate_registers};
use crate::sched::{TempUseBeforeDef, schedule};

/// The pipeline failed. Each variant names one of the C++ `compile_program`
/// false returns, so a caller can tell which stage went wrong without a stderr
/// channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileError {
    /// The input `Program` failed the structural validation, the C++
    /// `select_program` false return.
    InvalidProgram,
    /// The scheduler rejected a temp read before its first definition.
    Sched(TempUseBeforeDef),
    /// Register allocation failed, a class peak exceeded the ISA register bound.
    Ra(RaError),
    /// Assembly failed.
    Asm(AsmError),
}

/// Compile a semantic [`Program`] to `LG1xx` machine dwords: validate, schedule,
/// allocate (identity) and assemble, appending the words to `out`. The caller's
/// `Program` is not modified. Returns the register allocation on success.
///
/// # Errors
///
/// A [`CompileError`] naming the failing stage: the validation, the scheduler,
/// the register allocator or the assembler.
pub fn compile_program(prog: &Program, out: &mut Vec<u32>) -> Result<AllocResult, CompileError> {
    if !validate(prog) {
        return Err(CompileError::InvalidProgram);
    }
    let mut selected = prog.clone();
    schedule(&mut selected).map_err(CompileError::Sched)?;
    let alloc = allocate_registers(&selected).map_err(CompileError::Ra)?;
    assemble(&selected, &alloc, out).map_err(CompileError::Asm)?;
    Ok(alloc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Instruction, Opcode, Operand, RegClass};

    /// A single-block program with one `v_mov_b32`: dst is VGPR temp 0, the
    /// source is VGPR temp 1. Under the identity allocator temp 0 maps to v0 and
    /// temp 1 to v1.
    fn vmov_program() -> Program {
        let mut prog = Program::default();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::VMovB32,
            dst: Operand::Temp {
                id: 0,
                class: RegClass::Vgpr,
            },
            src: [
                Operand::Temp {
                    id: 1,
                    class: RegClass::Vgpr,
                },
                Operand::None,
                Operand::None,
                Operand::None,
            ],
            ..Instruction::new()
        });
        prog
    }

    #[test]
    fn compile_program_composes_the_stages() {
        let prog = vmov_program();
        let mut out = Vec::new();
        let alloc = compile_program(&prog, &mut out).expect("compile");
        // The identity allocator widens the VGPR peak by each temp's width, so
        // temps 0 and 1 give a peak of 2.
        assert_eq!(alloc.num_vgprs, 2);
        // The v_mov_b32 is a VOP1 instruction with register operands, so it is
        // one word, and a Fallthrough terminator adds none.
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn compile_program_rejects_an_empty_program() {
        let prog = Program::default();
        let mut out = Vec::new();
        assert_eq!(
            compile_program(&prog, &mut out),
            Err(CompileError::InvalidProgram)
        );
    }

    #[test]
    fn compile_program_reports_a_use_before_def() {
        // The first instruction reads temp 5, the second defines it, so temp 5 is
        // read before its single definition and the scheduler rejects it.
        let mut prog = Program::default();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::VMovB32,
            dst: Operand::Temp {
                id: 0,
                class: RegClass::Vgpr,
            },
            src: [
                Operand::Temp {
                    id: 5,
                    class: RegClass::Vgpr,
                },
                Operand::None,
                Operand::None,
                Operand::None,
            ],
            ..Instruction::new()
        });
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::VMovB32,
            dst: Operand::Temp {
                id: 5,
                class: RegClass::Vgpr,
            },
            src: [
                Operand::Temp {
                    id: 0,
                    class: RegClass::Vgpr,
                },
                Operand::None,
                Operand::None,
                Operand::None,
            ],
            ..Instruction::new()
        });
        let mut out = Vec::new();
        assert_eq!(
            compile_program(&prog, &mut out),
            Err(CompileError::Sched(TempUseBeforeDef {
                class: RegClass::Vgpr,
                id: 5
            }))
        );
    }

    #[test]
    fn compile_program_reports_a_register_overflow() {
        // A single VGPR destination at temp id 200. The identity allocator maps
        // it to physical 200, a peak of 201, above the 103-register bound, so the
        // register allocator rejects it before assembly runs.
        let mut prog = Program::default();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::VMovB32,
            dst: Operand::Temp {
                id: 200,
                class: RegClass::Vgpr,
            },
            src: [Operand::None, Operand::None, Operand::None, Operand::None],
            ..Instruction::new()
        });
        let mut out = Vec::new();
        assert_eq!(
            compile_program(&prog, &mut out),
            Err(CompileError::Ra(RaError {
                class: RegClass::Vgpr,
                peak: 201,
                live_at_peak: Vec::new(),
            }))
        );
    }

    #[test]
    fn compile_program_uses_the_identity_allocator() {
        // Two VGPR destinations, temp 0 and temp 5. The identity allocator maps
        // each temp id to the same physical register number.
        let mut prog = Program::default();
        let _ = prog.add_block();
        for id in [0u32, 5] {
            prog.blocks[0].instructions.push(Instruction {
                opcode: Opcode::VMovB32,
                dst: Operand::Temp {
                    id,
                    class: RegClass::Vgpr,
                },
                src: [
                    Operand::Temp {
                        id: id + 1,
                        class: RegClass::Vgpr,
                    },
                    Operand::None,
                    Operand::None,
                    Operand::None,
                ],
                ..Instruction::new()
            });
        }
        let mut out = Vec::new();
        let alloc = compile_program(&prog, &mut out).expect("compile");
        assert_eq!(alloc.vgpr[0], 0);
        assert_eq!(alloc.vgpr[5], 5);
    }

    #[test]
    fn compile_program_reports_an_assembly_failure() {
        // A VCmp with condition code aux[0] = 0, outside the encoder's 1..14
        // range. Validate, the scheduler and the identity allocator all accept the
        // program, so it reaches the assembler, which rejects the condition code,
        // and the pipeline surfaces that as CompileError::Asm.
        let mut prog = Program::default();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::VCmp,
            dst: Operand::Temp {
                id: 0,
                class: RegClass::Vgpr,
            },
            src: [
                Operand::ImmI32(1),
                Operand::ImmI32(2),
                Operand::None,
                Operand::None,
            ],
            aux: [0, 0, 0, 0],
        });
        let mut out = Vec::new();
        assert_eq!(
            compile_program(&prog, &mut out),
            Err(CompileError::Asm(AsmError::BadVopcCond(0)))
        );
    }

    #[test]
    fn compile_program_appends_to_the_output_buffer() {
        // The C++ assemble does not clear the output buffer. It appends, and
        // compile_program passes the caller's Vec straight through, so a prior
        // dword survives and the compiled word lands after it.
        let prog = vmov_program();
        let mut out = Vec::new();
        out.push(0xDEAD_BEEF);
        let _alloc = compile_program(&prog, &mut out).expect("compile");
        assert_eq!(out[0], 0xDEAD_BEEF);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn compile_program_assembles_the_scheduled_program() {
        // A single-use v_mul_f32 feeding a v_add_f32 is the one shape the
        // scheduler rewrites, folding the pair into one v_mad_f32 and dropping
        // the mul. The pipeline assembles the scheduled clone, so the fused pair
        // compiles to that one mad, a two-word VOP3 instruction. A pipeline that
        // assembled the unscheduled input, or skipped the scheduler, would emit
        // the mul and the add as two instructions, four words.
        let mut prog = Program::default();
        let _ = prog.add_block();
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::VMulF32,
            dst: Operand::Temp {
                id: 2,
                class: RegClass::Vgpr,
            },
            src: [
                Operand::Temp {
                    id: 0,
                    class: RegClass::Vgpr,
                },
                Operand::Temp {
                    id: 1,
                    class: RegClass::Vgpr,
                },
                Operand::None,
                Operand::None,
            ],
            ..Instruction::new()
        });
        prog.blocks[0].instructions.push(Instruction {
            opcode: Opcode::VAddF32,
            dst: Operand::Temp {
                id: 4,
                class: RegClass::Vgpr,
            },
            src: [
                Operand::Temp {
                    id: 2,
                    class: RegClass::Vgpr,
                },
                Operand::Temp {
                    id: 3,
                    class: RegClass::Vgpr,
                },
                Operand::None,
                Operand::None,
            ],
            ..Instruction::new()
        });
        let mut out = Vec::new();
        let _alloc = compile_program(&prog, &mut out).expect("compile");
        assert_eq!(out.len(), 2);
    }
}
