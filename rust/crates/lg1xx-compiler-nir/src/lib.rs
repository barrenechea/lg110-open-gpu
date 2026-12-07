//! LG110 NIR instruction selection.
//!
//! This crate will lower a Mesa `nir_shader` to the `lg1xx-compiler-core`
//! semantic IR. It is the NIR-dependent half of the compiler. The semantic IR,
//! the scheduler, the register allocator and the assembler live in
//! `lg1xx-compiler-core` and carry no NIR dependency.
//!
//! The C NIR surface is named only in the `lg1xx-nir-bindings` crate, a
//! generated-bindings crate that does not inherit the strict workspace lints.
//! Everything hand written here stays on those lints like the rest of the
//! hand-written crates.
//!
//! Unit 13a lands only the dependency and this first read of a shader. The
//! `select_nir` isel, the `compile_nir` pipeline and the C bridge follow in
//! later sub-units.

use lg1xx_nir_bindings::generated::nir_shader;

/// Size of the shader's input variable space, in back-end specific units.
///
/// The first read the isel will make of a NIR shader. It exists in unit 13a to
/// prove the bindings are a usable dependency, compiled on the host and
/// cross-checked for `loongarch64`, before any isel logic lands.
#[must_use]
pub fn num_inputs(sh: &nir_shader) -> u32 {
    sh.num_inputs
}
