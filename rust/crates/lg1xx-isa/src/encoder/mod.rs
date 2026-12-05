//! The LG1xx hardware family encoders, a typed-operand port of the C
//! `lg1xx_encoder.c` that the ACO assembler emits through.
//!
//! This is the hardware-layout encoding path: each public function takes one
//! family's opcode plus typed [`Operand`]s and assembles the instruction words
//! with the field layout the hardware expects. It is distinct from the formula
//! driven [`crate::encode_vi`], which applies the closed compiler's own tables.
//! The C encoder is the byte-exactness reference the unit 4 differential harness
//! compares against.
//!
//! [`Operand`]: crate::encoder::Operand

mod family;
mod opcode;
mod operand;

pub use family::*;
pub use opcode::*;
pub use operand::{EncError, Inst, Operand, Reg, SpecialReg};
