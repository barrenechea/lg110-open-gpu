//! The apply differential harness: the Rust `lg1xx-hw` `apply` slot writer
//! against the C `lg1xx_state_map.c` `lg1xx_state_map_apply`, slot for slot, on
//! the host.
//!
//! `lg1xx-hw` is `no_std` with `forbid(unsafe_code)` and sits in the mesa
//! profile, which forbids build scripts, so the C state map cannot be linked into
//! it. This harness lives in `xtask`, which the `ci` `LoongArch` cross steps
//! exclude and which already drives a host `cc`. It is `forbid(unsafe_code)` too,
//! so there is no FFI: the harness generates a small C `main` that fills a
//! `lg1xx_map_input`, zeroes a `lg1xx_draw_state`, calls the C
//! `lg1xx_state_map_apply`, compiles it with `cc` next to `lg1xx_state.c` and
//! `lg1xx_state_map.c`, runs it, and compares all 128 slot dwords with the Rust
//! `apply` called in-process for the same case.
//!
//! Unlike the cb-surface harness, which compiles only `lg1xx_state_map.c` and
//! stubs the six draw-state setters with empty bodies because `cb_surface` never
//! calls them, the C `apply` calls all six setters (`draw_state_init`,
//! `set_initiator`, `set_vertex_count`, `set_va`, `set_event_va`,
//! `set_x11_patches`), so this harness compiles `lg1xx_state.c` next to
//! `lg1xx_state_map.c` to get the real setters. The only external symbols left
//! are `lg1xx_rb_swap_fix` (in `lg1xx_context.c`, stubbed with the real parse)
//! and `debug_get_bool_option` (stubbed `util/u_debug.h`), which `lg1xx_state.c`
//! does not reference.
//!
//! The C reads its environment gates with `getenv`, which a `no_std` crate cannot
//! do, so every gate is an explicit parameter on the Rust side and the harness
//! drives both sides from one value: the C side via `setenv` before each call, the
//! Rust side via the [`ApplyGates`] and [`CbSurfaceGates`] arguments. Every case
//! sets all thirty-three gates, so no case inherits a stale gate left by a
//! previous one. The `all_gate_stmts` function owns the encoding of each gate.
//!
//! The harness drives a rich `lg1xx_map_input`: every scalar field, plus the
//! render surface, blend, depth-stencil, rasterizer, depth buffer, per-RT cbufs,
//! constant buffers and FS inputs, each randomly present or absent so the
//! NULL-means-default arms are exercised on both sides. The scissor, VBO and
//! clear pointers stay absent because the C `apply` does not read them (the
//! scissor is a no-op cast, and the VBO and clear feed the clear path), so the
//! two sides agree on the default for those. The FS-input pointer is consumed by
//! the gated `spi_inputs` writer, so the harness fills it and the random cases
//! exercise the packing arm whenever `LG1XX_SPI_INPUT_MAP` is on.
//!
//! `LG1XX_TRACE` is read by `cb_surface` but only prints to stderr and changes no
//! slot, so the harness leaves it unset.
//!
//! `apply` is `void` and always succeeds, so there is no error path to compare:
//! one [`Case`] always produces its slots on both sides, and a divergence is a
//! real slot difference, not a harness artifact.

use std::error::Error;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

use lg1xx_hw::apply::{ApplyGates, CbSurfaceGates, apply};
use lg1xx_hw::slots::STATE_SLOTS;
use lg1xx_hw::types::{
    DrawState, FsInput, MAX_FS_INPUTS, MAX_RT, MapInput, PipeBlend, PipeConst, PipeDepthStencil,
    PipeFbCbuf, PipeFbZbuf, PipeRasterizer, PipeRtBlend, PipeViewport,
};

/// The C state map source directory, relative to the repository root.
const STATE_MAP_DIR: &str = "src/userspace/mesa-lg1xx/src/gallium/drivers/lg1xx";

/// The stub `util/u_debug.h` the harness writes next to the generated `main.c`,
/// so `lg1xx_state_map.c` finds `debug_get_bool_option`. The `rt_num_bits` gate
/// reads it, so the stub mirrors the full Mesa `debug_parse_bool_option` parse.
const STUB_U_DEBUG_H: &str = r#"#ifndef STUB_U_DEBUG_H
#define STUB_U_DEBUG_H
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

/* Mirrors the Mesa debug_parse_bool_option (u_debug.c): NULL and empty take the
 * default, "0" is false, n/no/f/false are false, "1" is true, y/yes/t/true are
 * true, anything else takes the default, matching case-insensitively. The helper
 * avoids strcasecmp so the stub builds under -std=c11 without a feature macro. */
static bool stub_bool_word(const char *v, const char *word) {
    while (*v && *word) {
        char a = *v, b = *word;
        if (a >= 'A' && a <= 'Z') a += 32;
        if (b >= 'A' && b <= 'Z') b += 32;
        if (a != b) return false;
        v++;
        word++;
    }
    return *v == *word;
}

static inline bool debug_get_bool_option(const char *name, bool def) {
    const char *v = getenv(name);
    if (!v || !v[0]) return def;
    if (!strcmp(v, "0")) return false;
    if (stub_bool_word(v, "n") || stub_bool_word(v, "no")
        || stub_bool_word(v, "f") || stub_bool_word(v, "false")) return false;
    if (!strcmp(v, "1")) return true;
    if (stub_bool_word(v, "y") || stub_bool_word(v, "yes")
        || stub_bool_word(v, "t") || stub_bool_word(v, "true")) return true;
    return def;
}
#endif
"#;

/// The fixed C prologue: the feature macro, the includes, the `emit_slots`
/// helper, the `lg1xx_rb_swap_fix` stub, and the open of `main`. The six
/// draw-state setters are NOT stubbed here: `lg1xx_state.c` is compiled next to
/// `lg1xx_state_map.c` and provides their real bodies.
const PREAMBLE: &str = r#"/* setenv is POSIX and -std=c11 hides it on glibc without a feature macro. */
#define _DEFAULT_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "lg1xx_state_map.h"

static void emit_slots(int idx, const uint32_t *slots) {
    printf("%d", idx);
    for (int i = 0; i < LG1XX_STATE_SLOTS; i++) printf(" %08x", slots[i]);
    printf("\n");
}

/* The one external gate lg1xx_state_map.c references that neither compiled C
 * file defines: lg1xx_rb_swap_fix, real one in lg1xx_context.c:1325, which
 * reads os_get_option. The harness has no Mesa option list, so the stub reads
 * the process env the harness drives with setenv and mirrors the real parse
 * (unset = 1, 0/off/no/false = 0, 2 = 2, anything else = 1). */
uint32_t lg1xx_rb_swap_fix(void) {
    const char *e = getenv("LG1XX_RB_SWAP_FIX");
    if (!e || !e[0]) return 1u;
    if (e[0] == '0' && !e[1]) return 0u;
    if ((e[0] | 0x20) == 'o' && (e[1] | 0x20) == 'f' && (e[2] | 0x20) == 'f' && !e[3]) return 0u;
    if ((e[0] | 0x20) == 'n' && (e[1] | 0x20) == 'o' && !e[2]) return 0u;
    if ((e[0] | 0x20) == 'f' && (e[1] | 0x20) == 'a' && (e[2] | 0x20) == 'l'
        && (e[3] | 0x20) == 's' && (e[4] | 0x20) == 'e' && !e[5]) return 0u;
    if (e[0] == '2' && !e[1]) return 2u;
    return 1u;
}

int main(void) {
"#;

/// One differential input: the map input and the two gate bundles the C reads
/// with getenv and the Rust takes as parameters.
#[derive(Debug)]
struct Case {
    input: MapInput,
    gates: ApplyGates,
    cb_gates: CbSurfaceGates,
}

impl Case {
    /// The generated C block for this case: set the thirty-three gates, fill a
    /// `lg1xx_map_input`, zero a `lg1xx_draw_state`, call the C
    /// `lg1xx_state_map_apply` and print all 128 slot dwords.
    fn c_call(&self, idx: usize) -> String {
        let gate_stmts = all_gate_stmts(&self.gates, &self.cb_gates);
        format!(
            "    {{ {gate_stmts}\n{map_block}    }}\n",
            map_block = map_input_c(&self.input, idx),
        )
    }

    /// The result from the Rust function: the 128 slot dwords, for one
    /// comparison against the C side.
    fn rust_call(&self) -> [u32; STATE_SLOTS] {
        let mut s = DrawState::default();
        apply(&mut s, &self.input, self.cb_gates, self.gates);
        s.slots
    }
}

/// A `setenv` statement driving one environment gate from the same value the
/// Rust side takes as its parameter.
fn setenv_stmt(name: &str, value: &str) -> String {
    format!("setenv(\"{name}\", \"{value}\", 1); ")
}

/// An `unsetenv` statement clearing one environment gate, for the Rust side's
/// `None`, so the C `getenv` returns NULL and the gate reads as unset.
fn unsetenv_stmt(name: &str) -> String {
    format!("unsetenv(\"{name}\"); ")
}

/// A `setenv` statement driving one boolean environment gate from the same value
/// the Rust side takes as its boolean gate parameter.
fn gate_stmt(name: &str, on: bool) -> String {
    setenv_stmt(name, if on { "1" } else { "0" })
}

/// The thirty-three `setenv` or `unsetenv` statements driving every gate the C
/// `apply` and its callees read, from the same values the Rust side takes. The
/// truthy and string gates drive with `1`/`0`, which read identically to the C,
/// `LG1XX_CB_OFFSCREEN_SURF` with `1`/`0` (on unless exactly `0`), the display
/// linear sibling with `2`, `3` or unset, the two value gates with their hex word
/// or unset, and `LG1XX_RB_SWAP_FIX` with the resolved value.
fn all_gate_stmts(gates: &ApplyGates, cb_gates: &CbSurfaceGates) -> String {
    let mut s = String::new();
    // The sixteen env gates apply reads directly.
    s.push_str(&gate_stmt("LG1XX_SLOT86_RESET", gates.slot86_reset));
    match gates.test_s10 {
        Some(v) => s.push_str(&setenv_stmt("LG1XX_TEST_S10", &format!("{v:#010x}"))),
        None => s.push_str(&unsetenv_stmt("LG1XX_TEST_S10")),
    }
    s.push_str(&gate_stmt(
        "LG1XX_TEST_SLOT68_BIT11",
        gates.test_slot68_bit11,
    ));
    s.push_str(&gate_stmt("LG1XX_SPI_INPUT_MAP", gates.spi_input_map));
    s.push_str(&gate_stmt("LG1XX_FS_HEAD_LEGACY", gates.fs_head_legacy));
    s.push_str(&gate_stmt(
        "LG1XX_FS_HEAD_RAISE_ONLY",
        gates.fs_head_raise_only,
    ));
    s.push_str(&gate_stmt(
        "LG1XX_FS_HEAD_FROM_CARRIERS",
        gates.fs_head_from_carriers,
    ));
    s.push_str(&gate_stmt(
        "LG1XX_SLOT96_FROM_ATTRS",
        gates.slot96_from_attrs,
    ));
    match gates.test_slot96_val {
        Some(v) => s.push_str(&setenv_stmt("LG1XX_TEST_SLOT96_VAL", &format!("{v:#010x}"))),
        None => s.push_str(&unsetenv_stmt("LG1XX_TEST_SLOT96_VAL")),
    }
    s.push_str(&gate_stmt("LG1XX_SLOT32_LEGACY", gates.slot32_legacy));
    s.push_str(&gate_stmt(
        "LG1XX_CB_OFFSCREEN_SURF",
        gates.cb_offscreen_surf,
    ));
    match gates.cb_display_linear {
        Some(true) => s.push_str(&setenv_stmt("LG1XX_CB_DISPLAY_LINEAR", "2")),
        Some(false) => s.push_str(&setenv_stmt("LG1XX_CB_DISPLAY_LINEAR", "3")),
        None => s.push_str(&unsetenv_stmt("LG1XX_CB_DISPLAY_LINEAR")),
    }
    s.push_str(&gate_stmt(
        "LG1XX_PRESENT_LINEAR_CB",
        gates.present_linear_cb,
    ));
    s.push_str(&gate_stmt("LG1XX_SLOT21_22_LEGACY", gates.slot21_22_legacy));
    s.push_str(&gate_stmt(
        "LG1XX_TEST_IA_S45_ARENA",
        gates.test_ia_s45_arena,
    ));
    s.push_str(&gate_stmt("LG1XX_RT_NUM_BITS", gates.rt_num_bits));
    // The five threaded gates the callees read inside apply.
    s.push_str(&gate_stmt(
        "LG1XX_TEST_CLEAR_IA_BIT22",
        gates.clear_ia_bit22,
    ));
    s.push_str(&gate_stmt("LG1XX_RT_BLEND_SLOTS", gates.rt_blend_slots));
    s.push_str(&gate_stmt("LG1XX_RT_CB_SRD_SLOTS", gates.rt_cb_srd_slots));
    s.push_str(&gate_stmt("LG1XX_ATTR_TABLE", gates.attr_table_on));
    s.push_str(&gate_stmt(
        "LG1XX_ATTR_TABLE_RETIRED",
        gates.attr_table_retired,
    ));
    // The eleven cb_surface gates and the rb_swap_fix value.
    s.push_str(&gate_stmt("LG1XX_PITCH_UNIFY", cb_gates.pitch_unify));
    s.push_str(&gate_stmt("LG1XX_PITCH_MIN64", cb_gates.pitch_min64));
    s.push_str(&gate_stmt("LG1XX_SIZE_DERIVE", cb_gates.size_derive));
    s.push_str(&gate_stmt("LG1XX_S23_CONST", cb_gates.s23_const));
    s.push_str(&gate_stmt("LG1XX_SLOT_PARITY", cb_gates.slot_parity));
    s.push_str(&gate_stmt("LG1XX_STRIDE_TRUTH", cb_gates.stride_truth));
    s.push_str(&gate_stmt("LG1XX_PACK_WH_LEGACY", cb_gates.pack_wh_legacy));
    s.push_str(&gate_stmt("LG1XX_CB_GEOM_HW49", cb_gates.cb_geom_hw49));
    s.push_str(&gate_stmt("LG1XX_PAD_256", cb_gates.pad_256));
    s.push_str(&gate_stmt("LG1XX_CB_GEOM_DERIVE", cb_gates.cb_geom_derive));
    s.push_str(&gate_stmt(
        "LG1XX_VIEWPORT_DERIVE",
        cb_gates.viewport_derive,
    ));
    s.push_str(&setenv_stmt(
        "LG1XX_RB_SWAP_FIX",
        &cb_gates.rb_swap_fix.to_string(),
    ));
    s
}

/// The C block filling one `lg1xx_map_input` from the Rust input, then calling
/// the C apply and printing the slots. Every scalar field is assigned, and each
/// present state pointer is declared, filled and assigned. An absent pointer is
/// left NULL by the `memset`.
fn map_input_c(input: &MapInput, idx: usize) -> String {
    let mut s = String::new();
    // The present state pointer structs, declared and filled before the input.
    if let Some(cb) = input.cbuf.as_ref() {
        s.push_str(&c_cbuf("cb", cb));
    }
    if let Some(vp) = input.viewport.as_ref() {
        s.push_str(&c_viewport("vp", vp));
    }
    if let Some(b) = input.blend.as_ref() {
        s.push_str(&c_blend("bl", b));
    }
    if let Some(d) = input.dsa.as_ref() {
        s.push_str(&c_dsa("ds", d));
    }
    if let Some(r) = input.rast.as_ref() {
        s.push_str(&c_rast("ra", r));
    }
    if let Some(z) = input.zbuf.as_ref() {
        s.push_str(&c_zbuf("zb", z));
    }
    if let Some(rt) = input.rt_cbufs.as_ref() {
        s.push_str(&c_rt_cbufs("rt", rt));
    }
    if let Some(c0) = input.consts[0].as_ref() {
        s.push_str(&c_const("c0", c0));
    }
    if let Some(c1) = input.consts[1].as_ref() {
        s.push_str(&c_const("c1", c1));
    }
    if let Some(fs) = input.fs_inputs.as_ref() {
        s.push_str(&c_fs_inputs("fi", fs));
    }
    // The map input, zeroed so every absent pointer stays NULL.
    s.push_str("    struct lg1xx_map_input in;\n    memset(&in, 0, sizeof in);\n");
    let _ = write!(
        s,
        "    in.prim = {prim}U;\n    in.num_attrs = {num_attrs}U;\n    in.vertex_count = {vertex_count}U;\n    in.vertices_per_patch = {vertices_per_patch}U;\n    in.start = {start}U;\n    in.textured = {textured}U;\n",
        prim = input.prim,
        num_attrs = input.num_attrs,
        vertex_count = input.vertex_count,
        vertices_per_patch = input.vertices_per_patch,
        start = input.start,
        textured = input.textured,
    );
    let _ = write!(
        s,
        "    in.arena_va = {arena_va}ULL;\n    in.vs_va = {vs_va}ULL;\n    in.vs_code_size = {vs_code_size}U;\n    in.vs_input_vgprs = {vs_input_vgprs}U;\n    in.vs_vgpr_decl = {vs_vgpr_decl}U;\n    in.vs_sgpr_decl = {vs_sgpr_decl}U;\n    in.fs_code_size = {fs_code_size}U;\n    in.fs_va = {fs_va}ULL;\n    in.fs_sgpr_decl = {fs_sgpr_decl}U;\n    in.fs_vgpr_decl = {fs_vgpr_decl}U;\n    in.fs_input_ena = {fs_input_ena}U;\n    in.fs_input_addr = {fs_input_addr}U;\n    in.fs_input_vgprs = {fs_input_vgprs}U;\n    in.vbo_srd_va = {vbo_srd_va}ULL;\n    in.rt_num = {rt_num}U;\n    in.flags = {flags}U;\n    in.fs_vgpr_floor = {fs_vgpr_floor}U;\n    in.num_fs_inputs = {num_fs_inputs}U;\n",
        arena_va = input.arena_va,
        vs_va = input.vs_va,
        vs_code_size = input.vs_code_size,
        vs_input_vgprs = input.vs_input_vgprs,
        vs_vgpr_decl = input.vs_vgpr_decl,
        vs_sgpr_decl = input.vs_sgpr_decl,
        fs_code_size = input.fs_code_size,
        fs_va = input.fs_va,
        fs_sgpr_decl = input.fs_sgpr_decl,
        fs_vgpr_decl = input.fs_vgpr_decl,
        fs_input_ena = input.fs_input_ena,
        fs_input_addr = input.fs_input_addr,
        fs_input_vgprs = input.fs_input_vgprs,
        vbo_srd_va = input.vbo_srd_va,
        rt_num = input.rt_num,
        flags = input.flags,
        fs_vgpr_floor = input.fs_vgpr_floor,
        num_fs_inputs = input.num_fs_inputs,
    );
    if input.cbuf.is_some() {
        s.push_str("    in.cbuf = &cb;\n");
    }
    if input.viewport.is_some() {
        s.push_str("    in.viewport = &vp;\n");
    }
    if input.blend.is_some() {
        s.push_str("    in.blend = &bl;\n");
    }
    if input.dsa.is_some() {
        s.push_str("    in.dsa = &ds;\n");
    }
    if input.rast.is_some() {
        s.push_str("    in.rast = &ra;\n");
    }
    if input.zbuf.is_some() {
        s.push_str("    in.zbuf = &zb;\n");
    }
    if input.rt_cbufs.is_some() {
        s.push_str("    in.rt_cbufs = rt;\n");
    }
    if input.consts[0].is_some() {
        s.push_str("    in.consts[0] = &c0;\n");
    }
    if input.consts[1].is_some() {
        s.push_str("    in.consts[1] = &c1;\n");
    }
    if input.fs_inputs.is_some() {
        s.push_str("    in.fs_inputs = fi;\n");
    }
    let _ = write!(
        s,
        "    struct lg1xx_draw_state s;\n    memset(&s, 0, sizeof s);\n    lg1xx_state_map_apply(&s, &in);\n    emit_slots({idx}, s.slots);\n",
    );
    s
}

/// The C declaration and fill of one `lg1xx_pipe_fb_cbuf`.
fn c_cbuf(name: &str, cb: &PipeFbCbuf) -> String {
    format!(
        "    struct lg1xx_pipe_fb_cbuf {name};\n    memset(&{name}, 0, sizeof {name});\n    {name}.base_va = {base_va}ULL;\n    {name}.width = {width}U;\n    {name}.height = {height}U;\n    {name}.pitch = {pitch}U;\n    {name}.srd_format = {srd_format}U;\n    {name}.size = {size}U;\n    {name}.is_offscreen = {is_offscreen}U;\n",
        base_va = cb.base_va,
        width = cb.width,
        height = cb.height,
        pitch = cb.pitch,
        srd_format = cb.srd_format,
        size = cb.size,
        is_offscreen = cb.is_offscreen,
    )
}

/// The C declaration and fill of one `lg1xx_pipe_viewport`. Each float goes
/// through a union bit cast so any `f32` pattern round-trips exactly and the two
/// sides compare the same bits.
fn c_viewport(name: &str, vp: &PipeViewport) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "    struct lg1xx_pipe_viewport {name};\n    memset(&{name}, 0, sizeof {name});\n",
    );
    for (i, v) in vp.translate.iter().enumerate() {
        let _ = writeln!(
            s,
            "    {{ union {{ uint32_t u; float f; }} c; c.u = {bits}U; {name}.translate[{i}] = c.f; }}",
            bits = v.to_bits(),
        );
    }
    for (i, v) in vp.scale.iter().enumerate() {
        let _ = writeln!(
            s,
            "    {{ union {{ uint32_t u; float f; }} c; c.u = {bits}U; {name}.scale[{i}] = c.f; }}",
            bits = v.to_bits(),
        );
    }
    s
}

/// The C declaration and fill of one `lg1xx_pipe_blend`, including the per-RT
/// array entries the apply reads.
fn c_blend(name: &str, b: &PipeBlend) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "    struct lg1xx_pipe_blend {name};\n    memset(&{name}, 0, sizeof {name});\n    {name}.blend_enable = {blend_enable}U;\n    {name}.rgb_func = {rgb_func}U;\n    {name}.rgb_src_factor = {rgb_src_factor}U;\n    {name}.rgb_dst_factor = {rgb_dst_factor}U;\n    {name}.alpha_func = {alpha_func}U;\n    {name}.alpha_src_factor = {alpha_src_factor}U;\n    {name}.alpha_dst_factor = {alpha_dst_factor}U;\n    {name}.colormask = {colormask}U;\n    {name}.logicop_enable = {logicop_enable}U;\n    {name}.logicop_func = {logicop_func}U;\n    {name}.independent_blend_enable = {independent_blend_enable}U;\n    {name}.max_rt = {max_rt}U;\n    {name}.alpha_to_coverage = {alpha_to_coverage}U;\n    {name}.alpha_to_one = {alpha_to_one}U;\n",
        blend_enable = b.blend_enable,
        rgb_func = b.rgb_func,
        rgb_src_factor = b.rgb_src_factor,
        rgb_dst_factor = b.rgb_dst_factor,
        alpha_func = b.alpha_func,
        alpha_src_factor = b.alpha_src_factor,
        alpha_dst_factor = b.alpha_dst_factor,
        colormask = b.colormask,
        logicop_enable = b.logicop_enable,
        logicop_func = b.logicop_func,
        independent_blend_enable = b.independent_blend_enable,
        max_rt = b.max_rt,
        alpha_to_coverage = b.alpha_to_coverage,
        alpha_to_one = b.alpha_to_one,
    );
    for (i, rt) in b.rt.iter().enumerate() {
        let _ = write!(
            s,
            "    {name}.rt[{i}].blend_enable = {blend_enable}U;\n    {name}.rt[{i}].rgb_func = {rgb_func}U;\n    {name}.rt[{i}].rgb_src_factor = {rgb_src_factor}U;\n    {name}.rt[{i}].rgb_dst_factor = {rgb_dst_factor}U;\n    {name}.rt[{i}].alpha_func = {alpha_func}U;\n    {name}.rt[{i}].alpha_src_factor = {alpha_src_factor}U;\n    {name}.rt[{i}].alpha_dst_factor = {alpha_dst_factor}U;\n    {name}.rt[{i}].colormask = {colormask}U;\n",
            blend_enable = rt.blend_enable,
            rgb_func = rt.rgb_func,
            rgb_src_factor = rt.rgb_src_factor,
            rgb_dst_factor = rt.rgb_dst_factor,
            alpha_func = rt.alpha_func,
            alpha_src_factor = rt.alpha_src_factor,
            alpha_dst_factor = rt.alpha_dst_factor,
            colormask = rt.colormask,
        );
    }
    let _ = writeln!(s, "    {name}.num_rts = {num_rts}U;", num_rts = b.num_rts);
    s
}

/// The C declaration and fill of one `lg1xx_pipe_depth_stencil`.
fn c_dsa(name: &str, d: &PipeDepthStencil) -> String {
    format!(
        "    struct lg1xx_pipe_depth_stencil {name};\n    memset(&{name}, 0, sizeof {name});\n    {name}.depth_enabled = {depth_enabled}U;\n    {name}.depth_writemask = {depth_writemask}U;\n    {name}.depth_func = {depth_func}U;\n    {name}.stencil_enabled = {stencil_enabled}U;\n    {name}.stencil_func = {stencil_func}U;\n    {name}.stencil_ref = {stencil_ref}U;\n    {name}.stencil_valuemask = {stencil_valuemask}U;\n    {name}.stencil_writemask = {stencil_writemask}U;\n",
        depth_enabled = d.depth_enabled,
        depth_writemask = d.depth_writemask,
        depth_func = d.depth_func,
        stencil_enabled = d.stencil_enabled,
        stencil_func = d.stencil_func,
        stencil_ref = d.stencil_ref,
        stencil_valuemask = d.stencil_valuemask,
        stencil_writemask = d.stencil_writemask,
    )
}

/// The C declaration and fill of one `lg1xx_pipe_rasterizer`.
fn c_rast(name: &str, r: &PipeRasterizer) -> String {
    format!(
        "    struct lg1xx_pipe_rasterizer {name};\n    memset(&{name}, 0, sizeof {name});\n    {name}.front_ccw = {front_ccw}U;\n    {name}.cull_face = {cull_face}U;\n    {name}.fill_front = {fill_front}U;\n    {name}.fill_back = {fill_back}U;\n    {name}.scissor = {scissor}U;\n    {name}.depth_clip = {depth_clip}U;\n",
        front_ccw = r.front_ccw,
        cull_face = r.cull_face,
        fill_front = r.fill_front,
        fill_back = r.fill_back,
        scissor = r.scissor,
        depth_clip = r.depth_clip,
    )
}

/// The C declaration and fill of one `lg1xx_pipe_fb_zbuf`.
fn c_zbuf(name: &str, z: &PipeFbZbuf) -> String {
    format!(
        "    struct lg1xx_pipe_fb_zbuf {name};\n    memset(&{name}, 0, sizeof {name});\n    {name}.base_va = {base_va}ULL;\n    {name}.width = {width}U;\n    {name}.height = {height}U;\n    {name}.pitch = {pitch}U;\n    {name}.srd_format = {srd_format}U;\n    {name}.size = {size}U;\n",
        base_va = z.base_va,
        width = z.width,
        height = z.height,
        pitch = z.pitch,
        srd_format = z.srd_format,
        size = z.size,
    )
}

/// The C declaration and fill of the per-RT cbuf array.
fn c_rt_cbufs(name: &str, rt: &[PipeFbCbuf; MAX_RT]) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "    struct lg1xx_pipe_fb_cbuf {name}[{MAX_RT}];\n    memset({name}, 0, sizeof {name});\n",
    );
    for (i, cb) in rt.iter().enumerate() {
        let _ = write!(
            s,
            "    {name}[{i}].base_va = {base_va}ULL;\n    {name}[{i}].width = {width}U;\n    {name}[{i}].height = {height}U;\n    {name}[{i}].pitch = {pitch}U;\n    {name}[{i}].srd_format = {srd_format}U;\n    {name}[{i}].size = {size}U;\n    {name}[{i}].is_offscreen = {is_offscreen}U;\n",
            base_va = cb.base_va,
            width = cb.width,
            height = cb.height,
            pitch = cb.pitch,
            srd_format = cb.srd_format,
            size = cb.size,
            is_offscreen = cb.is_offscreen,
        );
    }
    s
}

/// The C declaration and fill of one `lg1xx_pipe_const`.
fn c_const(name: &str, c: &PipeConst) -> String {
    format!(
        "    struct lg1xx_pipe_const {name};\n    memset(&{name}, 0, sizeof {name});\n    {name}.base_va = {base_va}ULL;\n    {name}.size = {size}U;\n    {name}.shader = {shader}U;\n    {name}.start_slot = {start_slot}U;\n",
        base_va = c.base_va,
        size = c.size,
        shader = c.shader,
        start_slot = c.start_slot,
    )
}

/// The C declaration and fill of the FS input array, one `lg1xx_fs_input` per
/// carried input. The fill runs whenever the `fs_inputs` pointer is present,
/// independently of the SPI gate. The apply path reads the array only through
/// the gated `spi_inputs` writer, so a present array with `LG1XX_SPI_INPUT_MAP`
/// off changes no slot.
fn c_fs_inputs(name: &str, fs: &[FsInput]) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "    struct lg1xx_fs_input {name}[{MAX_FS_INPUTS}];\n    memset({name}, 0, sizeof {name});\n",
    );
    for (i, fi) in fs.iter().enumerate() {
        let _ = write!(
            s,
            "    {name}[{i}].semantic_name = {semantic_name}U;\n    {name}[{i}].semantic_index = {semantic_index}U;\n    {name}[{i}].interpolate = {interpolate}U;\n    {name}[{i}].flags = {flags}U;\n    {name}[{i}].param_offset = {param_offset}U;\n    {name}[{i}].default_val = {default_val}U;\n",
            semantic_name = fi.semantic_name,
            semantic_index = fi.semantic_index,
            interpolate = fi.interpolate,
            flags = fi.flags,
            param_offset = fi.param_offset,
            default_val = fi.default_val,
        );
    }
    s
}

/// The deterministic gate-coverage and branch cases.
#[expect(
    clippy::too_many_lines,
    reason = "a flat table of apply cases, one comment block per case"
)]
fn base_cases() -> Vec<Case> {
    vec![
        // The default path: the captured geometry with no state pointers, the
        // byte-verified anchor.
        Case {
            input: MapInput {
                prim: 4,
                num_attrs: 1,
                vertex_count: 3,
                ..MapInput::default()
            },
            gates: ApplyGates::default(),
            cb_gates: CbSurfaceGates::default(),
        },
        // A textured quad with a bound surface, the X11 path, plus an X11 custom
        // viewport, the validated 128/128 scale and translate.
        Case {
            input: MapInput {
                prim: 4,
                num_attrs: 2,
                vertex_count: 6,
                textured: 1,
                flags: 1,
                cbuf: Some(PipeFbCbuf {
                    base_va: 0x0001_020d_0000,
                    width: 256,
                    height: 256,
                    pitch: 0x400,
                    srd_format: 0x00c6_0000,
                    size: 0x40000,
                    is_offscreen: 0,
                }),
                viewport: Some(PipeViewport {
                    translate: [128.0, 128.0, 128.0],
                    scale: [128.0, 128.0, 128.0],
                }),
                ..MapInput::default()
            },
            gates: ApplyGates::default(),
            cb_gates: CbSurfaceGates::default(),
        },
        // Two render targets with the per-RT gates on, exercising
        // apply_rt_blend and apply_rt_cb_srd.
        Case {
            input: MapInput {
                prim: 4,
                num_attrs: 1,
                vertex_count: 3,
                rt_num: 2,
                rt_cbufs: Some({
                    let mut rt = [PipeFbCbuf::default(); MAX_RT];
                    rt[0] = PipeFbCbuf {
                        base_va: 0x0001_020d_0000,
                        width: 256,
                        height: 256,
                        pitch: 0x400,
                        srd_format: 0x00c6_0000,
                        size: 0x40000,
                        is_offscreen: 0,
                    };
                    rt[1] = PipeFbCbuf {
                        base_va: 0x0001_030e_0000,
                        width: 512,
                        height: 512,
                        pitch: 0x800,
                        srd_format: 0x00c6_0000,
                        size: 0x10_0000,
                        is_offscreen: 0,
                    };
                    rt
                }),
                blend: Some(PipeBlend {
                    blend_enable: 1,
                    rgb_func: 3,
                    rgb_src_factor: 1,
                    rgb_dst_factor: 6,
                    alpha_func: 3,
                    alpha_src_factor: 1,
                    alpha_dst_factor: 6,
                    colormask: 0xf,
                    num_rts: 2,
                    // apply_rt_blend loops from index 1, since apply_blend
                    // already writes slot 40 from the scalar fields, so only
                    // rt[1] is set here.
                    rt: {
                        let mut rt = [PipeRtBlend::default(); MAX_RT];
                        rt[1] = PipeRtBlend {
                            blend_enable: 1,
                            rgb_func: 1,
                            rgb_src_factor: 1,
                            rgb_dst_factor: 3,
                            alpha_func: 1,
                            alpha_src_factor: 1,
                            alpha_dst_factor: 3,
                            colormask: 0x3,
                        };
                        rt
                    },
                    ..PipeBlend::default()
                }),
                ..MapInput::default()
            },
            gates: ApplyGates {
                rt_blend_slots: true,
                rt_cb_srd_slots: true,
                ..ApplyGates::default()
            },
            cb_gates: CbSurfaceGates::default(),
        },
        // A depth-stencil and rasterizer with a depth buffer, exercising
        // apply_dsa and apply_rast.
        Case {
            input: MapInput {
                prim: 4,
                num_attrs: 1,
                vertex_count: 3,
                dsa: Some(PipeDepthStencil {
                    depth_enabled: 1,
                    depth_writemask: 1,
                    depth_func: 5,
                    ..PipeDepthStencil::default()
                }),
                rast: Some(PipeRasterizer {
                    cull_face: 1,
                    ..PipeRasterizer::default()
                }),
                zbuf: Some(PipeFbZbuf {
                    base_va: 0x0001_040f_0000,
                    width: 256,
                    height: 256,
                    pitch: 0x400,
                    srd_format: 0x2500_0000,
                    size: 0x40000,
                }),
                ..MapInput::default()
            },
            gates: ApplyGates::default(),
            cb_gates: CbSurfaceGates::default(),
        },
        // Constant buffers and an arena, exercising the consts loop and the
        // S45 arena knob.
        Case {
            input: MapInput {
                prim: 4,
                num_attrs: 2,
                vertex_count: 3,
                arena_va: 0x0002_0000_0000,
                consts: [
                    Some(PipeConst {
                        base_va: 0x0002_0100_0000,
                        size: 0x100,
                        shader: 0,
                        start_slot: 0,
                    }),
                    Some(PipeConst {
                        base_va: 0x0002_0200_0000,
                        size: 0x100,
                        shader: 1,
                        start_slot: 0,
                    }),
                ],
                ..MapInput::default()
            },
            gates: ApplyGates {
                test_ia_s45_arena: true,
                ..ApplyGates::default()
            },
            cb_gates: CbSurfaceGates::default(),
        },
        // The diagnostic value gates and the FS head carriers.
        Case {
            input: MapInput {
                prim: 4,
                num_attrs: 1,
                vertex_count: 3,
                fs_vgpr_floor: 0x68,
                ..MapInput::default()
            },
            gates: ApplyGates {
                test_s10: Some(0x3f80_0000),
                test_slot96_val: Some(0x0002_0002),
                fs_head_from_carriers: true,
                ..ApplyGates::default()
            },
            cb_gates: CbSurfaceGates::default(),
        },
    ]
}

/// The bound on the random case count, so the harness stays fast.
const RANDOM_CASE_COUNT: usize = 300;

/// The random case seed, fixed so the harness is deterministic. The bytes spell
/// `APLYDF`.
const RANDOM_SEED: u64 = 0x41_50_4c_59_44_46;

/// A splitmix64 generator, the deterministic source of the random cases.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// The next 64-bit value.
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_79ea_c087);
        z ^ (z >> 31)
    }

    /// A value below `bound`, `bound` at least 1.
    fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound.max(1)
    }
}

/// A random `u32` below `bound`. INFALLIBLE: every caller passes a bound at most
/// `u32::MAX + 1`, so the masked result fits a `u32` and `try_from` never fails.
fn rand_u32(rng: &mut Rng, bound: u64) -> u32 {
    u32::try_from(rng.below(bound)).unwrap_or(u32::MAX)
}

/// A random `bool`, half the time.
fn rand_bool(rng: &mut Rng) -> bool {
    rng.below(2) == 0
}

/// A random finite normal `f32`, built from bits so no lossy integer cast is
/// needed. The exponent runs 127 to 134, so the magnitude reaches up to 256, with
/// a random mantissa and sign, so the viewport multiply sees realistic values.
fn random_f32(rng: &mut Rng) -> f32 {
    let exp = 127 + rand_u32(rng, 8);
    let mantissa = rand_u32(rng, 0x0080_0000);
    let sign = if rand_bool(rng) { 0x8000_0000 } else { 0 };
    f32::from_bits(sign | (exp << 23) | mantissa)
}

/// A random [`PipeViewport`].
fn random_viewport(rng: &mut Rng) -> PipeViewport {
    PipeViewport {
        translate: [random_f32(rng), random_f32(rng), random_f32(rng)],
        scale: [random_f32(rng), random_f32(rng), random_f32(rng)],
    }
}

/// A random [`FsInput`], each field drawn within its C field width. The offset
/// and default run above their `spi_inputs` mask widths so the masks drop bits.
/// A drop or narrowing within the kept bits fails the harness. A widening
/// beyond the mask width is absorbed by the byte re-mask in `spi_inputs` and
/// passes. INFALLIBLE: every bound is below the target field width, so each
/// `try_from` never fails.
fn random_fs_input(rng: &mut Rng) -> FsInput {
    FsInput {
        semantic_name: u8::try_from(rand_u32(rng, 64)).unwrap_or(u8::MAX),
        semantic_index: u8::try_from(rand_u32(rng, 32)).unwrap_or(u8::MAX),
        interpolate: u8::try_from(rand_u32(rng, 4)).unwrap_or(u8::MAX),
        flags: u8::try_from(rand_u32(rng, 4)).unwrap_or(u8::MAX),
        param_offset: u16::try_from(rand_u32(rng, 0x100)).unwrap_or(u16::MAX),
        default_val: u16::try_from(rand_u32(rng, 0x10)).unwrap_or(u16::MAX),
    }
}

/// A random [`ApplyGates`], each gate drawn independently.
fn random_apply_gates(rng: &mut Rng) -> ApplyGates {
    ApplyGates {
        slot86_reset: rand_bool(rng),
        test_s10: if rand_bool(rng) {
            Some(rand_u32(rng, u64::from(u32::MAX) + 1))
        } else {
            None
        },
        test_slot68_bit11: rand_bool(rng),
        spi_input_map: rand_bool(rng),
        fs_head_legacy: rand_bool(rng),
        fs_head_raise_only: rand_bool(rng),
        fs_head_from_carriers: rand_bool(rng),
        slot96_from_attrs: rand_bool(rng),
        test_slot96_val: if rand_bool(rng) {
            Some(rand_u32(rng, u64::from(u32::MAX) + 1))
        } else {
            None
        },
        slot32_legacy: rand_bool(rng),
        cb_offscreen_surf: rand_bool(rng),
        cb_display_linear: if rng.below(3) == 0 {
            None
        } else {
            Some(rand_bool(rng))
        },
        present_linear_cb: rand_bool(rng),
        slot21_22_legacy: rand_bool(rng),
        test_ia_s45_arena: rand_bool(rng),
        rt_num_bits: rand_bool(rng),
        clear_ia_bit22: rand_bool(rng),
        rt_blend_slots: rand_bool(rng),
        rt_cb_srd_slots: rand_bool(rng),
        attr_table_on: rand_bool(rng),
        attr_table_retired: rand_bool(rng),
    }
}

/// A random [`CbSurfaceGates`], each gate drawn independently.
fn random_cb_gates(rng: &mut Rng) -> CbSurfaceGates {
    CbSurfaceGates {
        pitch_unify: rand_bool(rng),
        pitch_min64: rand_bool(rng),
        size_derive: rand_bool(rng),
        s23_const: rand_bool(rng),
        slot_parity: rand_bool(rng),
        stride_truth: rand_bool(rng),
        pack_wh_legacy: rand_bool(rng),
        cb_geom_hw49: rand_bool(rng),
        pad_256: rand_bool(rng),
        cb_geom_derive: rand_bool(rng),
        viewport_derive: rand_bool(rng),
        rb_swap_fix: rand_u32(rng, 3),
    }
}

/// A random render surface.
fn random_cbuf(rng: &mut Rng) -> PipeFbCbuf {
    PipeFbCbuf {
        base_va: rng.next_u64(),
        width: rand_u32(rng, 1025),
        height: rand_u32(rng, 1025),
        pitch: rand_u32(rng, 0x2001),
        srd_format: rand_u32(rng, u64::from(u32::MAX) + 1),
        size: rand_u32(rng, 0x10_0001),
        is_offscreen: rand_u32(rng, 2),
    }
}

/// A random [`PipeRtBlend`], its factors spanning the full gallium factor range
/// so every captured arm and the uncaptured fallback are reachable.
fn random_rt_blend(rng: &mut Rng) -> PipeRtBlend {
    PipeRtBlend {
        blend_enable: rand_u32(rng, 2),
        rgb_func: rand_u32(rng, 8),
        rgb_src_factor: rand_u32(rng, 27),
        rgb_dst_factor: rand_u32(rng, 27),
        alpha_func: rand_u32(rng, 8),
        alpha_src_factor: rand_u32(rng, 27),
        alpha_dst_factor: rand_u32(rng, 27),
        colormask: rand_u32(rng, 16),
    }
}

/// One random case: every scalar field random, each state pointer randomly
/// present or absent, and every gate drawn independently.
#[expect(
    clippy::too_many_lines,
    reason = "one flat literal that draws every random field of the case, so the draws stay in field order"
)]
fn random_case(rng: &mut Rng) -> Case {
    let rt_num = rand_u32(rng, 9);
    let rt_cbufs = if rng.below(2) == 0 {
        None
    } else {
        Some(std::array::from_fn(|_| random_cbuf(rng)))
    };
    let blend = if rng.below(2) == 0 {
        None
    } else {
        Some(PipeBlend {
            blend_enable: rand_u32(rng, 2),
            rgb_func: rand_u32(rng, 8),
            rgb_src_factor: rand_u32(rng, 27),
            rgb_dst_factor: rand_u32(rng, 27),
            alpha_func: rand_u32(rng, 8),
            alpha_src_factor: rand_u32(rng, 27),
            alpha_dst_factor: rand_u32(rng, 27),
            colormask: rand_u32(rng, 16),
            rt: std::array::from_fn(|_| random_rt_blend(rng)),
            num_rts: rand_u32(rng, 9),
            ..PipeBlend::default()
        })
    };
    let fs_inputs = if rng.below(2) == 0 {
        None
    } else {
        Some(std::array::from_fn(|_| random_fs_input(rng)))
    };
    Case {
        input: MapInput {
            prim: rand_u32(rng, 16),
            num_attrs: rand_u32(rng, 8),
            vertex_count: rand_u32(rng, 64),
            vertices_per_patch: rand_u32(rng, 8),
            start: rand_u32(rng, 64),
            textured: rand_u32(rng, 2),
            arena_va: rng.next_u64(),
            vs_va: rng.next_u64(),
            vs_code_size: rand_u32(rng, 0x1000),
            vs_input_vgprs: rand_u32(rng, 32),
            vs_vgpr_decl: rand_u32(rng, 64),
            vs_sgpr_decl: rand_u32(rng, 64),
            fs_code_size: rand_u32(rng, 0x1000),
            fs_va: rng.next_u64(),
            fs_sgpr_decl: rand_u32(rng, 64),
            fs_vgpr_decl: rand_u32(rng, 64),
            fs_input_ena: rand_u32(rng, 0x1_0000),
            fs_input_addr: rand_u32(rng, 0x1_0000),
            fs_input_vgprs: rand_u32(rng, 32),
            vbo_srd_va: rng.next_u64(),
            rt_num,
            flags: rand_u32(rng, 4),
            fs_vgpr_floor: rand_u32(rng, 0x80),
            fs_inputs,
            num_fs_inputs: rand_u32(rng, 33),
            cbuf: if rng.below(4) == 0 {
                None
            } else {
                Some(random_cbuf(rng))
            },
            viewport: if rng.below(2) == 0 {
                None
            } else {
                Some(random_viewport(rng))
            },
            blend,
            dsa: if rng.below(2) == 0 {
                None
            } else {
                Some(PipeDepthStencil {
                    depth_enabled: rand_u32(rng, 2),
                    depth_writemask: rand_u32(rng, 2),
                    depth_func: rand_u32(rng, 8),
                    ..PipeDepthStencil::default()
                })
            },
            rast: if rng.below(2) == 0 {
                None
            } else {
                Some(PipeRasterizer {
                    cull_face: rand_u32(rng, 4),
                    ..PipeRasterizer::default()
                })
            },
            zbuf: if rng.below(2) == 0 {
                None
            } else {
                Some(PipeFbZbuf {
                    base_va: rng.next_u64(),
                    width: rand_u32(rng, 1025),
                    height: rand_u32(rng, 1025),
                    pitch: rand_u32(rng, 0x2001),
                    srd_format: rand_u32(rng, u64::from(u32::MAX) + 1),
                    size: rand_u32(rng, 0x10_0001),
                })
            },
            rt_cbufs,
            consts: [
                if rng.below(2) == 0 {
                    None
                } else {
                    Some(PipeConst {
                        base_va: rng.next_u64(),
                        size: rand_u32(rng, 0x1000),
                        shader: 0,
                        start_slot: rand_u32(rng, 16),
                    })
                },
                if rng.below(2) == 0 {
                    None
                } else {
                    Some(PipeConst {
                        base_va: rng.next_u64(),
                        size: rand_u32(rng, 0x1000),
                        shader: 1,
                        start_slot: rand_u32(rng, 16),
                    })
                },
            ],
            ..MapInput::default()
        },
        gates: random_apply_gates(rng),
        cb_gates: random_cb_gates(rng),
    }
}

/// The random case set, deterministic from [`RANDOM_SEED`].
fn random_cases() -> Vec<Case> {
    let mut rng = Rng::new(RANDOM_SEED);
    (0..RANDOM_CASE_COUNT)
        .map(|_| random_case(&mut rng))
        .collect()
}

/// One parsed C result: the 128 slot dwords.
#[derive(Debug, PartialEq)]
struct CCase {
    slots: Vec<u32>,
}

/// Generates the C `main` that runs every case and prints one line per case.
fn generate_main(cases: &[Case]) -> String {
    let mut main = String::from(PREAMBLE);
    for (idx, case) in cases.iter().enumerate() {
        main.push_str(&case.c_call(idx));
    }
    main.push_str("    return 0;\n}\n");
    main
}

/// Parses the driver output, one `idx slot-dwords` line per case.
fn parse_results(stdout: &str) -> Result<Vec<CCase>, Box<dyn Error>> {
    let mut results = Vec::new();
    for (line_no, line) in stdout.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split_whitespace();
        let idx: usize = fields
            .next()
            .ok_or("driver line without an index")?
            .parse()
            .map_err(|e| format!("line {line_no}: bad index: {e}"))?;
        if idx != results.len() {
            return Err(format!("line {line_no}: index {idx} out of order").into());
        }
        let mut slots = Vec::new();
        for token in fields {
            let slot = u32::from_str_radix(token, 16)
                .map_err(|e| format!("line {line_no}: bad slot {token}: {e}"))?;
            slots.push(slot);
        }
        if slots.len() != STATE_SLOTS {
            return Err(format!(
                "line {line_no}: {} slots, expected {STATE_SLOTS}",
                slots.len()
            )
            .into());
        }
        results.push(CCase { slots });
    }
    Ok(results)
}

/// One case's comparison: the Rust and C slot arrays agree.
fn compare_one(case: &Case, c: &CCase) -> Result<(), String> {
    let rust = case.rust_call();
    if c.slots.len() != rust.len() {
        return Err(format!(
            "slot count mismatch rust {}, C {}",
            rust.len(),
            c.slots.len()
        ));
    }
    for (idx, (a, b)) in rust.iter().zip(c.slots.iter()).enumerate() {
        if a != b {
            return Err(format!("slot {idx} mismatch rust {a:#010x}, C {b:#010x}"));
        }
    }
    Ok(())
}

/// Compares the Rust and C results case by case, returning the number of
/// mismatching cases.
fn compare(cases: &[Case], c_results: &[CCase]) -> Result<usize, Box<dyn Error>> {
    if c_results.len() != cases.len() {
        return Err(format!(
            "the driver produced {} results for {} cases",
            c_results.len(),
            cases.len()
        )
        .into());
    }
    let mut mismatches = 0;
    for (idx, case) in cases.iter().enumerate() {
        if let Err(detail) = compare_one(case, &c_results[idx]) {
            mismatches += 1;
            eprintln!("  MISMATCH case {idx}: {detail}, case {case:?}");
        }
    }
    eprintln!(
        "apply-difftest: {}/{} cases match",
        cases.len() - mismatches,
        cases.len()
    );
    Ok(mismatches)
}

/// Builds the C driver for `cases`, runs it and parses its output. The caller owns
/// the returned directory: the harness keeps it on a mismatch so the generated C
/// can be inspected.
fn build_and_run(
    cases: &[Case],
    paths: &crate::Paths,
) -> Result<(Vec<CCase>, PathBuf), Box<dyn Error>> {
    let main_src = generate_main(cases);
    let dir = paths
        .workspace
        .join("target/apply-difftest")
        .join(format!("all-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::create_dir_all(dir.join("util"))?;
    std::fs::write(dir.join("main.c"), &main_src)?;
    std::fs::write(dir.join("util/u_debug.h"), STUB_U_DEBUG_H)?;
    let bin_path = dir.join("driver");

    let state_map_dir = paths.repo.join(STATE_MAP_DIR);
    let state_map_c = state_map_dir.join("lg1xx_state_map.c");
    let state_c = state_map_dir.join("lg1xx_state.c");
    let compile = Command::new(crate::HOST_CC)
        .args(["-std=c11", "-DNDEBUG"])
        .arg("-I")
        .arg(&state_map_dir)
        .arg("-I")
        .arg(&dir)
        .arg(dir.join("main.c"))
        .arg(&state_c)
        .arg(&state_map_c)
        .arg("-o")
        .arg(&bin_path)
        .output()?;
    if !compile.status.success() {
        return Err(format!(
            "cc failed to build the apply differential driver. The generated C is at {}. \
             cc said: {}",
            dir.display(),
            String::from_utf8_lossy(&compile.stderr)
        )
        .into());
    }

    let ran = Command::new(&bin_path).output()?;
    if !ran.status.success() {
        return Err(format!(
            "the apply differential driver exited with {}. The generated C is at {}",
            ran.status,
            dir.display()
        )
        .into());
    }
    let c_results = parse_results(&String::from_utf8_lossy(&ran.stdout))?;
    Ok((c_results, dir))
}

/// Builds, runs and compares the apply differential harness. Wired into
/// `cargo xtask ci`.
pub(crate) fn run(paths: &crate::Paths) -> Result<(), Box<dyn Error>> {
    let mut cases = base_cases();
    cases.extend(random_cases());
    let (c_results, dir) = build_and_run(&cases, paths)?;
    let mismatches = compare(&cases, &c_results)
        .map_err(|err| format!("{err}. The generated C is at {}", dir.display()))?;
    if mismatches > 0 {
        return Err(format!(
            "{mismatches} of {} cases mismatch. The generated C is at {}",
            cases.len(),
            dir.display()
        )
        .into());
    }
    drop(std::fs::remove_dir_all(&dir));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A capture case for the comparison side of a test.
    fn capture_case() -> Case {
        Case {
            input: MapInput {
                prim: 4,
                num_attrs: 1,
                vertex_count: 3,
                ..MapInput::default()
            },
            gates: ApplyGates::default(),
            cb_gates: CbSurfaceGates::default(),
        }
    }

    #[test]
    fn compare_one_passes_on_matching_slots() {
        let case = capture_case();
        let slots = case.rust_call();
        let c = CCase {
            slots: slots.to_vec(),
        };
        assert!(compare_one(&case, &c).is_ok());
    }

    #[test]
    fn compare_one_fails_on_a_slot_mismatch() {
        let case = capture_case();
        let mut slots = case.rust_call();
        slots[STATE_SLOTS - 1] ^= 1;
        let c = CCase {
            slots: slots.to_vec(),
        };
        assert!(compare_one(&case, &c).is_err());
    }

    #[test]
    fn compare_one_fails_on_a_slot_count_mismatch() {
        let case = capture_case();
        let c = CCase {
            slots: vec![0; STATE_SLOTS - 1],
        };
        assert!(compare_one(&case, &c).is_err());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one comparison per gate, thirty-three gates"
    )]
    fn every_gate_is_driven_off_default() {
        // Every gate reaches a non-default value in at least one case, so a gate
        // no case exercises is a coverage gap. The random cases drive each gate,
        // and the base cases anchor the key branches. The set can only hold the
        // distinct field names, so its size equals the gate count exactly when
        // every gate is driven off default.
        let mut cases = base_cases();
        cases.extend(random_cases());
        let apply_default = ApplyGates::default();
        let cb_default = CbSurfaceGates::default();
        let mut apply_off = std::collections::BTreeSet::new();
        let mut cb_off = std::collections::BTreeSet::new();
        for case in &cases {
            let g = &case.gates;
            if g.slot86_reset != apply_default.slot86_reset {
                apply_off.insert("slot86_reset");
            }
            if g.test_s10 != apply_default.test_s10 {
                apply_off.insert("test_s10");
            }
            if g.test_slot68_bit11 != apply_default.test_slot68_bit11 {
                apply_off.insert("test_slot68_bit11");
            }
            if g.spi_input_map != apply_default.spi_input_map {
                apply_off.insert("spi_input_map");
            }
            if g.fs_head_legacy != apply_default.fs_head_legacy {
                apply_off.insert("fs_head_legacy");
            }
            if g.fs_head_raise_only != apply_default.fs_head_raise_only {
                apply_off.insert("fs_head_raise_only");
            }
            if g.fs_head_from_carriers != apply_default.fs_head_from_carriers {
                apply_off.insert("fs_head_from_carriers");
            }
            if g.slot96_from_attrs != apply_default.slot96_from_attrs {
                apply_off.insert("slot96_from_attrs");
            }
            if g.test_slot96_val != apply_default.test_slot96_val {
                apply_off.insert("test_slot96_val");
            }
            if g.slot32_legacy != apply_default.slot32_legacy {
                apply_off.insert("slot32_legacy");
            }
            if g.cb_offscreen_surf != apply_default.cb_offscreen_surf {
                apply_off.insert("cb_offscreen_surf");
            }
            if g.cb_display_linear != apply_default.cb_display_linear {
                apply_off.insert("cb_display_linear");
            }
            if g.present_linear_cb != apply_default.present_linear_cb {
                apply_off.insert("present_linear_cb");
            }
            if g.slot21_22_legacy != apply_default.slot21_22_legacy {
                apply_off.insert("slot21_22_legacy");
            }
            if g.test_ia_s45_arena != apply_default.test_ia_s45_arena {
                apply_off.insert("test_ia_s45_arena");
            }
            if g.rt_num_bits != apply_default.rt_num_bits {
                apply_off.insert("rt_num_bits");
            }
            if g.clear_ia_bit22 != apply_default.clear_ia_bit22 {
                apply_off.insert("clear_ia_bit22");
            }
            if g.rt_blend_slots != apply_default.rt_blend_slots {
                apply_off.insert("rt_blend_slots");
            }
            if g.rt_cb_srd_slots != apply_default.rt_cb_srd_slots {
                apply_off.insert("rt_cb_srd_slots");
            }
            if g.attr_table_on != apply_default.attr_table_on {
                apply_off.insert("attr_table_on");
            }
            if g.attr_table_retired != apply_default.attr_table_retired {
                apply_off.insert("attr_table_retired");
            }
            let c = &case.cb_gates;
            if c.pitch_unify != cb_default.pitch_unify {
                cb_off.insert("pitch_unify");
            }
            if c.pitch_min64 != cb_default.pitch_min64 {
                cb_off.insert("pitch_min64");
            }
            if c.size_derive != cb_default.size_derive {
                cb_off.insert("size_derive");
            }
            if c.s23_const != cb_default.s23_const {
                cb_off.insert("s23_const");
            }
            if c.slot_parity != cb_default.slot_parity {
                cb_off.insert("slot_parity");
            }
            if c.stride_truth != cb_default.stride_truth {
                cb_off.insert("stride_truth");
            }
            if c.pack_wh_legacy != cb_default.pack_wh_legacy {
                cb_off.insert("pack_wh_legacy");
            }
            if c.cb_geom_hw49 != cb_default.cb_geom_hw49 {
                cb_off.insert("cb_geom_hw49");
            }
            if c.pad_256 != cb_default.pad_256 {
                cb_off.insert("pad_256");
            }
            if c.cb_geom_derive != cb_default.cb_geom_derive {
                cb_off.insert("cb_geom_derive");
            }
            if c.viewport_derive != cb_default.viewport_derive {
                cb_off.insert("viewport_derive");
            }
            if c.rb_swap_fix != cb_default.rb_swap_fix {
                cb_off.insert("rb_swap_fix");
            }
        }
        assert_eq!(
            apply_off.len(),
            21,
            "an apply gate is never driven off default"
        );
        assert_eq!(
            cb_off.len(),
            12,
            "a cb-surface gate is never driven off default"
        );
    }

    #[test]
    fn random_cases_are_deterministic() {
        let a = random_cases();
        let b = random_cases();
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b.iter()) {
            assert_eq!(format!("{x:?}"), format!("{y:?}"));
        }
    }
}
