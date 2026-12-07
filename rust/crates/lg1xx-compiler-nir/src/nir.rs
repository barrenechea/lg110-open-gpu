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
    exec_list, exec_node, nir_alu_instr, nir_block, nir_cf_node,
    nir_cf_node_type_nir_cf_node_block, nir_function, nir_function_impl, nir_instr, nir_instr_type,
    nir_instr_type_nir_instr_type_alu, nir_instr_type_nir_instr_type_intrinsic,
    nir_instr_type_nir_instr_type_tex, nir_intrinsic_instr, nir_shader, nir_tex_instr,
};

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
