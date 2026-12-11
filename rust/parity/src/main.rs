//! The Rust half of the parity corpus gate (`cargo xtask parity-corpus`).
//!
//! Reads one checked-in serialized NIR blob, deserializes it with the C NIR
//! library using the zeroed-options form the driver replay uses
//! (`lg1xx_nir_load`, `lg1xx_compiler.c:1020` to `:1069`), compiles it with the
//! `lg1xx-compiler-nir` pipeline (`pipeline::compile_nir`, the ACO path), and
//! prints the dwords and the register counts so the xtask diffs them against
//! the C++ ACO compiler on the same blob.
//!
//! The crate is a standalone workspace root (see Cargo.toml), outside
//! `rust/crates/*`, so the workspace `cargo test --workspace` does not build
//! it. It links the C NIR library, which only the dev env build provides, so
//! the xtask supplies the link through `RUSTFLAGS` and the cross linker. The
//! pure helpers live in `lib.rs` so the host `cargo test --lib` runs them
//! without that link.
//!
//! The generated bindings expose the `blob` and `nir_shader_compiler_options`
//! types but not `nir_deserialize` or `blob_reader_init`, so this binary
//! declares those two C functions itself and mirrors the `blob_reader` layout
//! (`src/util/blob.h:87` to `:92`). `blob_reader_init` sets `current` to `data`
//! (`src/util/blob.c:251` to `:257`), so a zeroed reader with a NULL `current` would
//! segfault on the first read. The init call fixes that.
//!
//! Output on stdout, two lines, parsed by the xtask:
//!
//! ```text
//! words <count> <w0> <w1> ...
//! regs <num_sgprs> <num_vgprs>
//! ```
//!
//! Deserialization runs `nir_validate_shader` inside `nir_deserialize`
//! (`nir_serialize.c:2391`), which aborts on a shape that fails validation.
//! The seed corpus shapes are minimal hand-built shaders that do not pass it,
//! so the xtask sets `NIR_DEBUG=novalidate` for both halves. Validation is
//! read-only, so the deserialized graph and the dwords are unchanged.

use std::ffi::c_void;

use lg1xx_compiler_nir::pipeline;
use lg1xx_nir_bindings::generated::{nir_shader, nir_shader_compiler_options};
use lg1xx_parity::parse_formats;

unsafe extern "C" {
    fn nir_deserialize(
        mem_ctx: *mut c_void,
        options: *const nir_shader_compiler_options,
        reader: *mut BlobReader,
    ) -> *mut nir_shader;
    fn blob_reader_init(reader: *mut BlobReader, data: *const u8, size: usize);
}

/// Mirror of `struct blob_reader` (`src/util/blob.h:87` to `:92`): data, end,
/// current, overrun. The bindings do not expose it, so this declares it.
#[repr(C)]
struct BlobReader {
    data: *const u8,
    end: *const u8,
    current: *const u8,
    overrun: bool,
}

fn main() {
    if let Err(msg) = run() {
        eprintln!("lg1xx-parity: {msg}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let blob_path = args
        .next()
        .ok_or("usage: lg1xx-parity <blob> [attr-src-formats-hex-csv]")?;
    let bytes =
        std::fs::read(&blob_path).map_err(|err| format!("cannot read {blob_path}: {err}"))?;
    let attr_src_formats = match args.next() {
        Some(spec) => parse_formats(&spec)?,
        None => Vec::new(),
    };

    // Deserialize with zeroed options, the lg1xx_nir_load form.
    let options = std::mem::MaybeUninit::<nir_shader_compiler_options>::zeroed();
    let mut reader = BlobReader {
        data: std::ptr::null(),
        end: std::ptr::null(),
        current: std::ptr::null(),
        overrun: false,
    };
    // SAFETY: blob_reader_init writes data, end and current over the blob
    // bytes, which outlive the reader for the whole run.
    unsafe { blob_reader_init(&mut reader, bytes.as_ptr(), bytes.len()) };
    // SAFETY: nir_deserialize returns a live shader under a fresh ralloc
    // context. The process keeps it alive for the compile and the reads.
    let nir = unsafe { nir_deserialize(std::ptr::null_mut(), options.as_ptr(), &mut reader) };
    if nir.is_null() {
        return Err(format!("nir_deserialize failed on {blob_path}"));
    }
    // SAFETY: the pointer above is live and unique for the rest of the run.
    let nir = unsafe { &mut *nir };

    let mut out: Vec<u32> = Vec::new();
    match pipeline::compile_nir(nir, &mut out, &attr_src_formats) {
        Ok(alloc) => {
            // The words share the count line, the C++ tool's form, so the two
            // halves print byte-identical output for the xtask to compare.
            print!("words {}", out.len());
            for word in &out {
                print!(" {word:08x}");
            }
            println!();
            println!("regs {} {}", alloc.num_sgprs, alloc.num_vgprs);
            Ok(())
        }
        Err(err) => Err(format!("compile failed: {err:?}")),
    }
}
