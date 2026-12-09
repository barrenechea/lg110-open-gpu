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
    nir_cf_node_type_nir_cf_node_block, nir_def, nir_deref_instr, nir_function, nir_function_impl,
    nir_instr, nir_instr_type, nir_instr_type_nir_instr_type_alu,
    nir_instr_type_nir_instr_type_intrinsic, nir_instr_type_nir_instr_type_load_const,
    nir_instr_type_nir_instr_type_tex, nir_intrinsic_index_flag,
    nir_intrinsic_index_flag_NIR_INTRINSIC_BASE, nir_intrinsic_index_flag_NIR_INTRINSIC_COMPONENT,
    nir_intrinsic_index_flag_NIR_INTRINSIC_IO_SEMANTICS,
    nir_intrinsic_index_flag_NIR_INTRINSIC_WRITE_MASK, nir_intrinsic_instr, nir_load_const_instr,
    nir_phi_instr, nir_shader, nir_src, nir_tex_instr, nir_undef_instr,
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
pub(crate) fn entrypoint(nir: &nir_shader) -> Option<&nir_function_impl> {
    const _: () = assert!(std::mem::offset_of!(nir_function, node) == 0);
    for func in ExecListIter::<nir_function>::new(&nir.functions) {
        if func.is_entrypoint {
            // SAFETY: func.impl_ is NULL or points to a nir_function_impl owned
            // by the shader for as long as nir. as_ref dereferences only the
            // non-null case.
            return unsafe { func.impl_.as_ref() };
        }
    }
    None
}

/// Whether the function impl body has no nodes. A zeroed `exec_list` (NULL
/// `next`) counts as empty. Ported from `exec_list_is_empty`
/// (`src/compiler/list.h:170`).
pub(crate) fn body_is_empty(func_impl: &nir_function_impl) -> bool {
    let list = &func_impl.body;
    let head_next = list.head_sentinel.next;
    head_next.is_null()
        || std::ptr::eq(
            head_next.cast_const(),
            std::ptr::from_ref(&list.tail_sentinel),
        )
}

/// Whether the function impl body has exactly one node. Ported from
/// `exec_list_is_singular` (`src/compiler/list.h:186`), which is
/// `!is_empty && head.next.next == &tail`.
pub(crate) fn body_is_singular(func_impl: &nir_function_impl) -> bool {
    let list = &func_impl.body;
    if body_is_empty(func_impl) {
        return false;
    }
    // SAFETY: body_is_empty being false means head.next is a real node, not
    // NULL and not the tail sentinel, so reading its next pointer is safe.
    unsafe {
        let first = list.head_sentinel.next;
        std::ptr::eq(
            (*first).next.cast_const(),
            std::ptr::from_ref(&list.tail_sentinel),
        )
    }
}

/// Iterate the function impl body's control-flow nodes. Ported from the
/// `foreach_list_typed(nir_cf_node, ...)` over `impl->body`
/// (`lg1xx_aco_isel.cpp:4078`).
pub(crate) fn iter_cf_nodes(func_impl: &nir_function_impl) -> ExecListIter<'_, nir_cf_node> {
    const _: () = assert!(std::mem::offset_of!(nir_cf_node, node) == 0);
    ExecListIter::<nir_cf_node>::new(&func_impl.body)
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
    // position below the 9-entry array bound.
    u32::try_from(intr.const_index[usize::from(slot - 1)]).ok()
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

#[cfg(test)]
mod tests {
    use super::{
        NIR_SRC_PARENT_IS_IF, intrinsic_base, intrinsic_component, intrinsic_index,
        intrinsic_io_semantics_location, intrinsic_src0_def, intrinsic_write_mask, iter_uses,
    };
    use crate::testutil::{
        alu_vec_fixture, intrinsic_src_ref, load_const_fixture, load_input_fixture,
        store_output_fixture, store_output_fixture_with_location, terminate_if_fixture, wire_uses,
    };
    use lg1xx_nir_bindings::generated::{
        nir_intrinsic_index_flag_NIR_INTRINSIC_ENABLED_CHANNELS,
        nir_intrinsic_op_nir_intrinsic_store_output, nir_op_nir_op_flt,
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
        // bit 31 with location 5 in the low bits. Converting first, the way
        // intrinsic_index does, would reject the negative word and give None.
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
}
