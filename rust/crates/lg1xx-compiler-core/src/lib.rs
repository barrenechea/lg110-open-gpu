//! The LG110 compiler core: the semantic SSA IR, the scheduler, register
//! allocation, the assembler and the non-NIR pipeline that ties them together.
//! This crate has no NIR dependency. The NIR instruction selection will live in
//! `lg1xx-compiler-nir`.
//!
//! The semantic layer carries no bit layout. Only the assembler touches
//! encoding, and it delegates every bit decision to the `lg1xx-isa` encoder.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod asm;
pub mod ir;
pub mod pipeline;
pub mod ra;
pub mod sched;
