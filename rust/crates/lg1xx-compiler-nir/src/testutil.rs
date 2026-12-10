//! Hand-built NIR fixtures for the cargo tests.
//!
//! Real NIR is built through ralloc and the NIR builder, neither of which the
//! cargo tests link, so the tests hand-build the `repr(C)` binding structs and
//! wire the linked lists over the frozen layouts. That is possible because the
//! `exec_node` is the first field of every `exec_list` container and the
//! use-list walk recovers each `nir_src` from `use_link` at its pinned offset.
//! The fixtures leak their heap nodes, which is sound for the test
//! process lifetime. See the `nir` module docs for the `exec_list` convention.
//!
//! Most wiring is forward-only: the walk under test (`ExecListIter`,
//! `body_is_empty`, `body_is_singular`, and the `nir::iter_uses` use-list walk)
//! reads only `next` pointers, so those fixtures set the forward chain and the
//! tail sentinel. The `exec_list` fixtures wire `exec_list` linked lists and the
//! use-list fixtures wire a `nir_def.uses` `list_head` list. `wire_doubly` also
//! writes the `prev` pointers to real nodes, the shape `exec_list_push_tail`
//! builds, because the backward reads the control-flow code (`nir_cf_node_prev`,
//! `exec_list_last`) and the divergence analysis run. `wire_forward`,
//! `wire_empty` and `wire_uses` set only `next`.

use lg1xx_nir_bindings::generated::{
    exec_list, exec_node, list_head, mesa_shader_stage, mesa_shader_stage_MESA_SHADER_FRAGMENT,
    mesa_shader_stage_MESA_SHADER_VERTEX, nir_alu_instr, nir_alu_src, nir_block,
    nir_cf_node_type_nir_cf_node_block, nir_cf_node_type_nir_cf_node_function, nir_const_value,
    nir_def, nir_function, nir_function_impl, nir_instr, nir_instr_type,
    nir_instr_type_nir_instr_type_alu, nir_instr_type_nir_instr_type_intrinsic,
    nir_instr_type_nir_instr_type_load_const, nir_instr_type_nir_instr_type_tex,
    nir_intrinsic_instr, nir_intrinsic_op, nir_intrinsic_op_nir_intrinsic_load_input,
    nir_intrinsic_op_nir_intrinsic_load_interpolated_input,
    nir_intrinsic_op_nir_intrinsic_load_uniform, nir_intrinsic_op_nir_intrinsic_store_output,
    nir_intrinsic_op_nir_intrinsic_terminate_if, nir_load_const_instr, nir_op, nir_shader, nir_src,
    nir_tex_instr, nir_tex_src, nir_tex_src_type_nir_tex_src_coord, nir_texop,
};

/// Leak a default-constructed `T` after running `f` over it, and return a
/// static reference. The test process outlives the walk, so the pointers the
/// fixture wires stay valid. The bindings' `Default` zero-fills only the
/// first byte, so the fixtures rely on fresh heap pages reading as zero.
/// `RUST_PORT.md` owns the gen-nir watch item for the fix.
pub(crate) fn leak_with<T: Default>(f: impl FnOnce(&mut T)) -> &'static mut T {
    let mut t = Box::new(T::default());
    f(&mut t);
    Box::leak(t)
}

/// Wire `list` to iterate `nodes` in order. The walk under test reads only
/// `next` pointers, so the fixture wires the forward chain and the tail
/// sentinel. Every reference addresses live 'static fixture heap, so the
/// wiring is plain safe field writes.
pub(crate) fn wire_forward(list: &mut exec_list, nodes: &mut [&mut exec_node]) {
    assert!(!nodes.is_empty());
    let n = nodes.len();
    for i in 0..n {
        let next: &mut exec_node = if i + 1 < n {
            &mut *nodes[i + 1]
        } else {
            &mut list.tail_sentinel
        };
        nodes[i].next = std::ptr::from_mut(next);
    }
    list.head_sentinel.next = std::ptr::from_mut(&mut *nodes[0]);
    list.tail_sentinel.next = std::ptr::null_mut();
}

/// Wire `list` as a well-formed empty body: the head sentinel's `next` points
/// at the tail sentinel, the shape an empty `exec_list` built by the C++
/// `exec_list_make_empty` has.
pub(crate) fn wire_empty(list: &mut exec_list) {
    list.head_sentinel.next = std::ptr::from_mut(&mut list.tail_sentinel);
}

/// Wire `list` doubly linked over `nodes`, the shape `exec_list_push_tail`
/// builds: the head's `next` is the first node, the tail's `next` is NULL, the
/// tail's `prev` is the last node, the head's `prev` is NULL, and every node's
/// `prev` is the node before it or the head sentinel. The backward reads the
/// control-flow code runs (`nir_cf_node_prev`, `exec_list_last`, and the
/// divergence analysis) read the `prev` chain, which [`wire_forward`] leaves
/// unset because the forward-only walks under test never read it.
pub(crate) fn wire_doubly(list: &mut exec_list, nodes: &mut [&mut exec_node]) {
    assert!(!nodes.is_empty());
    let n = nodes.len();
    for i in 0..n {
        let next: &mut exec_node = if i + 1 < n {
            &mut *nodes[i + 1]
        } else {
            &mut list.tail_sentinel
        };
        nodes[i].next = std::ptr::from_mut(next);
        let prev: &mut exec_node = if i == 0 {
            &mut list.head_sentinel
        } else {
            &mut *nodes[i - 1]
        };
        nodes[i].prev = std::ptr::from_mut(prev);
    }
    list.head_sentinel.next = std::ptr::from_mut(&mut *nodes[0]);
    list.head_sentinel.prev = std::ptr::null_mut();
    list.tail_sentinel.next = std::ptr::null_mut();
    list.tail_sentinel.prev = std::ptr::from_mut(&mut *nodes[n - 1]);
}

/// Point a block's `predecessors` dynarray at `preds`, the shape `nir_add_pred`
/// builds: `data` addresses a contiguous array of `nir_block *` and `size` is its
/// byte length. The array is a leaked boxed-slice copy of `preds`, so `data`
/// stays valid for the test process lifetime and the pointers in it address the
/// leaked fixture blocks the caller passes. `block_num_preds` reads
/// `size / sizeof(nir_block *)` and `loop_preheader` reads `data` as that many
/// `nir_block *`, the same read `nir_foreach_pred` makes (`nir.h:3642`).
pub(crate) fn wire_preds(block: &mut nir_block, preds: &[*mut nir_block]) {
    let leaked: &'static mut [*mut nir_block] = Box::leak(preds.to_vec().into_boxed_slice());
    block.predecessors.data = leaked.as_mut_ptr().cast::<::std::os::raw::c_void>();
    block.predecessors.size =
        u32::try_from(size_of_val(preds)).expect("the test pred count fits a u32");
    block.predecessors.capacity = block.predecessors.size;
}

/// Leaks a fresh entrypoint shader, function and impl at the given stage and
/// wires the shader's functions list forward-only, the caller wires the impl
/// body.
///
/// The shader comes back mutable because `select_nir` runs the divergence
/// analysis, which writes divergent and loop flags into the impl in place. The
/// shader, the function and the impl are three separate leaks, so the shader
/// and the impl are independent `&'static mut` references over distinct
/// allocations even though the impl is reachable from the shader through the
/// function's `impl_` pointer.
fn leak_entrypoint(
    stage: mesa_shader_stage,
) -> (&'static mut nir_shader, &'static mut nir_function_impl) {
    let shader = leak_with(|s: &mut nir_shader| {
        s.info.set_stage(stage);
    });
    let func = leak_with(|f: &mut nir_function| {
        f.is_entrypoint = true;
    });
    // The impl's cf_node is the function root the control-flow tree hangs off,
    // so nir_cf_node_cf_tree_first and the iter_blocks walk dispatch it as a
    // function node and read its body, the shape a real nir_function_impl
    // carries. A zeroed cf_node would read type block and miswalk.
    let impl_ = leak_with(|i: &mut nir_function_impl| {
        i.cf_node.type_ = nir_cf_node_type_nir_cf_node_function;
    });
    func.impl_ = std::ptr::from_mut(impl_);
    wire_forward(&mut shader.functions, &mut [&mut func.node]);
    (shader, impl_)
}

/// A shader with one entrypoint function and its impl, the functions list wired
/// forward-only. Returns the shader and the impl, whose body the caller wires
/// (empty, one block, or more).
pub(crate) fn entrypoint_shader() -> (&'static mut nir_shader, &'static mut nir_function_impl) {
    leak_entrypoint(mesa_shader_stage_MESA_SHADER_VERTEX)
}

/// An entrypoint fragment shader, the same shape as [`entrypoint_shader`] with
/// `info.stage` set to `MESA_SHADER_FRAGMENT`, so `select_nir` reads `is_fs`.
/// Returns the shader and the impl, whose body the caller wires.
pub(crate) fn entrypoint_shader_fs() -> (&'static mut nir_shader, &'static mut nir_function_impl) {
    leak_entrypoint(mesa_shader_stage_MESA_SHADER_FRAGMENT)
}

/// An empty block, its `cf_node` type set to block, its `instr_list` zeroed.
pub(crate) fn block() -> &'static mut nir_block {
    leak_with(|b: &mut nir_block| {
        b.cf_node.type_ = nir_cf_node_type_nir_cf_node_block;
    })
}

/// A bare instruction with only its type set, for the walk paths that read only
/// `type_` (the skip and unsupported-type arms).
pub(crate) fn instr(typ: nir_instr_type) -> &'static mut nir_instr {
    leak_with(|i: &mut nir_instr| {
        i.type_ = typ;
    })
}

pub(crate) fn intrinsic_fixture(op: nir_intrinsic_op) -> &'static mut nir_intrinsic_instr {
    leak_with(|p: &mut nir_intrinsic_instr| {
        p.instr.type_ = nir_instr_type_nir_instr_type_intrinsic;
        p.intrinsic = op;
    })
}

pub(crate) fn alu_fixture(op: nir_op) -> &'static mut nir_alu_instr {
    leak_with(|p: &mut nir_alu_instr| {
        p.instr.type_ = nir_instr_type_nir_instr_type_alu;
        p.op = op;
    })
}

pub(crate) fn tex_fixture(op: nir_texop) -> &'static mut nir_tex_instr {
    leak_with(|p: &mut nir_tex_instr| {
        p.instr.type_ = nir_instr_type_nir_instr_type_tex;
        p.op = op;
    })
}

/// A `nir_tex_instr` for `op` whose `src[0]` carries the coord def, the shape a
/// `nir_texop_tex` or `nir_texop_txf` carries, a vec2 (u, v) coordinate at
/// src[0]. `num_srcs` is 1 and `coord_components` 2, set for fixture realism.
/// The caller keeps the coord def alive, the fixtures leak, for as long as the
/// returned instruction is read.
pub(crate) fn tex_coord_fixture(
    op: nir_texop,
    coord_def: *mut nir_def,
) -> &'static mut nir_tex_instr {
    let src = leak_with(|s: &mut nir_tex_src| {
        s.src.ssa = coord_def;
        s.src_type = nir_tex_src_type_nir_tex_src_coord;
    });
    leak_with(|p: &mut nir_tex_instr| {
        p.instr.type_ = nir_instr_type_nir_instr_type_tex;
        p.op = op;
        p.num_srcs = 1;
        p.coord_components = 2;
        p.src = std::ptr::from_mut(src);
    })
}

/// Leak a `T` with `count` trailing `E` values placed immediately after the
/// struct, the layout a binding struct with an `__IncompleteArrayField` uses:
/// the array field sits at offset `size_of::<T>()`, so the trailing values start
/// there and the struct's array field reads them. That equality is
/// layout-dependent, holding while `T` adds no padding past the array alignment,
/// which is true for the binding structs used here. The allocation is zeroed and
/// the struct reference is `'static` like [`leak_with`], and `fill` sets the
/// struct fields and the trailing values.
///
/// # Panics
///
/// Panics when `size_of::<T>()` is not a multiple of `align_of::<E>()`, which
/// would put the trailing values at an offset the array field cannot address,
/// or when the zeroed allocation fails.
pub(crate) fn leak_with_tail<T, E>(
    count: usize,
    fill: impl FnOnce(&mut T, &mut [E]),
) -> &'static mut T {
    assert_eq!(
        size_of::<T>() % align_of::<E>(),
        0,
        "the flexible-array offset is not aligned to the element"
    );
    let layout = std::alloc::Layout::from_size_align(
        size_of::<T>() + count * size_of::<E>(),
        align_of::<T>().max(align_of::<E>()),
    )
    .expect("a non-zero size and a power-of-two alignment form a valid layout");
    // SAFETY: the layout is valid and non-zero sized, and alloc_zeroed returns
    // either a valid aligned pointer or NULL, which the assert below rejects.
    let base = unsafe { std::alloc::alloc_zeroed(layout) };
    assert!(!base.is_null(), "the zeroed allocation failed");
    // SAFETY: base points at a zeroed allocation of the layout's size and
    // alignment, so this dereference yields the struct reference at offset 0,
    // within the allocation, leaked for the test process lifetime.
    let struct_ref: &'static mut T = unsafe { &mut *base.cast::<T>() };
    // SAFETY: base points at the zeroed allocation, whose layout reserves count
    // size_of::<E>() bytes after the struct, so base.add(size_of::<T>()) lands
    // within that allocation.
    let tail_ptr: *mut E = unsafe { base.add(size_of::<T>()).cast::<E>() };
    // SAFETY: tail_ptr is the in-allocation pointer from the step above and the
    // alignment assert keeps it aligned to E, so this slice is valid for count
    // elements.
    let tail: &mut [E] = unsafe { std::slice::from_raw_parts_mut(tail_ptr, count) };
    fill(&mut *struct_ref, tail);
    struct_ref
}

/// A `nir_load_const_instr` whose flexible `value` array holds `values` as
/// `nir_const_value.u32_`, and whose `def.num_components` is the count, the
/// length the `def_const_bits` `value` reads bound by.
pub(crate) fn load_const_fixture(values: &[u32]) -> &'static mut nir_load_const_instr {
    leak_with_tail(
        values.len(),
        |p: &mut nir_load_const_instr, tail: &mut [nir_const_value]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_load_const;
            p.def.num_components =
                u8::try_from(values.len()).expect("the test value count fits a u8");
            for (slot, value) in tail.iter_mut().zip(values) {
                // Writing a union field fully initializes it, so this is safe.
                // u32_ is the member the C reads back as value[i].u32.
                slot.u32_ = *value;
            }
        },
    )
}

/// A `nir_alu_instr` for a `vec2`..`vec4` op whose flexible `src` array holds one
/// source per entry of `src_defs`, each with `src.swizzle[0] = swizzle` and
/// `src.src.ssa` pointing at the supplied def, and whose `def.num_components` is
/// the source count, the length the `def_const_bits` `src` reads bound by. The
/// caller keeps the defs alive, the fixtures leak, for as long as the returned
/// instruction is read.
pub(crate) fn alu_vec_fixture(
    op: nir_op,
    src_defs: &[*mut nir_def],
    swizzle: u8,
) -> &'static mut nir_alu_instr {
    leak_with_tail(
        src_defs.len(),
        |p: &mut nir_alu_instr, tail: &mut [nir_alu_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_alu;
            p.op = op;
            p.def.num_components =
                u8::try_from(src_defs.len()).expect("the test source count fits a u8");
            for (slot, def) in tail.iter_mut().zip(src_defs) {
                slot.src.ssa = *def;
                slot.swizzle[0] = swizzle;
            }
        },
    )
}

/// A `nir_intrinsic_instr` for `store_output` with `const_index[2]` the write
/// mask and `const_index[3]` the component, the slots the generated `index_map`
/// maps `NIR_INTRINSIC_WRITE_MASK` and `NIR_INTRINSIC_COMPONENT` to, and
/// `src[0].ssa` the value def. `store_output` carries two sources, only
/// `src[0]` is read, and the fixture leaves `src[1]` zeroed. The `io_semantics`
/// location word stays zero, use [`store_output_fixture_with_location`] to set it.
pub(crate) fn store_output_fixture(
    write_mask: u32,
    component: u32,
    value_def: *mut nir_def,
) -> &'static mut nir_intrinsic_instr {
    store_output_fixture_with_location(write_mask, component, value_def, 0)
}

/// A `store_output` fixture that also writes `const_index[5]`, the `io_semantics`
/// location word, the slot the generated `index_map` maps
/// `NIR_INTRINSIC_IO_SEMANTICS` (flag 47) to, 1-based slot 6. The export path
/// reads the semantic location (`gl_frag_result` or `gl_varying_slot`) from the low
/// 7 bits of this word through `intrinsic_io_semantics_location`. The layout is
/// otherwise identical to [`store_output_fixture`], the two share one body so a
/// slot change lands in one place.
pub(crate) fn store_output_fixture_with_location(
    write_mask: u32,
    component: u32,
    value_def: *mut nir_def,
    location: u32,
) -> &'static mut nir_intrinsic_instr {
    leak_with_tail(2, |p: &mut nir_intrinsic_instr, tail: &mut [nir_src]| {
        p.instr.type_ = nir_instr_type_nir_instr_type_intrinsic;
        p.intrinsic = nir_intrinsic_op_nir_intrinsic_store_output;
        p.const_index[2] = i32::try_from(write_mask).expect("the test write mask fits an i32");
        p.const_index[3] = i32::try_from(component).expect("the test component fits an i32");
        p.const_index[5] = i32::try_from(location).expect("the test location fits an i32");
        tail[0].ssa = value_def;
    })
}

/// A `nir_intrinsic_instr` for `load_input` with `const_index[0]` the base,
/// the attribute location, and `const_index[2]` the component. The two slots
/// are the ones the generated `index_map` row for `load_input` maps
/// `NIR_INTRINSIC_BASE` and `NIR_INTRINSIC_COMPONENT` to, and they differ from
/// `store_output`, whose component sits at slot 4, so the fixture writes the
/// slots this intrinsic's own accessors read. `load_input` carries no value
/// source in the synthesized-NIR shape the VS attribute pre-scan and the fetch
/// walk read, so the fixture leaves the source array empty.
pub(crate) fn load_input_fixture(base: u32, component: u32) -> &'static mut nir_intrinsic_instr {
    leak_with_tail(0, |p: &mut nir_intrinsic_instr, _tail: &mut [nir_src]| {
        p.instr.type_ = nir_instr_type_nir_instr_type_intrinsic;
        p.intrinsic = nir_intrinsic_op_nir_intrinsic_load_input;
        p.const_index[0] = i32::try_from(base).expect("the test base fits an i32");
        p.const_index[2] = i32::try_from(component).expect("the test component fits an i32");
    })
}

/// A `nir_intrinsic_instr` for `load_interpolated_input` with `const_index[0]`
/// the base, the attribute location, and `const_index[1]` the component. These
/// are the slots the generated `index_map` row for `load_interpolated_input`
/// maps `NIR_INTRINSIC_BASE` and `NIR_INTRINSIC_COMPONENT` to. This component
/// slot, 2, is neither the `load_input` slot 3 the fixture above writes nor the
/// `store_output` slot 4, so the fixture writes the slots this intrinsic's own
/// accessors read. It carries no value source in the synthesized-NIR shape the
/// interpolation walk reads, so the fixture leaves the source array empty.
pub(crate) fn load_interpolated_input_fixture(
    base: u32,
    component: u32,
) -> &'static mut nir_intrinsic_instr {
    leak_with_tail(0, |p: &mut nir_intrinsic_instr, _tail: &mut [nir_src]| {
        p.instr.type_ = nir_instr_type_nir_instr_type_intrinsic;
        p.intrinsic = nir_intrinsic_op_nir_intrinsic_load_interpolated_input;
        p.const_index[0] = i32::try_from(base).expect("the test base fits an i32");
        p.const_index[1] = i32::try_from(component).expect("the test component fits an i32");
    })
}

/// A `nir_intrinsic_instr` for `load_uniform` with `const_index[1]` the base, the
/// slot the generated `index_map` row for `load_uniform` maps
/// `NIR_INTRINSIC_BASE` to, which differs from `load_input` whose base sits at
/// slot 0, so the fixture writes the slot this intrinsic's own `intrinsic_base`
/// reads. `src[0]` carries `offset_def`, the column-offset source the
/// T-UNIFORM-OFFSET-FIX reads through `nir_src_as_const_value`. Pass a
/// [`load_const_fixture`] def for a static offset or a null pointer for the
/// dynamic case the C++ falls back on. The source array holds one `nir_src`.
pub(crate) fn load_uniform_fixture(
    base: u32,
    offset_def: *mut nir_def,
) -> &'static mut nir_intrinsic_instr {
    leak_with_tail(1, |p: &mut nir_intrinsic_instr, tail: &mut [nir_src]| {
        p.instr.type_ = nir_instr_type_nir_instr_type_intrinsic;
        p.intrinsic = nir_intrinsic_op_nir_intrinsic_load_uniform;
        p.const_index[1] = i32::try_from(base).expect("the test base fits an i32");
        tail[0].ssa = offset_def;
    })
}

/// The address of an instruction as the `uintptr_t` a `nir_src::_parent`
/// stores, the parent NIR records with `nir_src_set_use_instr`
/// (`nir.h:1186`). NIR stores the using instruction or if pointer here with the
/// low bit as the if tag, so for an instruction parent this is the raw address
/// with the tag bit clear, which `nir_src_is_if` reads as false. The
/// pointer-to-integer conversion has no `try_from` counterpart, so this is the
/// one `as`-cast the use-list wiring needs, and the workspace denies `as`
/// conversions, so it carries an expect for it.
#[must_use]
pub(crate) fn instr_parent(addr: *mut nir_instr) -> usize {
    #[expect(
        clippy::as_conversions,
        reason = "nir_src::_parent stores the using nir_instr address as a uintptr_t (nir.h nir_src_set_use_instr), and a pointer-to-integer conversion has no try_from counterpart, so this single as-cast is the faithful parent store"
    )]
    let parent = addr as usize;
    parent
}

/// A `nir_intrinsic_instr` for `terminate_if` whose `src[0]` carries the
/// discard condition def, the shape a `terminate_if` carries: one source, the
/// condition. The fixture sets `src[0].ssa` to `cond_def` and `src[0]._parent`
/// to the intrinsic's own address, the parent NIR records with
/// `nir_src_set_use_instr`, so `nir_src_use_instr` recovers this instruction
/// from the condition's use list. The source array holds one `nir_src`.
pub(crate) fn terminate_if_fixture(cond_def: *mut nir_def) -> &'static mut nir_intrinsic_instr {
    leak_with_tail(1, |p: &mut nir_intrinsic_instr, tail: &mut [nir_src]| {
        p.instr.type_ = nir_instr_type_nir_instr_type_intrinsic;
        p.intrinsic = nir_intrinsic_op_nir_intrinsic_terminate_if;
        tail[0].ssa = cond_def;
        // The _parent is this intrinsic's own address, the instruction the
        // condition's use belongs to. nir_instr sits at the struct base, so the
        // cast to nir_instr is a pointer cast, not an as-conversion.
        tail[0]._parent = instr_parent(std::ptr::from_mut(p).cast::<nir_instr>());
    })
}

/// Wire a def's use list (`nir_def.uses`, a kernel `list_head` circular list)
/// over the using `nir_src` objects in `uses`, the shape `nir_foreach_use`
/// (`nir.h:1212`) reads. Each use's `use_link` chains into the def's circular
/// list, the last use linking back to the def sentinel, the shape the C++
/// `list_addtail` builds. The walk under test (`nir::iter_uses`) reads only
/// `next` pointers, so this wires the forward chain and the closing link. The
/// `_parent` and `ssa` fields of each use belong to the fixture that created
/// the using instruction, not to this wiring. The raw-pointer writes below keep
/// the list links alive across the loop without overlapping borrows of `uses`.
///
/// # Panics
///
/// Panics when `uses` is empty, since an empty use list needs no wiring and the
/// caller leaves the def zeroed for the walk to yield nothing.
pub(crate) fn wire_uses(def: &mut nir_def, uses: &mut [&mut nir_src]) {
    assert!(!uses.is_empty(), "an empty use list needs no wiring");
    // The use_link addresses, as raw pointers, so the wiring below writes the
    // next links through them without holding overlapping mutable borrows.
    let links: Vec<*mut list_head> = uses
        .iter_mut()
        .map(|src| std::ptr::from_mut(&mut src.use_link))
        .collect();
    let head: *mut list_head = std::ptr::from_mut(&mut def.uses);
    let n = links.len();
    for i in 0..n {
        let link: *mut list_head = links[i];
        let next: *mut list_head = if i + 1 < n { links[i + 1] } else { head };
        // SAFETY: link addresses a use_link inside a live nir_src the caller
        // owns for the test process lifetime, so writing its next pointer yields
        // the next use's link or the def sentinel, the circular list shape.
        unsafe { (*link).next = next };
    }
    // SAFETY: head addresses the def's uses list_head, the sentinel the last use
    // links back to, so writing its next yields the first use's link.
    unsafe { (*head).next = links[0] };
}

/// The `nir_src` of the `idx`-th source of a leaked ALU instruction, for
/// use-list wiring. `alu_vec_fixture` leaves each source's `_parent` zeroed, so
/// a consumer that `sole_cond_consumer` inspects needs [`set_alu_parents`] to
/// record it as the source's parent first.
pub(crate) fn alu_src_ref(alu: &mut nir_alu_instr, idx: usize) -> &mut nir_src {
    // SAFETY: the fixture carries at least idx + 1 sources, so the slice stays
    // within the alu instruction allocation.
    let srcs = unsafe { alu.src.as_mut_slice(idx + 1) };
    &mut srcs[idx].src
}

/// The `nir_src` of the `idx`-th source of a leaked intrinsic instruction, for
/// use-list wiring.
pub(crate) fn intrinsic_src_ref(intr: &mut nir_intrinsic_instr, idx: usize) -> &mut nir_src {
    // SAFETY: the fixture carries at least idx + 1 sources, so the slice stays
    // within the intrinsic instruction allocation.
    let srcs = unsafe { intr.src.as_mut_slice(idx + 1) };
    &mut srcs[idx]
}

/// Set each of the first `count` sources of a leaked ALU instruction's `_parent`
/// to the instruction's own address, the parent NIR records with
/// `nir_src_set_use_instr` (`nir.h:1186`), so `nir_src_use_instr` recovers the
/// instruction from each source's use list. The `nir_instr` sits at the struct
/// base, so the cast to `nir_instr` is a pointer cast, not an `as`-conversion.
pub(crate) fn set_alu_parents(alu: &mut nir_alu_instr, count: usize) {
    let parent = instr_parent(std::ptr::from_mut(alu).cast::<nir_instr>());
    // SAFETY: the fixture carries count sources, so the slice stays within the
    // alu instruction allocation.
    for src in unsafe { alu.src.as_mut_slice(count) } {
        src.src._parent = parent;
    }
}
