//! The LG110 hardware state layer.
//!
//! This crate ports the driver-side C that turns Gallium pipe state into the
//! LG110 slot array, plus the SRD encoders, the tiling and detiling and the
//! readback scan. It has no NIR dependency and no ISA dependency.
//!
//! Unit 14a lands the crate skeleton, the slot index constants and the state
//! type mirrors. The state map (a pure function from the `lg1xx_pipe_*` inputs
//! to the slot array, checked by a differential harness against the C
//! reference), the SRD encoders, the tiling and detiling and the readback scan
//! land with the later P5 slices (`RUST_PORT.md` 6.3).
//!
//! `forbid(unsafe_code)` holds for the whole crate.

#![no_std]
#![forbid(unsafe_code)]

pub mod slots;
pub mod types;
