//! LG110 NIR instruction selection and the NIR compile pipeline.
//!
//! This crate lowers a Mesa `nir_shader` to the `lg1xx-compiler-core`
//! semantic IR and runs it through the scheduler, the liveness register
//! allocator and the assembler. It is the NIR-dependent half of the compiler.
//! The semantic IR, the scheduler, the register allocator and the assembler
//! live in `lg1xx-compiler-core` and carry no NIR dependency.
//!
//! The C NIR surface is named only in the `lg1xx-nir-bindings` crate, a
//! generated-bindings crate that does not inherit the strict workspace lints.
//! Everything hand written here stays on those lints like the rest of the
//! hand-written crates.
//!
//! The instruction selection walk skeleton is in place (`isel::select_nir`):
//! it runs the entry checks, the control-flow walk and the `s_endpgm`
//! terminator, accepts the VS vertex fetch and the FS barycentric
//! interpolation, and rejects every instruction the dispatch does not accept
//! with an [`isel::Select`] reason until the remaining bodies land
//! (`RUST_PORT.md` 6.2, unit 13d). The `extern "C"` bridge
//! `pipeline::lg1xx_aco_compile_nir` is the entry the Gallium driver calls.
//!
//! `config` encodes the `.LoongGPU.config` state words from the RA peaks. Its
//! module docs record the `lg1xx_nir_prepare` boundary.

pub mod config;
pub(crate) mod divergence;
pub mod isel;
mod nir;
pub mod pipeline;
#[cfg(test)]
mod testutil;
