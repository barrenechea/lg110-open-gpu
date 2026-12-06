//! The scheduler: keep the identity order, fuse `v_mul_f32` + `v_add_f32` into
//! `v_mad_f32`, and reject a program that reads a temp before its definition.

use alloc::collections::BTreeMap;

use crate::ir::{Block, Opcode, Operand, Program, RegClass};

/// A temp the program defines exactly once, read before that definition in the
/// same block. Carries the offending temp so a caller can report it. This is
/// the `no_std` counterpart of the C++ `schedule` stderr diagnostic, which has
/// no `no_std` sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TempUseBeforeDef {
    /// The register file of the offending temp.
    pub class: RegClass,
    /// The temp id of the offending temp.
    pub id: u32,
}

/// The scheduler's map key, the `(register file, temp id)` pair the C++ keys its
/// two lookup tables by.
type TempKey = (RegClass, u32);

/// The `(register file, temp id)` of a `Temp` operand, or `None` for any other
/// kind. The scheduler only ever keys by a `Temp`.
fn temp_key(op: Operand) -> Option<TempKey> {
    match op {
        Operand::Temp { id, class } => Some((class, id)),
        Operand::None
        | Operand::ImmI32(_)
        | Operand::ImmF32(_)
        | Operand::Special(_)
        | Operand::Fixed { .. } => None,
    }
}

/// Fuse `v_add_f32 A, M, c`, where `M` is a single-use `v_mul_f32 a, b`, into
/// `v_mad_f32 A, a, b, c` and drop the mul, looping to a fixpoint. The add's
/// destination `A` is kept as the mad's destination and `c` stays an input, so the
/// IR stays SSA and needs no rename. The mul result must be single-use, and the
/// use count is scoped to this block, matching the C++, which assumes single-block
/// programs.
fn fuse_mul_add(block: &mut Block) {
    let mut progress = true;
    while progress {
        progress = false;
        let len = block.instructions.len();
        for i in 0..len {
            if progress {
                break;
            }
            if block.instructions[i].opcode != Opcode::VAddF32 {
                continue;
            }
            for s in 0..2usize {
                if progress {
                    break;
                }
                let Some(mo_key) = temp_key(block.instructions[i].src[s]) else {
                    continue;
                };
                let Some(mul_i) = (0..i).find(|&k| {
                    block.instructions[k].opcode == Opcode::VMulF32
                        && temp_key(block.instructions[k].dst) == Some(mo_key)
                }) else {
                    continue;
                };
                // The mul result must be single-use, so folding it away drops no
                // other reader.
                let mul_uses = block
                    .instructions
                    .iter()
                    .map(|x| {
                        x.src
                            .iter()
                            .filter(|&&so| temp_key(so) == Some(mo_key))
                            .count()
                    })
                    .sum::<usize>();
                if mul_uses != 1 {
                    continue;
                }
                let a = block.instructions[mul_i].src[0];
                let b = block.instructions[mul_i].src[1];
                // `src[s]` is the mul, so the add's other source is the carry-in.
                let c = block.instructions[i].src[1 - s];
                block.instructions[i].opcode = Opcode::VMadF32;
                block.instructions[i].src[0] = a;
                block.instructions[i].src[1] = b;
                block.instructions[i].src[2] = c;
                block.instructions[i].src[3] = Operand::None;
                block.instructions.remove(mul_i);
                progress = true;
            }
        }
    }
}

/// Keep the identity order and check it is def-before-use. Fuses mul+add into mad
/// first, then rejects a temp read before its first definition. The check runs on
/// the fused program, so a use-before-def that fusion moves past a definition is
/// not reported. A temp defined more than once across the program is legal. It is
/// loop-carried, and its early read takes the previous iteration's value. A temp
/// never defined in the block is also legal. It is a driver input.
///
/// # Errors
///
/// Returns `Err(TempUseBeforeDef)` naming the offending temp on the first
/// use-before-def.
pub fn schedule(prog: &mut Program) -> Result<(), TempUseBeforeDef> {
    for block in &mut prog.blocks {
        fuse_mul_add(block);
    }

    // A temp defined more than once across the program is loop-carried, and its
    // use-before-def is a live-in, so the check skips it.
    let mut global_def_count: BTreeMap<TempKey, usize> = BTreeMap::new();
    for block in &prog.blocks {
        for ins in &block.instructions {
            if let Some(key) = temp_key(ins.dst) {
                *global_def_count.entry(key).or_insert(0) += 1;
            }
        }
    }

    for block in &prog.blocks {
        // The first defining instruction index per temp. A temp never defined in
        // this block is a driver input and may be used anywhere.
        let mut first_def: BTreeMap<TempKey, usize> = BTreeMap::new();
        for (i, ins) in block.instructions.iter().enumerate() {
            if let Some(key) = temp_key(ins.dst) {
                first_def.entry(key).or_insert(i);
            }
        }

        for (i, ins) in block.instructions.iter().enumerate() {
            for &src in &ins.src {
                let Some(key) = temp_key(src) else {
                    continue;
                };
                if global_def_count.get(&key).copied().unwrap_or(0) > 1 {
                    continue;
                }
                if let Some(&def_i) = first_def.get(&key) {
                    if def_i > i {
                        return Err(TempUseBeforeDef {
                            class: key.0,
                            id: key.1,
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Instruction;

    fn temp(id: u32, class: RegClass) -> Operand {
        Operand::Temp { id, class }
    }

    fn ins(opcode: Opcode, src: [Operand; 4], dst: Operand) -> Instruction {
        Instruction {
            opcode,
            src,
            dst,
            aux: [0; 4],
        }
    }

    #[test]
    fn schedule_fuses_a_single_use_mul_add_into_mad() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VMulF32,
            [
                temp(0, RegClass::Vgpr),
                temp(1, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(2, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(2, RegClass::Vgpr),
                temp(3, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(4, RegClass::Vgpr),
        ));
        assert_eq!(schedule(&mut prog), Ok(()));
        assert_eq!(prog.blocks[b].instructions.len(), 1);
        let fused = &prog.blocks[b].instructions[0];
        assert_eq!(fused.opcode, Opcode::VMadF32);
        assert_eq!(fused.src[0], temp(0, RegClass::Vgpr));
        assert_eq!(fused.src[1], temp(1, RegClass::Vgpr));
        assert_eq!(fused.src[2], temp(3, RegClass::Vgpr));
        assert_eq!(fused.src[3], Operand::None);
        assert_eq!(fused.dst, temp(4, RegClass::Vgpr));
    }

    #[test]
    fn schedule_keeps_the_carry_in_when_the_mul_is_src_one() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VMulF32,
            [
                temp(0, RegClass::Vgpr),
                temp(1, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(2, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(3, RegClass::Vgpr),
                temp(2, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(4, RegClass::Vgpr),
        ));
        assert_eq!(schedule(&mut prog), Ok(()));
        assert_eq!(prog.blocks[b].instructions.len(), 1);
        let fused = &prog.blocks[b].instructions[0];
        assert_eq!(fused.opcode, Opcode::VMadF32);
        // The mul is src[1] here, so the carry-in is src[0] and lands in src[2].
        assert_eq!(fused.src[2], temp(3, RegClass::Vgpr));
    }

    #[test]
    fn schedule_does_not_fuse_a_mul_with_more_than_one_use() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VMulF32,
            [
                temp(0, RegClass::Vgpr),
                temp(1, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(2, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(2, RegClass::Vgpr),
                temp(3, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(4, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(2, RegClass::Vgpr),
                temp(5, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(6, RegClass::Vgpr),
        ));
        assert_eq!(schedule(&mut prog), Ok(()));
        // The mul has two readers, so it is not folded away.
        assert_eq!(prog.blocks[b].instructions.len(), 3);
        assert_eq!(prog.blocks[b].instructions[0].opcode, Opcode::VMulF32);
    }

    #[test]
    fn schedule_fuses_every_mul_add_pair_across_fixpoint_passes() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VMulF32,
            [
                temp(0, RegClass::Vgpr),
                temp(1, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(2, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(2, RegClass::Vgpr),
                temp(3, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(4, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VMulF32,
            [
                temp(5, RegClass::Vgpr),
                temp(6, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(7, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(7, RegClass::Vgpr),
                temp(8, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(9, RegClass::Vgpr),
        ));
        assert_eq!(schedule(&mut prog), Ok(()));
        // Each pass fuses one pair, so both pairs end up as mads.
        assert_eq!(prog.blocks[b].instructions.len(), 2);
        assert!(
            prog.blocks[b]
                .instructions
                .iter()
                .all(|i| i.opcode == Opcode::VMadF32)
        );
    }

    #[test]
    fn schedule_rejects_a_temp_used_before_its_definition() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(7, RegClass::Vgpr),
                temp(1, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(4, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(2, RegClass::Vgpr),
                temp(3, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(7, RegClass::Vgpr),
        ));
        assert_eq!(
            schedule(&mut prog),
            Err(TempUseBeforeDef {
                class: RegClass::Vgpr,
                id: 7
            })
        );
    }

    #[test]
    fn schedule_accepts_a_temp_never_defined() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(9, RegClass::Vgpr),
                temp(1, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(4, RegClass::Vgpr),
        ));
        assert_eq!(schedule(&mut prog), Ok(()));
    }

    #[test]
    fn schedule_accepts_an_in_place_read_and_write_of_the_same_temp() {
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(5, RegClass::Vgpr),
                temp(1, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(5, RegClass::Vgpr),
        ));
        assert_eq!(schedule(&mut prog), Ok(()));
    }

    #[test]
    fn schedule_accepts_a_loop_carried_temp_used_before_its_block_def() {
        let mut prog = Program::default();
        let b0 = prog.add_block();
        let b1 = prog.add_block();
        // Preheader writes v5.
        prog.blocks[b0].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(10, RegClass::Vgpr),
                temp(11, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(5, RegClass::Vgpr),
        ));
        // Loop body reads v5 before the latch writes it again.
        prog.blocks[b1].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(5, RegClass::Vgpr),
                temp(12, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(6, RegClass::Vgpr),
        ));
        prog.blocks[b1].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(13, RegClass::Vgpr),
                temp(14, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(5, RegClass::Vgpr),
        ));
        // v5 is defined twice across the program, so it is loop-carried and the
        // read-before-def in block 1 is a live-in from the previous iteration.
        assert_eq!(schedule(&mut prog), Ok(()));
    }

    #[test]
    fn schedule_keys_a_temp_by_register_file_and_id() {
        // The scheduler keys temps by (register file, id), so an SGPR temp and a
        // VGPR temp with the same id are distinct. It reads only Temp operands,
        // so the opcode need not match the operand's usual register file.
        let mut prog = Program::default();
        let b = prog.add_block();
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(1, RegClass::Vgpr),
                temp(2, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(3, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(3, RegClass::Sgpr),
                temp(4, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(5, RegClass::Vgpr),
        ));
        prog.blocks[b].instructions.push(ins(
            Opcode::VAddF32,
            [
                temp(6, RegClass::Vgpr),
                temp(7, RegClass::Vgpr),
                Operand::None,
                Operand::None,
            ],
            temp(3, RegClass::Sgpr),
        ));
        assert_eq!(
            schedule(&mut prog),
            Err(TempUseBeforeDef {
                class: RegClass::Sgpr,
                id: 3
            })
        );
    }
}
