//! Hand-written traversal and cast surface over the generated NIR bindings.
//!
//! The generated bindings (`lg1xx-nir-bindings`) declare the NIR C structs and
//! the non-inline functions, but not the static inline helpers the isel walk
//! uses: `nir_shader_get_entrypoint`, the `nir_foreach_*` iterators and the
//! `nir_instr_as_*` casts. Bindgen does not emit bodies for static inline
//! functions, so this module ports those helpers, modelled on Mesa's
//! hand-written `src/compiler/rust/nir.rs` wrapper (`RUST_PORT.md` 6.2). It
//! stays on the strict workspace lints like the rest of the hand-written code.
//!
//! # The `exec_list` convention
//!
//! The intrusive doubly-linked lists follow `src/compiler/list.h`: the head
//! sentinel's `prev` is NULL, the tail sentinel's `next` is NULL, and an empty
//! list has the head sentinel's `next` pointing at the tail sentinel. A
//! zeroed `exec_list` (all NULL pointers) is not a well-formed empty list.
//! [`ExecListIter`] treats a NULL `next` as the end, so it yields nothing over
//! a zeroed list instead of dereferencing NULL.
//!
//! # Container recovery
//!
//! [`ExecListIter`] recovers the container from the embedded `exec_node` by
//! casting the node address to the container type. That is sound only because
//! the `exec_node` is the first field of every container traversed here. Each
//! iterator constructor pins that with an `offset_of!` assertion: `nir_instr`,
//! `nir_function` and `nir_cf_node`, and `as_block` pins the `nir_block` that
//! embeds a `nir_cf_node` first.

use std::marker::PhantomData;

use lg1xx_nir_bindings::generated::{
    exec_list, exec_node, list_head, nir_alu_instr, nir_block, nir_cf_node,
    nir_cf_node_type_nir_cf_node_block, nir_cf_node_type_nir_cf_node_function,
    nir_cf_node_type_nir_cf_node_if, nir_cf_node_type_nir_cf_node_loop, nir_def, nir_deref_instr,
    nir_function, nir_function_impl, nir_if, nir_instr, nir_instr_type,
    nir_instr_type_nir_instr_type_alu, nir_instr_type_nir_instr_type_deref,
    nir_instr_type_nir_instr_type_intrinsic, nir_instr_type_nir_instr_type_jump,
    nir_instr_type_nir_instr_type_load_const, nir_instr_type_nir_instr_type_phi,
    nir_instr_type_nir_instr_type_tex, nir_intrinsic_index_flag,
    nir_intrinsic_index_flag_NIR_INTRINSIC_BASE, nir_intrinsic_index_flag_NIR_INTRINSIC_COMPONENT,
    nir_intrinsic_index_flag_NIR_INTRINSIC_IO_SEMANTICS,
    nir_intrinsic_index_flag_NIR_INTRINSIC_WRITE_MASK, nir_intrinsic_instr, nir_jump_instr,
    nir_load_const_instr, nir_loop, nir_phi_instr, nir_phi_src, nir_shader, nir_src, nir_tex_instr,
    nir_undef_instr,
};
use lg1xx_nir_bindings::nir_intrinsics_meta::NIR_INTRINSIC_INDEX_MAP;

/// Iterator over an `exec_list` whose containers each start with an `exec_node`.
///
/// `T` is the container type. Modelled on the `ExecListIter` in Mesa's
/// `src/compiler/rust/nir.rs`, minus the container offset: the node is the
/// first field of `T` here, pinned by the `offset_of!` assertion in each
/// constructor below.
pub(crate) struct ExecListIter<'a, T> {
    node: &'a exec_node,
    _marker: PhantomData<T>,
}

impl<'a, T> ExecListIter<'a, T> {
    /// Start at the head sentinel of `list`.
    fn new(list: &'a exec_list) -> Self {
        Self {
            node: &list.head_sentinel,
            _marker: PhantomData,
        }
    }
}

impl<'a, T: 'a> Iterator for ExecListIter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        // SAFETY: self.node points into a well-formed exec_list, so its next
        // pointer is either NULL (the end) or a valid node. as_ref yields None
        // only for the NULL case.
        let next_node = unsafe { self.node.next.as_ref() }?;
        // The tail sentinel has a NULL next and is not a container.
        if next_node.next.is_null() {
            return None;
        }
        self.node = next_node;
        // SAFETY: the node is the first field of T, pinned by the offset_of!
        // assertion in the constructor, so the node address is the container
        // address. as_ref yields None only for a NULL pointer, which the
        // well-formed list guarantees is not the case here.
        unsafe { std::ptr::from_ref(next_node).cast::<T>().as_ref() }
    }
}

/// The shader's entrypoint function impl, or `None` when no function is the
/// entrypoint. Ported from `nir_shader_get_entrypoint` (`nir.h:4486`), which
/// scans the function list for the first `is_entrypoint` function. The C++
/// asserts the impl is non-null. This returns `None` to reject instead.
///
/// The mutable form the divergence analysis needs: it writes divergent and
/// loop flags into the impl in place, so `select_nir` hands the analysis the
/// impl by mutable reference. The caller's `&mut nir_shader` guarantees the
/// exclusive access that makes the mutable deref sound.
pub(crate) fn entrypoint_mut(nir: &mut nir_shader) -> Option<&mut nir_function_impl> {
    const _: () = assert!(std::mem::offset_of!(nir_function, node) == 0);
    // Locate the entrypoint function and copy its impl pointer out, which ends
    // the shared walk borrow, then hand the impl back mutably.
    let impl_ptr = ExecListIter::<nir_function>::new(&nir.functions)
        .find(|f| f.is_entrypoint)
        .map_or(std::ptr::null_mut(), |f| f.impl_);
    // SAFETY: impl_ptr is NULL, the no-entrypoint case as_mut turns into None,
    // or the impl of the entrypoint function, owned by the shader. The caller
    // holds &mut nir_shader, so the shader and the impl reachable from it are
    // exclusively borrowed and this mutable deref does not alias another live
    // reference.
    unsafe { impl_ptr.as_mut() }
}

/// Whether an `exec_list` holds no nodes. A zeroed `exec_list` (NULL `next`)
/// counts as empty. Ported from `exec_list_is_empty`
/// (`src/compiler/list.h:170`).
#[must_use]
pub(crate) fn exec_list_is_empty(list: &exec_list) -> bool {
    let head_next = list.head_sentinel.next;
    head_next.is_null()
        || std::ptr::eq(
            head_next.cast_const(),
            std::ptr::from_ref(&list.tail_sentinel),
        )
}

/// Whether an `exec_list` holds exactly one node. Ported from
/// `exec_list_is_singular` (`src/compiler/list.h:186`), which is
/// `!is_empty && head.next.next == &tail`.
#[must_use]
pub(crate) fn exec_list_is_singular(list: &exec_list) -> bool {
    if exec_list_is_empty(list) {
        return false;
    }
    // SAFETY: exec_list_is_empty being false means head.next is a real node, not
    // NULL and not the tail sentinel, so reading its next pointer is safe.
    unsafe {
        let first = list.head_sentinel.next;
        std::ptr::eq(
            (*first).next.cast_const(),
            std::ptr::from_ref(&list.tail_sentinel),
        )
    }
}

/// Whether the function impl body has no nodes. A wrapper over
/// [`exec_list_is_empty`] on the impl body.
pub(crate) fn body_is_empty(func_impl: &nir_function_impl) -> bool {
    exec_list_is_empty(&func_impl.body)
}

/// Whether the function impl body has exactly one node. A wrapper over
/// [`exec_list_is_singular`] on the impl body.
pub(crate) fn body_is_singular(func_impl: &nir_function_impl) -> bool {
    exec_list_is_singular(&func_impl.body)
}

/// Iterate the function impl body's control-flow nodes. Ported from the
/// `foreach_list_typed(nir_cf_node, ...)` over `impl->body`
/// (`lg1xx_aco_isel.cpp:4078`).
pub(crate) fn iter_cf_nodes(func_impl: &nir_function_impl) -> ExecListIter<'_, nir_cf_node> {
    iter_cf_nodes_of(&func_impl.body)
}

/// Iterate the control-flow nodes of any `exec_list`, the
/// `foreach_list_typed(nir_cf_node, ...)` over an `if`'s `then_list` or
/// `else_list` (`lg1xx_aco_isel.cpp:3591`, `:3602`). Ported from the same
/// iterator [`iter_cf_nodes`] uses, over a caller-supplied list.
pub(crate) fn iter_cf_nodes_of(list: &exec_list) -> ExecListIter<'_, nir_cf_node> {
    const _: () = assert!(std::mem::offset_of!(nir_cf_node, node) == 0);
    ExecListIter::<nir_cf_node>::new(list)
}

/// Iterate a block's instructions. Ported from `nir_foreach_instr` (`nir.h:3742`).
pub(crate) fn iter_instrs(block: &nir_block) -> ExecListIter<'_, nir_instr> {
    const _: () = assert!(std::mem::offset_of!(nir_instr, node) == 0);
    ExecListIter::<nir_instr>::new(&block.instr_list)
}

/// The instruction as an intrinsic, or `None` when it is not one. Ported from
/// `nir_instr_as_intrinsic`.
pub(crate) fn as_intrinsic(instr: &nir_instr) -> Option<&nir_intrinsic_instr> {
    const _: () = assert!(std::mem::offset_of!(nir_intrinsic_instr, instr) == 0);
    cast_if(instr, nir_instr_type_nir_instr_type_intrinsic)
}

/// The instruction as an ALU instruction, or `None` when it is not one.
/// Ported from `nir_instr_as_alu`.
pub(crate) fn as_alu(instr: &nir_instr) -> Option<&nir_alu_instr> {
    const _: () = assert!(std::mem::offset_of!(nir_alu_instr, instr) == 0);
    cast_if(instr, nir_instr_type_nir_instr_type_alu)
}

/// The instruction as a texture instruction, or `None` when it is not one.
/// Ported from `nir_instr_as_tex`.
pub(crate) fn as_tex(instr: &nir_instr) -> Option<&nir_tex_instr> {
    const _: () = assert!(std::mem::offset_of!(nir_tex_instr, instr) == 0);
    cast_if(instr, nir_instr_type_nir_instr_type_tex)
}

/// The instruction as a `load_const`, or `None` when it is not one. Ported from
/// `nir_instr_as_load_const`.
pub(crate) fn as_load_const(instr: &nir_instr) -> Option<&nir_load_const_instr> {
    const _: () = assert!(std::mem::offset_of!(nir_load_const_instr, instr) == 0);
    cast_if(instr, nir_instr_type_nir_instr_type_load_const)
}

/// Recover the defining instruction of a `nir_def`, the container recovery
/// `nir_def_instr_nonconst` (`nir.h:3191`) performs by hand. Every instruction
/// type embeds its `nir_def` at the same offset, which `nir.h` pins with
/// `static_assert`s, so subtracting that offset from the def address lands on
/// the instruction base. The offset is `offset_of!(nir_undef_instr, def)`.
pub(crate) fn def_instr(def: &nir_def) -> &nir_instr {
    // INFALLIBLE: the assertion pins the shared def offset the arithmetic
    // below relies on, the property the nir.h static_asserts guarantee.
    const DEF_OFFSET: usize = std::mem::offset_of!(nir_undef_instr, def);
    const _: () = assert!(DEF_OFFSET == 40);
    // The arithmetic below recovers the base from any instruction type's def,
    // so every type must embed its def at this offset. This is the cross-type
    // equality nir.h pins with static_asserts on nir_def_instr_nonconst.
    const _: () = assert!(std::mem::offset_of!(nir_alu_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_deref_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_tex_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_intrinsic_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_load_const_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_phi_instr, def) == DEF_OFFSET);
    // SAFETY: def points into a well-formed NIR instruction whose def sits at
    // DEF_OFFSET, pinned above. Subtracting the offset recovers the instruction
    // base, a valid pointer that stays within the instruction's allocation
    // because def is inside it.
    let base = unsafe { std::ptr::from_ref(def).byte_sub(DEF_OFFSET) };
    // SAFETY: base is the instruction base recovered above, pointing at a valid
    // nir_instr within the instruction's allocation, so this dereference yields
    // the instruction reference.
    unsafe { &*base.cast::<nir_instr>() }
}

/// Read one `const_index` slot of an intrinsic through the generated
/// `index_map`, the body shared by the `nir_intrinsic_*` accessors
/// (`nir_intrinsics_indices.h`). `row[flag]` is the 1-based slot, `0` when the
/// intrinsic does not map the flag, which the C asserts away and this rejects.
/// The C accessors return an `int`, so a mapped slot may hold a negative value.
/// This carries the bits as a `u32` pattern rather than dropping them to `None`.
pub(crate) fn intrinsic_index(
    intr: &nir_intrinsic_instr,
    flag: nir_intrinsic_index_flag,
) -> Option<u32> {
    let row = NIR_INTRINSIC_INDEX_MAP.get(usize::try_from(intr.intrinsic).ok()?)?;
    let slot = *row.get(usize::try_from(flag).ok()?)?;
    if slot == 0 {
        return None;
    }
    // INFALLIBLE: slot is nonzero here, so slot - 1 is a valid const_index
    // position below the 9-entry array bound. The C accessors return an `int`,
    // so a mapped slot may be negative. Carry the bits as a `u32` pattern. The
    // B3 legacy walker byte-casts it (`(uint8_t)`, lg1xx_compiler.c:474) and
    // the C++ isel assigns it to a `uint32_t` (lg1xx_aco_isel.cpp:968), both
    // wrapping conversions, so the pattern reproduces each consumer's C read.
    Some(u32::from_ne_bytes(
        intr.const_index[usize::from(slot - 1)].to_ne_bytes(),
    ))
}

/// The `write_mask` `const_index` value, the `nir_intrinsic_write_mask` accessor
/// (`nir_intrinsics_indices.h:54`), which `count_constants` reads for the
/// `store_output` channel mask.
#[must_use]
pub(crate) fn intrinsic_write_mask(intr: &nir_intrinsic_instr) -> Option<u32> {
    intrinsic_index(intr, nir_intrinsic_index_flag_NIR_INTRINSIC_WRITE_MASK)
}

/// The `component` `const_index` value, the `nir_intrinsic_component` accessor
/// (`nir_intrinsics_indices.h:270`), which `count_constants` reads for the
/// `store_output` base component.
#[must_use]
pub(crate) fn intrinsic_component(intr: &nir_intrinsic_instr) -> Option<u32> {
    intrinsic_index(intr, nir_intrinsic_index_flag_NIR_INTRINSIC_COMPONENT)
}

/// The `base` `const_index` value, the `nir_intrinsic_base` accessor
/// (`nir_intrinsics_indices.h:30`), which the VS attribute pre-scan reads for
/// the `load_input` attribute location, the gallium vertex-element slot.
#[must_use]
pub(crate) fn intrinsic_base(intr: &nir_intrinsic_instr) -> Option<u32> {
    intrinsic_index(intr, nir_intrinsic_index_flag_NIR_INTRINSIC_BASE)
}

/// The `io_semantics` `location` of an intrinsic, the low 7 bits of the first
/// `const_index` word the `NIR_INTRINSIC_IO_SEMANTICS` `index_map` slot names.
/// The C++ `nir_intrinsic_io_semantics` (`nir.h`) memcpy's the whole 8-byte
/// `nir_io_semantics` from that slot, but the isel export path reads only
/// `location` (`lg1xx_aco_isel.cpp:2223`, `:2263`), the semantic slot
/// (`gl_varying_slot` or `gl_frag_result`), the first bitfield. The
/// `nir_intrinsics_indices.h` slot for `store_output` is 6, so the location is
/// `const_index[5] & 0x7f`.
#[must_use]
pub(crate) fn intrinsic_io_semantics_location(intr: &nir_intrinsic_instr) -> Option<u32> {
    let row = NIR_INTRINSIC_INDEX_MAP.get(usize::try_from(intr.intrinsic).ok()?)?;
    // INFALLIBLE: nir_intrinsic_index_flag_NIR_INTRINSIC_IO_SEMANTICS is the
    // constant 47, below the 93-entry row, so the get always yields Some.
    let slot =
        *row.get(usize::try_from(nir_intrinsic_index_flag_NIR_INTRINSIC_IO_SEMANTICS).ok()?)?;
    if slot == 0 {
        return None;
    }
    // INFALLIBLE: slot is nonzero, so slot - 1 is a valid const_index position.
    // The location is the low 7 bits of this word, the C++ reads the same word
    // the same way, and the mask keeps the result in 0..=127 even if a high
    // flag bit such as no_validate sets the word's bit 31. The mask clears the
    // sign bit, so the masked word is non-negative and try_from always yields
    // Some, the lint-clean replacement for an `as u32` cast.
    let word = intr.const_index[usize::from(slot - 1)];
    u32::try_from(word & 0x7f).ok()
}

/// The value source def of an intrinsic, `intr->src[0].ssa`, or `None` when
/// `src[0].ssa` is null. It reads one `nir_src`, so the intrinsic must carry at
/// least one source. The callers read it for `store_output`, which always
/// carries a value source, and for `terminate_if`, whose `src[0]` is the discard
/// condition. The C++ reads `src[0].ssa` unchecked and trusts it non-null
/// (`lg1xx_aco_isel.cpp:2902`, `:3324`), this rejects the null.
pub(crate) fn intrinsic_src0_def(intr: &nir_intrinsic_instr) -> Option<&nir_def> {
    // SAFETY: as_slice(1) reads one nir_src from the flexible source array at
    // the struct's src offset. The callers read it for store_output and
    // terminate_if, both of which always carry at least a value source, so the
    // element is within the allocation.
    let src0 = unsafe { intr.src.as_slice(1) }.first()?;
    // SAFETY: src0.ssa is either NULL, which as_ref yields None for, or a
    // pointer to the value def the shader owns for as long as intr.
    unsafe { src0.ssa.as_ref() }
}

/// The const `u32` of a `nir_src` when it reads a `load_const`, the
/// `nir_src_as_const_value` read the uniform-offset fix makes of a `load_uniform`
/// src[0] column offset (`lg1xx_aco_isel.cpp:1375`). `None` when the source is
/// null or its def is not a `load_const`, the dynamic-offset case the C++ falls
/// back to `base * 16` on. The C++ reads the first component, a uniform offset is
/// a scalar const.
pub(crate) fn src_const_u32(src: &nir_src) -> Option<u32> {
    // SAFETY: src.ssa is either NULL, which as_ref yields None for, or a pointer
    // to the def the shader owns for as long as src.
    let def = unsafe { src.ssa.as_ref() }?;
    let lc = as_load_const(def_instr(def))?;
    // SAFETY: lc.value is the flexible array at the end of the load_const, and
    // as_slice(1) reads one nir_const_value from it. A load_const def has at
    // least one component, so the element is within the load_const allocation.
    let values = unsafe { lc.value.as_slice(1) };
    let value = values.first()?;
    // SAFETY: value points at a nir_const_value the load_const wrote, and u32_
    // is the member the C++ reads back as cv->u32 for the uniform offset.
    Some(unsafe { value.u32_ })
}

/// The control-flow node as a block, or `None` when it is an `if` or `loop`.
/// Ported from `nir_cf_node_as_block`.
pub(crate) fn as_block(node: &nir_cf_node) -> Option<&nir_block> {
    if node.type_ == nir_cf_node_type_nir_cf_node_block {
        // INFALLIBLE: the assertion is a compile-time check, it pins that
        // cf_node is the first field of nir_block, the property the cast below
        // relies on.
        const _: () = assert!(std::mem::offset_of!(nir_block, cf_node) == 0);
        // SAFETY: type_ is block, so the memory is a nir_block whose first
        // field is the nir_cf_node this reference points to.
        Some(unsafe { std::ptr::from_ref(node).cast::<nir_block>().as_ref()? })
    } else {
        None
    }
}

/// The byte offset of [`nir_src::use_link`], the field that links a `nir_src`
/// into its def's use list. Container recovery in [`iter_uses`] subtracts it
/// from a list-node address to reach the `nir_src`.
const NIR_SRC_USE_LINK_OFFSET: usize = std::mem::offset_of!(nir_src, use_link);

/// The low bit of [`nir_src::_parent`] that tags an `nir_if` parent,
/// `NIR_SRC_PARENT_IS_IF` (`nir.h:1146`). The remaining bits are the parent
/// pointer, an instruction or an if.
const NIR_SRC_PARENT_IS_IF: usize = 0x1;

/// Iterate the non-if `nir_src` uses of a def, the `nir_foreach_use` walk
/// (`nir.h:1212`). The use list is a kernel `list_head` circular list whose
/// elements are the `nir_src` embedded in each using instruction, linked through
/// `nir_src::use_link`. A use whose `_parent` is tagged as an `nir_if` is an
/// if-statement condition rather than an instruction source, and
/// `nir_foreach_use` skips it, so this iterator skips it too. A zeroed or empty
/// use list yields nothing. The underlying walk is `list_for_each_entry` over
/// `def->uses`, which `nir_foreach_use` runs before adding its if-tag filter.
pub(crate) fn iter_uses(def: &nir_def) -> UseIter<'_> {
    UseIter {
        def,
        next: def.uses.next,
    }
}

/// The use-list iterator behind [`iter_uses`]. It holds the def the use list
/// belongs to, so the recovered `nir_src` references carry that lifetime.
pub(crate) struct UseIter<'a> {
    def: &'a nir_def,
    next: *mut list_head,
}

impl<'a> Iterator for UseIter<'a> {
    type Item = &'a nir_src;

    fn next(&mut self) -> Option<Self::Item> {
        let head = std::ptr::from_ref(&self.def.uses);
        while !self.next.is_null() && !std::ptr::eq(self.next, head) {
            let node = self.next;
            // SAFETY: node addresses a use_link inside a well-formed use list
            // owned by the shader, so reading its next pointer yields the next
            // node or the head sentinel.
            self.next = unsafe { (*node).next };
            // SAFETY: node addresses a nir_src::use_link inside a well-formed use
            // list owned by the shader, so subtracting NIR_SRC_USE_LINK_OFFSET
            // recovers the nir_src base, within the nir_src the shader owns for
            // as long as self.def, which outlives this iterator. The cast to
            // nir_src is safe pointer arithmetic on that address.
            let src_ptr: *const nir_src =
                unsafe { node.byte_sub(NIR_SRC_USE_LINK_OFFSET).cast::<nir_src>() };
            // SAFETY: src_ptr is the nir_src base recovered above, inside a
            // nir_src the shader owns for as long as self.def, so this
            // dereference yields a valid reference that carries the def's
            // lifetime.
            let src: &'a nir_src = unsafe { &*src_ptr };
            if !src_is_if(src) {
                return Some(src);
            }
        }
        None
    }
}

/// Whether a `nir_src` use is tagged as an `nir_if` parent, the `nir_src_is_if`
/// check (`nir.h:1150`). The `_parent` low bit is the tag, set for an if, clear
/// for an instruction.
#[must_use]
pub(crate) fn src_is_if(src: &nir_src) -> bool {
    src._parent & NIR_SRC_PARENT_IS_IF != 0
}

/// The instruction a `nir_src` use belongs to, the `nir_src_use_instr` read
/// (`nir.h:1156`). The `_parent` holds the using instruction's pointer when the
/// use is not an `nir_if`, the low tag bit clear, so this recovers it and returns
/// `None` for an if-tagged use, whose parent is an `nir_if`, not an instruction.
#[must_use]
pub(crate) fn src_use_instr(src: &nir_src) -> Option<&nir_instr> {
    if src_is_if(src) {
        return None;
    }
    // The _parent is the using instruction's address stored as a uintptr_t.
    // Turning an integer back into a pointer has no try_from counterpart, so
    // this is the one as-cast the nir_src_use_instr port needs, and the
    // workspace denies as conversions, so it carries an expect for it.
    #[expect(
        clippy::as_conversions,
        reason = "nir_src::_parent stores the using nir_instr address as a uintptr_t and a pointer recovery has no try_from counterpart, so this single as-cast is the faithful nir_src_use_instr read"
    )]
    let instr_ptr = src._parent as *mut nir_instr;
    // SAFETY: src is not if-tagged (checked above), so _parent is the using
    // instruction's address, a valid nir_instr the shader owns for as long as
    // src.
    unsafe { instr_ptr.as_ref() }
}

/// Cast `instr` to `T` when its `type_` is `want`, else `None`. The C++
/// `nir_instr_as_*` helpers are unchecked casts guarded by the caller. This
/// checks the type so the cast never runs on the wrong layout. `T` always
/// starts with a `nir_instr`, pinned by the `offset_of!` assertion in each
/// `as_*` wrapper.
fn cast_if<T>(instr: &nir_instr, want: nir_instr_type) -> Option<&T> {
    if instr.type_ == want {
        // SAFETY: instr.type_ matches the type T represents, so the memory is a
        // T whose first field is the nir_instr this reference points to.
        Some(unsafe { std::ptr::from_ref(instr).cast::<T>().as_ref()? })
    } else {
        None
    }
}

/// The instruction as a phi, or `None` when it is not one. Ported from
/// `nir_instr_as_phi`.
pub(crate) fn as_phi(instr: &nir_instr) -> Option<&nir_phi_instr> {
    const _: () = assert!(std::mem::offset_of!(nir_phi_instr, instr) == 0);
    cast_if(instr, nir_instr_type_nir_instr_type_phi)
}

/// The control-flow node as an `if`, or `None` when it is not one. Ported from
/// `nir_cf_node_as_if`, which asserts the type, so this checks it instead.
pub(crate) fn as_if(node: &nir_cf_node) -> Option<&nir_if> {
    const _: () = assert!(std::mem::offset_of!(nir_if, cf_node) == 0);
    if node.type_ == nir_cf_node_type_nir_cf_node_if {
        // SAFETY: type_ is if, so the memory is a nir_if whose first field is the
        // nir_cf_node this reference points to.
        Some(unsafe { std::ptr::from_ref(node).cast::<nir_if>().as_ref()? })
    } else {
        None
    }
}

/// The control-flow node as a `loop`, or `None` when it is not one. Ported from
/// `nir_cf_node_as_loop`, which asserts the type, so this checks it instead.
pub(crate) fn as_loop(node: &nir_cf_node) -> Option<&nir_loop> {
    const _: () = assert!(std::mem::offset_of!(nir_loop, cf_node) == 0);
    if node.type_ == nir_cf_node_type_nir_cf_node_loop {
        // SAFETY: type_ is loop, so the memory is a nir_loop whose first field is
        // the nir_cf_node this reference points to.
        Some(unsafe { std::ptr::from_ref(node).cast::<nir_loop>().as_ref()? })
    } else {
        None
    }
}

/// The first node of an `exec_list`, or `None` when the list is empty or zeroed.
/// The head sentinel's `next` points at the tail sentinel when empty and at the
/// first real node otherwise, the `exec_list_get_head` read
/// (`src/compiler/list.h:199`).
fn exec_list_first(list: &exec_list) -> Option<&exec_node> {
    let head_next = list.head_sentinel.next;
    // INFALLIBLE: a well-formed list has a non-null head_sentinel.next, and a
    // zeroed list is rejected by the null check below.
    if head_next.is_null() {
        return None;
    }
    if std::ptr::eq(
        head_next.cast_const(),
        std::ptr::from_ref(&list.tail_sentinel),
    ) {
        return None;
    }
    // SAFETY: head_next is the first real node of a well-formed list, a valid
    // exec_node the list owns for as long as list.
    Some(unsafe { &*head_next })
}

/// The last node of an `exec_list`, or `None` when the list is empty or zeroed.
/// The tail sentinel's `prev` points at the head sentinel when empty and at the
/// last real node otherwise, the `exec_list_get_tail` read
/// (`src/compiler/list.h:211`).
fn exec_list_last(list: &exec_list) -> Option<&exec_node> {
    let tail_prev = list.tail_sentinel.prev;
    if tail_prev.is_null() {
        return None;
    }
    if std::ptr::eq(
        tail_prev.cast_const(),
        std::ptr::from_ref(&list.head_sentinel),
    ) {
        return None;
    }
    // SAFETY: tail_prev is the last real node of a well-formed list, a valid
    // exec_node the list owns for as long as list.
    Some(unsafe { &*tail_prev })
}

/// The first block of an `exec_list` of control-flow nodes, or `None` when the
/// list is empty, the container recovery the first/last block reads below share.
fn list_first_block(list: &exec_list) -> Option<&nir_block> {
    exec_list_first(list).and_then(|n| {
        // SAFETY: the first list node is a nir_cf_node, the node is its first
        // field, so the address is the cf_node address.
        let cf = unsafe { std::ptr::from_ref(n).cast::<nir_cf_node>().as_ref()? };
        as_block(cf)
    })
}

/// The last block of an `exec_list` of control-flow nodes, or `None` when the
/// list is empty, the container recovery the first/last block reads below share.
fn list_last_block(list: &exec_list) -> Option<&nir_block> {
    exec_list_last(list).and_then(|n| {
        // SAFETY: the last list node is a nir_cf_node, the node is its first
        // field, so the address is the cf_node address.
        let cf = unsafe { std::ptr::from_ref(n).cast::<nir_cf_node>().as_ref()? };
        as_block(cf)
    })
}

/// The next control-flow node in its list, or `None` at the tail sentinel.
/// Ported from `nir_cf_node_next` (`nir.h:4138`), which returns NULL when the
/// node's `next` is the tail sentinel, identified by a NULL `next` pointer.
pub(crate) fn cf_node_next(node: &nir_cf_node) -> Option<&nir_cf_node> {
    const _: () = assert!(std::mem::offset_of!(nir_cf_node, node) == 0);
    // SAFETY: node.node is the embedded exec_node, a well-formed list node whose
    // next is either NULL (the tail sentinel) or a valid node.
    let next = unsafe { node.node.next.as_ref() }?;
    // The tail sentinel has a NULL next and is not a cf_node.
    if next.next.is_null() {
        return None;
    }
    // SAFETY: next is a real cf_node in the list, the node is its first field, so
    // the node address is the cf_node address, and as_ref yields None only for a
    // NULL pointer, which the well-formed list rules out here.
    unsafe { std::ptr::from_ref(next).cast::<nir_cf_node>().as_ref() }
}

/// The previous control-flow node in its list, or `None` at the head sentinel.
/// Ported from `nir_cf_node_prev` (`nir.h:4148`), which returns NULL when the
/// node's `prev` is the head sentinel, identified by a NULL `prev` pointer.
pub(crate) fn cf_node_prev(node: &nir_cf_node) -> Option<&nir_cf_node> {
    const _: () = assert!(std::mem::offset_of!(nir_cf_node, node) == 0);
    // SAFETY: node.node is the embedded exec_node, a well-formed list node whose
    // prev is either NULL (the head sentinel) or a valid node.
    let prev = unsafe { node.node.prev.as_ref() }?;
    // The head sentinel has a NULL prev and is not a cf_node.
    if prev.prev.is_null() {
        return None;
    }
    // SAFETY: prev is a real cf_node in the list, the node is its first field, so
    // the node address is the cf_node address, and as_ref yields None only for a
    // NULL pointer, which the well-formed list rules out here.
    unsafe { std::ptr::from_ref(prev).cast::<nir_cf_node>().as_ref() }
}

/// The first block under a control-flow node, or `None` for an empty subtree.
/// Ported from `nir_cf_node_cf_tree_first` (`nir.c:2047`): a function impl's
/// first block, an `if`'s first then block, a `loop`'s first body block, a block
/// itself.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir.c control-flow-tree switches, so the names stay lowercase to match the upstream C"
)]
pub(crate) fn cf_node_cf_tree_first(node: &nir_cf_node) -> Option<&nir_block> {
    match node.type_ {
        nir_cf_node_type_nir_cf_node_function => {
            // SAFETY: type_ is function, so the memory is a nir_function_impl
            // whose first field is the nir_cf_node this reference points to.
            let impl_ = unsafe {
                std::ptr::from_ref(node)
                    .cast::<nir_function_impl>()
                    .as_ref()?
            };
            // INFALLIBLE: an entrypoint impl has a non-empty body, the C++ asserts
            // the start block non-null, so the first node is a real block.
            list_first_block(&impl_.body)
        }
        nir_cf_node_type_nir_cf_node_if => {
            // SAFETY: type_ is if, so the memory is a nir_if whose first field is
            // the nir_cf_node this reference points to.
            let iff = unsafe { std::ptr::from_ref(node).cast::<nir_if>().as_ref()? };
            if_first_then_block(iff)
        }
        nir_cf_node_type_nir_cf_node_loop => {
            // SAFETY: type_ is loop, so the memory is a nir_loop whose first field
            // is the nir_cf_node this reference points to.
            let loop_ = unsafe { std::ptr::from_ref(node).cast::<nir_loop>().as_ref()? };
            loop_first_block(loop_)
        }
        _ => as_block(node),
    }
}

/// The last block under a control-flow node, or `None` for an empty subtree.
/// Ported from `nir_cf_node_cf_tree_last` (`nir.c:2075`): a function impl's last
/// block, an `if`'s last else block, a `loop`'s last continue block when it has
/// a continue construct else its last body block, a block itself.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir.c control-flow-tree switches, so the names stay lowercase to match the upstream C"
)]
pub(crate) fn cf_node_cf_tree_last(node: &nir_cf_node) -> Option<&nir_block> {
    match node.type_ {
        nir_cf_node_type_nir_cf_node_function => {
            // SAFETY: type_ is function, so the memory is a nir_function_impl
            // whose first field is the nir_cf_node this reference points to.
            let impl_ = unsafe {
                std::ptr::from_ref(node)
                    .cast::<nir_function_impl>()
                    .as_ref()?
            };
            // INFALLIBLE: an entrypoint impl has a non-empty body, the C++ asserts
            // the last block non-null, so the last node is a real block.
            list_last_block(&impl_.body)
        }
        nir_cf_node_type_nir_cf_node_if => {
            // SAFETY: type_ is if, so the memory is a nir_if whose first field is
            // the nir_cf_node this reference points to.
            let iff = unsafe { std::ptr::from_ref(node).cast::<nir_if>().as_ref()? };
            if_last_else_block(iff)
        }
        nir_cf_node_type_nir_cf_node_loop => {
            // SAFETY: type_ is loop, so the memory is a nir_loop whose first field
            // is the nir_cf_node this reference points to.
            let loop_ = unsafe { std::ptr::from_ref(node).cast::<nir_loop>().as_ref()? };
            if loop_has_continue_construct(loop_) {
                loop_last_continue_block(loop_)
            } else {
                loop_last_block(loop_)
            }
        }
        _ => as_block(node),
    }
}

/// The block that follows `block` in control-flow order, or `None` past the end.
/// Ported from `nir_block_cf_tree_next` (`nir.c:1958`) for structured
/// control-flow: the next sibling's first block, else the parent's following
/// block, else the else leg when the then leg just ended, else the first continue
/// block when the body just ended with a continue construct.
pub(crate) fn block_cf_tree_next(block: &nir_block) -> Option<&nir_block> {
    if let Some(cf_next) = cf_node_next(&block.cf_node) {
        return cf_node_cf_tree_first(cf_next);
    }
    // SAFETY: block.cf_node.parent is the enclosing node, NULL only for an
    // extracted node, so the null check below guards the dereference.
    let parent = unsafe { block.cf_node.parent.as_ref()? };
    if parent.type_ == nir_cf_node_type_nir_cf_node_function {
        return None;
    }
    if cf_node_cf_tree_last(parent).is_some_and(|last| std::ptr::eq(last, block)) {
        // SAFETY: parent is a real cf_node, cf_node_next walks to its following
        // sibling, which for the last block of a parent is the next block.
        return cf_node_next(parent).and_then(as_block);
    }
    if let Some(iff) = as_if(parent) {
        // The then leg just ended, the else leg begins (nir.c:1985).
        return if_first_else_block(iff);
    }
    if let Some(loop_) = as_loop(parent) {
        // The body just ended with a continue construct present, the first
        // continue block follows (nir.c:1991). Upstream asserts the block is the
        // last body block, so the guard keeps that shape and yields None otherwise.
        if loop_has_continue_construct(loop_)
            && loop_last_block(loop_).is_some_and(|last| std::ptr::eq(last, block))
        {
            return loop_first_continue_block(loop_);
        }
    }
    None
}

/// The block that precedes `block` in control-flow order, or `None` before the
/// start. Ported from `nir_block_cf_tree_prev` (`nir.c:2005`) for structured
/// control-flow: the previous sibling's last block, else the parent's preceding
/// block, else the then leg when the else leg just began, else the last body block
/// when the continue construct just began.
pub(crate) fn block_cf_tree_prev(block: &nir_block) -> Option<&nir_block> {
    if let Some(cf_prev) = cf_node_prev(&block.cf_node) {
        return cf_node_cf_tree_last(cf_prev);
    }
    // SAFETY: block.cf_node.parent is the enclosing node, a real cf_node for a
    // block inside an impl body, so the dereference below is within the tree.
    let parent = unsafe { block.cf_node.parent.as_ref()? };
    if parent.type_ == nir_cf_node_type_nir_cf_node_function {
        return None;
    }
    if cf_node_cf_tree_first(parent).is_some_and(|first| std::ptr::eq(first, block)) {
        // SAFETY: parent is a real cf_node, cf_node_prev walks to its preceding
        // sibling, which for the first block of a parent is the block before it.
        return cf_node_prev(parent).and_then(as_block);
    }
    if let Some(iff) = as_if(parent) {
        // The else leg just began, the then leg precedes it (nir.c:2028).
        return if_last_then_block(iff);
    }
    if let Some(loop_) = as_loop(parent) {
        // The continue construct just began, the last body block precedes it
        // (nir.c:2033). Upstream asserts the block is the first continue block, so
        // the guard keeps that shape and yields None otherwise.
        if loop_has_continue_construct(loop_)
            && loop_first_continue_block(loop_).is_some_and(|first| std::ptr::eq(first, block))
        {
            return loop_last_block(loop_);
        }
    }
    None
}

/// The block that follows a control-flow node in control-flow order, or `None`
/// past the end. Ported from `nir_cf_node_cf_tree_next` (`nir.c:2106`): a block
/// uses `block_cf_tree_next`, a function node has no successor, an `if` or `loop`
/// node's successor is its following sibling cast to a block.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir.c control-flow-tree switches, so the names stay lowercase to match the upstream C"
)]
pub(crate) fn cf_node_cf_tree_next(node: &nir_cf_node) -> Option<&nir_block> {
    match node.type_ {
        nir_cf_node_type_nir_cf_node_block => {
            // SAFETY: type_ is block, so the memory is a nir_block whose first
            // field is the nir_cf_node this reference points to.
            let block = unsafe { std::ptr::from_ref(node).cast::<nir_block>().as_ref()? };
            block_cf_tree_next(block)
        }
        nir_cf_node_type_nir_cf_node_function => None,
        _ => cf_node_next(node).and_then(as_block),
    }
}

/// The block that precedes a control-flow node in control-flow order, or `None`
/// before the start. Ported from `nir_cf_node_cf_tree_prev` (`nir.c:2117`): a
/// block uses `block_cf_tree_prev`, a function node has no predecessor, an `if`
/// or `loop` node's predecessor is its preceding sibling cast to a block.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir.c control-flow-tree switches, so the names stay lowercase to match the upstream C"
)]
pub(crate) fn cf_node_cf_tree_prev(node: &nir_cf_node) -> Option<&nir_block> {
    match node.type_ {
        nir_cf_node_type_nir_cf_node_block => {
            // SAFETY: type_ is block, so the memory is a nir_block whose first
            // field is the nir_cf_node this reference points to.
            let block = unsafe { std::ptr::from_ref(node).cast::<nir_block>().as_ref()? };
            block_cf_tree_prev(block)
        }
        nir_cf_node_type_nir_cf_node_function => None,
        _ => cf_node_prev(node).and_then(as_block),
    }
}

/// The first block of a loop body, the `nir_loop_first_block` read
/// (`nir.h:4207`).
pub(crate) fn loop_first_block(loop_: &nir_loop) -> Option<&nir_block> {
    list_first_block(&loop_.body)
}

/// The last block of a loop body, the `nir_loop_last_block` read (`nir.h:4214`).
pub(crate) fn loop_last_block(loop_: &nir_loop) -> Option<&nir_block> {
    list_last_block(&loop_.body)
}

/// The first block of a loop's continue construct, the
/// `nir_loop_first_continue_block` read (`nir.h:4227`), which asserts a continue
/// construct is present, so this returns `None` when the continue list is empty.
pub(crate) fn loop_first_continue_block(loop_: &nir_loop) -> Option<&nir_block> {
    list_first_block(&loop_.continue_list)
}

/// The last block of a loop's continue construct, the
/// `nir_loop_last_continue_block` read (`nir.h:4235`), which asserts a continue
/// construct is present, so this returns `None` when the continue list is empty.
pub(crate) fn loop_last_continue_block(loop_: &nir_loop) -> Option<&nir_block> {
    list_last_block(&loop_.continue_list)
}

/// Whether a loop has a continue construct, the `nir_loop_has_continue_construct`
/// read (`nir.h:4221`), true when the continue list is non-empty.
#[must_use]
pub(crate) fn loop_has_continue_construct(loop_: &nir_loop) -> bool {
    exec_list_first(&loop_.continue_list).is_some()
}

/// The first block of an `if`'s then leg, the `nir_if_first_then_block` read
/// (`nir.h:4179`).
pub(crate) fn if_first_then_block(iff: &nir_if) -> Option<&nir_block> {
    list_first_block(&iff.then_list)
}

/// The last block of an `if`'s then leg, the `nir_if_last_then_block` read
/// (`nir.h:4186`).
pub(crate) fn if_last_then_block(iff: &nir_if) -> Option<&nir_block> {
    list_last_block(&iff.then_list)
}

/// The first block of an `if`'s else leg, the `nir_if_first_else_block` read
/// (`nir.h:4193`).
pub(crate) fn if_first_else_block(iff: &nir_if) -> Option<&nir_block> {
    list_first_block(&iff.else_list)
}

/// The last block of an `if`'s else leg, the `nir_if_last_else_block` read
/// (`nir.h:4200`).
pub(crate) fn if_last_else_block(iff: &nir_if) -> Option<&nir_block> {
    list_last_block(&iff.else_list)
}

/// The number of predecessor blocks of a block, the `nir_block_num_preds` read
/// (`nir.h:3663`), which is the `predecessors` dynarray length over `nir_block *`
/// elements, the element count being the byte size divided by the pointer size.
#[must_use]
pub(crate) fn block_num_preds(block: &nir_block) -> usize {
    // INFALLIBLE: util_dynarray_num_elements is size / sizeof(nir_block *), and
    // size is a multiple of the pointer size for a dynarray of pointers, so the
    // division is exact and try_from cannot fail on a well-formed array. A zeroed
    // dynarray has size 0, which divides to 0.
    let size = usize::try_from(block.predecessors.size).unwrap_or(0);
    size / size_of::<*mut nir_block>()
}

/// The loop preheader, the unique predecessor of the loop header that is not the
/// latch, the back edge. The C++ `select_loop` (`lg1xx_aco_isel.cpp:3449`) scans
/// the header's predecessors for the non-latch one and rejects when there is none
/// or more than one, so this returns `None` for both. The predecessors live in the
/// header's `predecessors` dynarray, read the way `nir_foreach_pred` reads it,
/// from `util_dynarray_begin` to `util_dynarray_end` (`nir.h:3642`).
#[must_use]
pub(crate) fn loop_preheader<'a>(
    header: &'a nir_block,
    latch: &nir_block,
) -> Option<&'a nir_block> {
    let count = block_num_preds(header);
    if count == 0 {
        return None;
    }
    // SAFETY: block_num_preds returned count = predecessors.size / sizeof(*mut nir_block),
    // and a nonzero-size dynarray has data pointing at a contiguous array of count
    // *mut nir_block elements, the same array nir_foreach_pred iterates, owned by the
    // shader for as long as header, so from_raw_parts over count elements is in bounds
    // and aligned.
    let preds: &[*mut nir_block] = unsafe {
        std::slice::from_raw_parts(header.predecessors.data.cast::<*mut nir_block>(), count)
    };
    let mut found: Option<&nir_block> = None;
    for &pred_ptr in preds {
        // SAFETY: as_ref is null-safe, returning None for a null predecessor, and a
        // non-null predecessor is a valid nir_block the shader owns for as long as
        // header, so the 'a reference the caller instantiates is valid. A null
        // predecessor rejects, and the ? performs that reject here.
        let pred = (unsafe { pred_ptr.as_ref() })?;
        if std::ptr::eq(pred, latch) {
            continue;
        }
        if found.is_some() {
            // More than one non-latch predecessor, the C++ rejects it.
            return None;
        }
        found = Some(pred);
    }
    found
}

/// The block a `nir_def` is defined in, the `nir_def_block` read (`nir.h:3245`),
/// which is the defining instruction's `block`.
pub(crate) fn def_block(def: &nir_def) -> Option<&nir_block> {
    // SAFETY: def_instr recovers the defining instruction, a valid nir_instr the
    // shader owns for as long as def, and its block is a valid nir_block.
    Some(unsafe { def_instr(def).block.as_ref()? })
}

/// The `nir_if` a `nir_src` use belongs to, the `nir_src_use_if` read
/// (`nir.h:1165`), which masks the low if tag off `_parent`. Returns `None` for a
/// use that is not if-tagged, whose parent is an instruction, not an `if`.
#[must_use]
pub(crate) fn src_use_if(src: &nir_src) -> Option<&nir_if> {
    if !src_is_if(src) {
        return None;
    }
    // The _parent is the using nir_if address stored as a uintptr_t with the low
    // if tag bit set. Turning an integer back into a pointer has no try_from
    // counterpart, so this is the one as-cast the src_use_if port needs, and the
    // workspace denies as conversions, so it carries an expect for it.
    #[expect(
        clippy::as_conversions,
        reason = "nir_src::_parent stores the using nir_if address with the low if tag as a uintptr_t and a pointer recovery has no try_from counterpart, so this single as-cast is the faithful nir_src_use_if read"
    )]
    let if_ptr = (src._parent & !NIR_SRC_PARENT_IS_IF) as *mut nir_if;
    // SAFETY: src is if-tagged (checked above), so the masked _parent is the using
    // nir_if's address, a valid nir_if the shader owns for as long as src.
    unsafe { if_ptr.as_ref() }
}

/// The block a `nir_src` use is read in, the `nir_src_get_block` read
/// (`nir.c:1664`): an `if`-tagged use resolves to the block before the `if`, a phi
/// source to the phi's predecessor block, and any other use to the using
/// instruction's block.
pub(crate) fn src_get_block(src: &nir_src) -> Option<&nir_block> {
    if src_is_if(src) {
        // SAFETY: src is if-tagged, so src_use_if recovers the using nir_if, a
        // valid node the shader owns for as long as src, and cf_node_cf_tree_prev
        // walks to the block before it.
        let iff = src_use_if(src)?;
        return cf_node_cf_tree_prev(&iff.cf_node);
    }
    let use_instr = src_use_instr(src)?;
    if use_instr.type_ == nir_instr_type_nir_instr_type_phi {
        // The use is a phi source. A nir_phi_src embeds its nir_src at
        // offset_of!(nir_phi_src, src), so subtracting that offset from the
        // nir_src address recovers the nir_phi_src, whose pred is the predecessor.
        const PHI_SRC_OFFSET: usize = std::mem::offset_of!(nir_phi_src, src);
        // SAFETY: the src address is inside a nir_phi_src at PHI_SRC_OFFSET, so
        // subtracting the offset lands on the nir_phi_src base, a valid pointer
        // within the phi's allocation because src is inside it.
        let phi_src_base = unsafe { std::ptr::from_ref(src).byte_sub(PHI_SRC_OFFSET) };
        // SAFETY: phi_src_base is the recovered nir_phi_src base, a valid object
        // the shader owns for as long as src, so as_ref yields a valid reference.
        let phi_src = unsafe { phi_src_base.cast::<nir_phi_src>().as_ref()? };
        // SAFETY: phi_src is a valid nir_phi_src the shader owns for as long as
        // src, and its pred is a valid nir_block reference.
        return unsafe { phi_src.pred.as_ref() };
    }
    // SAFETY: the use instruction is a valid nir_instr the shader owns for as long
    // as src, and its block is a valid nir_block.
    unsafe { use_instr.block.as_ref() }
}

/// Iterate the sources of a phi instruction, the `nir_foreach_phi_src` walk over
/// the phi's `srcs` `exec_list` of `nir_phi_src`, whose `node` is the first field.
pub(crate) fn iter_phi_srcs(phi: &nir_phi_instr) -> ExecListIter<'_, nir_phi_src> {
    const _: () = assert!(std::mem::offset_of!(nir_phi_src, node) == 0);
    ExecListIter::<nir_phi_src>::new(&phi.srcs)
}

/// The instruction as a jump, or `None` when it is not one. Ported from
/// `nir_instr_as_jump`.
pub(crate) fn as_jump(instr: &nir_instr) -> Option<&nir_jump_instr> {
    const _: () = assert!(std::mem::offset_of!(nir_jump_instr, instr) == 0);
    cast_if(instr, nir_instr_type_nir_instr_type_jump)
}

/// The instruction as a deref, or `None` when it is not one. Ported from
/// `nir_instr_as_deref`.
pub(crate) fn as_deref(instr: &nir_instr) -> Option<&nir_deref_instr> {
    const _: () = assert!(std::mem::offset_of!(nir_deref_instr, instr) == 0);
    cast_if(instr, nir_instr_type_nir_instr_type_deref)
}

/// Iterate every block of a function impl in control-flow order, the
/// `nir_foreach_block` walk (`nir.h:5205`). It starts at the impl's first block
/// and steps with [`block_cf_tree_next`], descending into `if` then/else legs and
/// `loop` bodies, so a caller sees the blocks in the same order the C++
/// `nir_foreach_block` yields, not just the top-level body nodes.
pub(crate) fn iter_blocks(func_impl: &nir_function_impl) -> impl Iterator<Item = &nir_block> + '_ {
    let mut cur = cf_node_cf_tree_first(&func_impl.cf_node);
    std::iter::from_fn(move || {
        let block = cur?;
        cur = block_cf_tree_next(block);
        Some(block)
    })
}

/// The phi source of `phi` whose predecessor block is `pred`, or `None` when the
/// phi has no source from that block, the `nir_phi_get_src_from_block` lookup
/// (`nir.h:3177`). It walks the phi's `srcs` list with [`iter_phi_srcs`] and
/// compares each source's `pred` block pointer with `pred`.
pub(crate) fn phi_src_from_block<'a>(
    phi: &'a nir_phi_instr,
    pred: &nir_block,
) -> Option<&'a nir_phi_src> {
    iter_phi_srcs(phi).find(|ps| ps.pred == std::ptr::from_ref(pred).cast_mut())
}

/// Whether a kernel `list_head` holds exactly one element, the
/// `list_is_singular` check (`src/util/list.h:146`): the list is linked, not
/// empty, and the one node's `next` points back at the head sentinel. A zeroed
/// list, whose `next` is NULL, fails the linked clause, and an empty self-looped
/// list, whose `next` is the head itself, fails the empty clause, both reading
/// as not singular, the safe direction for a caller deciding whether a use list
/// is single.
pub(crate) fn list_is_singular(head: &list_head) -> bool {
    // SAFETY: head is a well-formed list_head whose next is either NULL, which
    // as_ref turns into None, or a valid list_head node inside the list the
    // shader owns, so this dereference stays within that list.
    let Some(next) = (unsafe { head.next.as_ref() }) else {
        return false;
    };
    let head_ptr = std::ptr::from_ref(head).cast_mut();
    // The upstream `!list_is_empty` clause, an empty list loops next onto the
    // head itself.
    !std::ptr::eq(next, head) && next.next == head_ptr
}

#[cfg(test)]
mod tests {
    use super::{
        NIR_SRC_PARENT_IS_IF, block_cf_tree_next, block_cf_tree_prev, cf_node_cf_tree_last,
        intrinsic_base, intrinsic_component, intrinsic_index, intrinsic_io_semantics_location,
        intrinsic_src0_def, intrinsic_write_mask, iter_uses, list_is_singular, loop_preheader,
    };
    use crate::testutil::{
        alu_vec_fixture, block, intrinsic_src_ref, leak_with, load_const_fixture,
        load_input_fixture, store_output_fixture, store_output_fixture_with_location,
        terminate_if_fixture, wire_doubly, wire_preds, wire_uses,
    };
    use lg1xx_nir_bindings::generated::{
        list_head, nir_cf_node_type_nir_cf_node_loop,
        nir_intrinsic_index_flag_NIR_INTRINSIC_ENABLED_CHANNELS,
        nir_intrinsic_op_nir_intrinsic_store_output, nir_loop, nir_op_nir_op_flt,
    };
    use lg1xx_nir_bindings::nir_intrinsics_meta::NIR_INTRINSIC_INDEX_MAP;

    #[test]
    fn intrinsic_write_mask_and_component_read_the_store_output_slots() {
        // The store_output row maps WRITE_MASK to const_index slot 3 and
        // COMPONENT to slot 4, so the accessors read const_index[2] and
        // const_index[3], the slots the fixture fills.
        let intr = store_output_fixture(0b1010, 0b11, std::ptr::null_mut());
        assert_eq!(intrinsic_write_mask(intr), Some(0b1010));
        assert_eq!(intrinsic_component(intr), Some(0b11));
    }

    #[test]
    fn intrinsic_base_reads_the_load_input_base_slot() {
        // The load_input row maps BASE to slot 1 and COMPONENT to
        // slot 3, a different component slot than store_output uses, so the
        // base accessor reads const_index[0], the slot the fixture fills, and
        // is independent of the component at const_index[2]. An accessor that
        // read the component slot instead would surface 2 here, and one that
        // read the write-mask slot would find a zero slot and reject.
        let intr = load_input_fixture(7, 2);
        assert_eq!(intrinsic_base(intr), Some(7));
        assert_eq!(intrinsic_component(intr), Some(2));
    }

    #[test]
    fn intrinsic_index_rejects_a_zero_slot_flag() {
        // store_output does not map ENABLED_CHANNELS, its slot is 0, and the
        // accessor rejects a zero slot instead of reading const_index[-1].
        let intr = store_output_fixture(0b1010, 0b11, std::ptr::null_mut());
        assert_eq!(
            intrinsic_index(
                intr,
                nir_intrinsic_index_flag_NIR_INTRINSIC_ENABLED_CHANNELS
            ),
            None
        );
    }

    #[test]
    fn intrinsic_src0_def_rejects_a_null_source_and_returns_a_real_def() {
        // A null src[0].ssa yields None, the C trusts it non-null here.
        let null_intr = store_output_fixture(0b1111, 0, std::ptr::null_mut());
        assert!(intrinsic_src0_def(null_intr).is_none());
        // A real value def yields the def.
        let lc = load_const_fixture(&[0x0000_dead]);
        let value_def = std::ptr::from_mut(&mut lc.def);
        let intr = store_output_fixture(0b1111, 0, value_def);
        assert!(intrinsic_src0_def(intr).is_some());
    }

    #[test]
    fn intrinsic_io_semantics_location_reads_the_store_output_slot() {
        // The store_output row maps IO_SEMANTICS (flag 47) to const_index slot 6,
        // so the accessor reads const_index[5], the word the location fixture
        // fills, and returns its low 7 bits. A fixture written with location 5
        // reads back 5. An accessor that read the write-mask slot const_index[2]
        // would surface the 0b1111 write mask the fixture leaves there, and one
        // that read the component slot const_index[3] would surface the component.
        let intr = store_output_fixture_with_location(0b1111, 0, std::ptr::null_mut(), 5);
        assert_eq!(intrinsic_io_semantics_location(intr), Some(5));
    }

    #[test]
    fn intrinsic_io_semantics_location_masks_to_the_seven_bit_field() {
        // location is the low 7 bits of the word, a bit above the field does not
        // leak into it. The fixture word 0x85 sets bit 7 with the location 5 in
        // the low bits, the mask keeps 5. Reverting the mask to the raw word would
        // surface 0x85 = 133 here and fail the assertion.
        let intr = store_output_fixture_with_location(0b1111, 0, std::ptr::null_mut(), 0x85);
        assert_eq!(intrinsic_io_semantics_location(intr), Some(5));
    }

    #[test]
    fn intrinsic_io_semantics_location_masks_a_negative_word_before_converting() {
        // no_validate sets the semantics word's bit 31, so the i32 word reads
        // negative. The accessor masks to the low 7 bits before the u32
        // conversion, so it returns the location instead of rejecting the
        // negative word. i32::MIN | 5 is the word 0x8000_0005, the no_validate
        // bit 31 with location 5 in the low bits. A convert-first read (a
        // try_from before the mask) would reject the negative word and give None.
        let intr = store_output_fixture_with_location(0b1111, 0, std::ptr::null_mut(), 0);
        intr.const_index[5] = i32::MIN | 5;
        assert_eq!(intrinsic_io_semantics_location(intr), Some(5));
    }

    #[test]
    fn generated_index_map_pins_the_store_output_row() {
        // The checked-in table is 965 rows of 93 flag slots. The store_output
        // row maps BASE to slot 1, WRITE_MASK to slot 3, COMPONENT to slot 4 and
        // IO_SEMANTICS (flag 47) to slot 6, and an unmapped flag reads as 0.
        assert_eq!(NIR_INTRINSIC_INDEX_MAP.len(), 965);
        let store_output = usize::try_from(nir_intrinsic_op_nir_intrinsic_store_output)
            .expect("the store_output intrinsic value fits a usize");
        let row = &NIR_INTRINSIC_INDEX_MAP[store_output];
        assert_eq!(row.len(), 93);
        assert_eq!(row[0], 1);
        assert_eq!(row[1], 3);
        assert_eq!(row[10], 4);
        assert_eq!(row[47], 6);
        assert_eq!(row[2], 0);
    }

    #[test]
    fn iter_uses_skips_an_if_tagged_use() {
        // iter_uses mirrors nir_foreach_use, which filters an if-tagged use with
        // `if (!nir_src_is_if(src))` (nir.h:1212), so a use whose _parent low bit
        // is set never reaches the caller. This pins the skip the control-flow
        // slice relies on, an if-statement condition is not an instruction use,
        // so sole_cond_consumer must not count it. The tag bit is all iter_uses
        // reads, the parent is a terminate_if here only to carry a real nir_src.
        // Reverting the skip yields the if-tagged use and fails this.
        let one = load_const_fixture(&[0x3f80_0000]);
        let two = load_const_fixture(&[0x4000_0000]);
        let cmp = alu_vec_fixture(
            nir_op_nir_op_flt,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        let ti = terminate_if_fixture(std::ptr::from_mut(&mut cmp.def));
        let src = intrinsic_src_ref(ti, 0);
        // Tag the condition use as an nir_if parent, the low bit set, the tag
        // nir_src_set_use_if records, not the instruction tag nir_src_set_use_instr
        // records.
        src._parent |= NIR_SRC_PARENT_IS_IF;
        wire_uses(&mut cmp.def, &mut [src]);
        // The only use is if-tagged, iter_uses skips it and yields nothing.
        assert!(iter_uses(&cmp.def).next().is_none());
    }

    #[test]
    fn list_is_singular_matches_the_upstream_three_clauses() {
        // The upstream check (src/util/list.h:146) is linked && !empty &&
        // next->next == list. NIR initializes an empty def->uses with
        // list_inithead (nir.c:1731), a self-loop with next == head, so the
        // empty clause pins the real empty representation, and reverting it to
        // the bare next->next check fails the self-loop assertion. The fixtures
        // leak 'static list_heads over the zero-reliant heap leak_with uses,
        // and the wiring stores raw pointers computed up front so the writes
        // stay borrow-clean.
        let head: &'static mut list_head = leak_with(|_| {});
        let one: &'static mut list_head = leak_with(|_| {});
        let two: &'static mut list_head = leak_with(|_| {});
        let head_p = std::ptr::from_mut(&mut *head);
        let one_p = std::ptr::from_mut(&mut *one);
        let two_p = std::ptr::from_mut(&mut *two);
        // Zeroed: next is NULL, the linked clause fails.
        assert!(!list_is_singular(head));
        // Self-loop: next == head, the empty clause fails, the real empty form.
        head.next = head_p;
        head.prev = head_p;
        assert!(!list_is_singular(head));
        // One node: head <-> one, singular.
        one.next = head_p;
        one.prev = head_p;
        head.next = one_p;
        head.prev = one_p;
        assert!(list_is_singular(head));
        // Two nodes: head <-> one <-> two <-> head, not singular.
        two.next = head_p;
        two.prev = one_p;
        one.next = two_p;
        head.prev = two_p;
        assert!(!list_is_singular(head));
    }

    #[test]
    fn loop_continue_construct_traverses_body_to_continue_and_back() {
        // A loop with a two-block body and a two-block continue construct. The
        // CF tree last block is the last continue block (nir.c:2091), the last
        // body block steps to the first continue block (nir.c:1991), and the
        // first continue block steps back to the last body block (nir.c:2033).
        // Reverting cf_node_cf_tree_last to the first continue block, or dropping
        // either loop arm, fails one of the three assertions below.
        let l = leak_with(|n: &mut nir_loop| {
            n.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        let body1 = block();
        let body2 = block();
        let cont1 = block();
        let cont2 = block();
        let body2_ptr = std::ptr::from_mut(&mut *body2).cast_const();
        let cont1_ptr = std::ptr::from_mut(&mut *cont1).cast_const();
        let cont2_ptr = std::ptr::from_mut(&mut *cont2).cast_const();
        let loop_cf = std::ptr::from_mut(&mut l.cf_node);
        body1.cf_node.parent = loop_cf;
        body2.cf_node.parent = loop_cf;
        cont1.cf_node.parent = loop_cf;
        cont2.cf_node.parent = loop_cf;
        wire_doubly(
            &mut l.body,
            &mut [&mut body1.cf_node.node, &mut body2.cf_node.node],
        );
        wire_doubly(
            &mut l.continue_list,
            &mut [&mut cont1.cf_node.node, &mut cont2.cf_node.node],
        );

        // The last block under the loop is the last continue block, not the first.
        assert_eq!(
            cf_node_cf_tree_last(&l.cf_node).map(std::ptr::from_ref),
            Some(cont2_ptr)
        );
        // The last body block steps to the first continue block.
        assert_eq!(
            block_cf_tree_next(&*body2).map(std::ptr::from_ref),
            Some(cont1_ptr)
        );
        // The first continue block steps back to the last body block.
        assert_eq!(
            block_cf_tree_prev(&*cont1).map(std::ptr::from_ref),
            Some(body2_ptr)
        );
    }

    #[test]
    fn loop_preheader_finds_the_unique_non_latch_predecessor() {
        // The preheader is the loop header's only predecessor that is not the
        // latch, the back edge. The C++ select_loop (:3449) scans the header's
        // predecessors and rejects when there is none or more than one non-latch,
        // so loop_preheader returns None for both. wire_preds sets the
        // predecessors dynarray loop_preheader reads, the same array
        // nir_foreach_pred iterates. Reverting loop_preheader to always return
        // None, or making it not skip the latch, fails one assertion below.
        let header = block();
        let latch = block();
        let pre1 = block();
        let pre2 = block();
        let pre1_ptr = std::ptr::from_mut(&mut *pre1).cast_const();

        // No predecessors, so no preheader.
        assert!(loop_preheader(header, latch).is_none());

        // One non-latch predecessor beside the latch, that one is the preheader.
        wire_preds(
            &mut *header,
            &[
                std::ptr::from_mut(&mut *pre1),
                std::ptr::from_mut(&mut *latch),
            ],
        );
        assert_eq!(
            loop_preheader(header, latch).map(std::ptr::from_ref),
            Some(pre1_ptr)
        );

        // Two non-latch predecessors, the C++ rejects, so None.
        wire_preds(
            &mut *header,
            &[
                std::ptr::from_mut(&mut *pre1),
                std::ptr::from_mut(&mut *pre2),
                std::ptr::from_mut(&mut *latch),
            ],
        );
        assert!(loop_preheader(header, latch).is_none());

        // Only the latch, no non-latch predecessor, so None.
        wire_preds(
            &mut *header,
            &[
                std::ptr::from_mut(&mut *latch),
                std::ptr::from_mut(&mut *latch),
            ],
        );
        assert!(loop_preheader(header, latch).is_none());
    }
}
