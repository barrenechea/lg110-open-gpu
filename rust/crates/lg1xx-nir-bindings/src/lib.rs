//! Generated Rust bindings for the Mesa NIR C surface.
//!
//! These bindings are generated from the Mesa NIR headers with bindgen 0.73.2:
//! Mesa's upstream `src/compiler/rust/bindings.h` umbrella header (which pulls
//! in `nir.h`) plus the generated headers in the build output. Do not edit them
//! by hand. They declare the `nir_*`, `exec_*`, `util_*` and `glsl_*` types and
//! functions the LG110 isel will consume, as `extern "C"` declarations and
//! `#[repr(C)]` mirrors. The `cargo xtask gen-nir` tooling that regenerates
//! them and checks them against drift is planned. See RUST_PORT.md.
//!
//! The workspace lint set targets hand-written code and is not meaningful over
//! bindgen output, which carries C naming, C prose doc comments and its own
//! lint attributes. This crate therefore does not inherit the workspace lints
//! and allows the lints bindgen output trips. The hand-written isel crate that
//! consumes these bindings stays on the strict workspace lints like the rest of
//! the hand-written crates.

#![allow(
    clippy::all,
    clippy::pedantic,
    clippy::cargo,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code,
    unsafe_op_in_unsafe_fn,
    rustdoc::broken_intra_doc_links,
    rustdoc::bare_urls,
    rustdoc::invalid_rust_codeblocks,
    rustdoc::unescaped_backticks,
    rustdoc::invalid_html_tags
)]

// bindgen emits #[allow(unnecessary_transmutes)] on bitfield accessors, a lint
// rustc 1.85 does not know, so the generated module allows unknown lints. The
// crate-level list above is not covered by this allow, so a typo there still
// fails ci.
#[allow(unknown_lints)]
pub mod generated;

/// The generated NIR intrinsic `index_map` table, written by `cargo xtask
/// gen-nir` from the dev env Mesa build tree, not bindgen output. See
/// RUST_PORT.md for the deferred drift gate.
pub mod nir_intrinsics_meta;
