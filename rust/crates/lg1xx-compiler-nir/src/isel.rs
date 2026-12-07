//! NIR to semantic IR instruction selection.
//!
//! This is the stub instruction selection for unit 13b. It stands in for the
//! real `select_nir`, the C++ `lg1xx_aco_isel.cpp` walk described in
//! `RUST_PORT.md` 6.2, so the pipeline and the C bridge can be proved end to
//! end. The real walk maps `load_const`, `store_output`,
//! `load_interpolated_input`, `load_input`, `load_vertex_id`, ALU, texture and
//! export instructions onto semantic opcodes. Until it lands, this stub emits
//! a single `s_endpgm`, which is what every compiled shader ends with anyway.

use lg1xx_compiler_core::ir::{Instruction, Opcode, Program};
use lg1xx_nir_bindings::generated::nir_shader;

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
    fn select_nir_stub_emits_one_s_endpgm() {
        let nir = nir_shader::default();
        let prog = select_nir(&nir, &[]).expect("the stub always selects");
        assert_eq!(prog.blocks.len(), 1);
        assert_eq!(prog.blocks[0].instructions.len(), 1);
        assert_eq!(prog.blocks[0].instructions[0].opcode, Opcode::SEndpgm);
    }
}
