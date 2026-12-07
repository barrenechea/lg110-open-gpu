//! Hand-built NIR fixtures for the cargo tests.
//!
//! Real NIR is built through ralloc and the NIR builder, neither of which the
//! cargo tests link, so the tests hand-build the `repr(C)` binding structs and
//! wire the `exec_list` linked lists over the frozen layouts. That is possible
//! because the `exec_node` is the first field of every container the walk
//! traverses. The fixtures leak their heap nodes, which is sound for the test
//! process lifetime. See the `nir` module docs for the `exec_list` convention.
//!
//! The wiring is forward-only: the walk under test (`ExecListIter`,
//! `body_is_empty`, `body_is_singular`) reads only `next` pointers, so the
//! fixtures set the forward chain and the tail sentinel. The C++
//! `exec_list_push_tail` also sets the `prev` pointers to real nodes, and the
//! fixtures never write them because nothing under test reads them.

use lg1xx_nir_bindings::generated::{
    exec_list, exec_node, nir_alu_instr, nir_block, nir_cf_node_type_nir_cf_node_block,
    nir_function, nir_function_impl, nir_instr, nir_instr_type, nir_instr_type_nir_instr_type_alu,
    nir_instr_type_nir_instr_type_intrinsic, nir_instr_type_nir_instr_type_tex,
    nir_intrinsic_instr, nir_intrinsic_op, nir_op, nir_shader, nir_tex_instr, nir_texop,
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

/// A shader with one entrypoint function and its impl, the functions list wired
/// forward-only. Returns the shader and the impl, whose body the caller wires
/// (empty, one block, or more).
pub(crate) fn entrypoint_shader() -> (&'static nir_shader, &'static mut nir_function_impl) {
    let shader = leak_with(|_: &mut nir_shader| {});
    let func = leak_with(|f: &mut nir_function| {
        f.is_entrypoint = true;
    });
    let impl_ = leak_with(|_: &mut nir_function_impl| {});
    func.impl_ = std::ptr::from_mut(impl_);
    wire_forward(&mut shader.functions, &mut [&mut func.node]);
    (shader, impl_)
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
