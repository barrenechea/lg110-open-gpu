//! The NIR divergence analysis, a port of upstream
//! `nir_divergence_analysis_impl` for the LG110 driver.
//!
//! The analysis marks each SSA definition and control-flow node divergent when
//! some SIMD invocations may compute a different value. The `lg1xx_aco_isel`
//! consumer uses it as the sole basis for uniformity and rejects every divergent
//! branch condition, so the analysis must over-approximate divergence. Marking
//! too many definitions divergent is safe, the consumer only rejects, but
//! marking a truly divergent condition uniform is not safe, it would emit a
//! whole-wave branch the invocations do not actually agree on. Where this port
//! is unclear it therefore rejects, and the tests pin that conservative
//! direction.
//!
//! The port mirrors the upstream C at the default options, the value the C++
//! consumer reads through `divergence_analysis_options`, which the LG110 driver
//! never sets. The port analyzes the entrypoint impl only, safe because the isel
//! reads only the entrypoint's flags, while the C++ wrapper analyzes every impl.
//! The option-gated branches are dropped where the option is never set, and a
//! one-sentence note marks each drop. The per-instruction
//! source counts and destination flags come from the hand-checked one-off
//! tables below, which stand in for the un-linkable `nir_op_infos` and
//! `nir_intrinsic_infos` externs. `nir_intrinsic_can_reorder` is likewise
//! un-linkable, so intrinsics are treated conservatively in the loop-invariance
//! check.
//!
//! This module is slice 9c-i of the Rust port. The full options-driven and
//! stage-driven intrinsic switch is not ported, intrinsics outside the
//! always-uniform set below are conservatively marked divergent, which
//! over-approximates and is safe. `RUST_PORT.md` owns the watch item.

use crate::nir::{
    as_alu, as_deref, as_jump, as_loop, as_phi, as_tex, block_cf_tree_prev, block_num_preds,
    cf_node_cf_tree_next, def_block, def_instr, iter_phi_srcs, loop_first_block,
    loop_has_continue_construct, src_get_block,
};
use lg1xx_nir_bindings::generated::{
    exec_list, exec_node, nir_alu_instr, nir_block, nir_cf_node,
    nir_cf_node_type_nir_cf_node_block, nir_cf_node_type_nir_cf_node_if,
    nir_cf_node_type_nir_cf_node_loop, nir_def, nir_deref_instr,
    nir_deref_type_nir_deref_type_array, nir_deref_type_nir_deref_type_array_wildcard,
    nir_deref_type_nir_deref_type_cast, nir_deref_type_nir_deref_type_ptr_as_array,
    nir_deref_type_nir_deref_type_struct, nir_deref_type_nir_deref_type_var, nir_function_impl,
    nir_if, nir_instr, nir_instr_type_nir_instr_type_alu, nir_instr_type_nir_instr_type_deref,
    nir_instr_type_nir_instr_type_intrinsic, nir_instr_type_nir_instr_type_jump,
    nir_instr_type_nir_instr_type_load_const, nir_instr_type_nir_instr_type_phi,
    nir_instr_type_nir_instr_type_tex, nir_instr_type_nir_instr_type_undef, nir_intrinsic_instr,
    nir_intrinsic_op, nir_jump_instr, nir_jump_type_nir_jump_break,
    nir_jump_type_nir_jump_continue, nir_load_const_instr, nir_loop, nir_phi_instr, nir_src,
    nir_tex_instr, nir_tex_src_type_nir_tex_src_sampler_2_deref,
    nir_tex_src_type_nir_tex_src_sampler_deref, nir_tex_src_type_nir_tex_src_sampler_handle,
    nir_tex_src_type_nir_tex_src_sampler_offset, nir_tex_src_type_nir_tex_src_texture_2_deref,
    nir_tex_src_type_nir_tex_src_texture_deref, nir_tex_src_type_nir_tex_src_texture_handle,
    nir_tex_src_type_nir_tex_src_texture_offset, nir_texop_nir_texop_sparse_residency_intel,
    nir_texop_nir_texop_sparse_residency_txf_intel, nir_undef_instr, nir_variable_mode,
    nir_variable_mode_nir_var_mem_constant, nir_variable_mode_nir_var_mem_global,
    nir_variable_mode_nir_var_mem_push_const, nir_variable_mode_nir_var_mem_shared,
    nir_variable_mode_nir_var_mem_ssbo, nir_variable_mode_nir_var_mem_task_payload,
    nir_variable_mode_nir_var_mem_ubo, nir_variable_mode_nir_var_uniform,
};
use lg1xx_nir_bindings::generated::{
    nir_intrinsic_op_nir_intrinsic_cmat_get_coordinate, nir_intrinsic_op_nir_intrinsic_cmat_length,
    nir_intrinsic_op_nir_intrinsic_load_aa_line_width,
    nir_intrinsic_op_nir_intrinsic_load_abort_buffer_address,
    nir_intrinsic_op_nir_intrinsic_load_abort_buffer_size,
    nir_intrinsic_op_nir_intrinsic_load_active_subgroup_count_agx,
    nir_intrinsic_op_nir_intrinsic_load_alpha_reference_amd,
    nir_intrinsic_op_nir_intrinsic_load_alpha_to_coverage_enable_ir3,
    nir_intrinsic_op_nir_intrinsic_load_barycentric_optimize_amd,
    nir_intrinsic_op_nir_intrinsic_load_base_global_invocation_id,
    nir_intrinsic_op_nir_intrinsic_load_base_instance,
    nir_intrinsic_op_nir_intrinsic_load_base_vertex,
    nir_intrinsic_op_nir_intrinsic_load_base_workgroup_id,
    nir_intrinsic_op_nir_intrinsic_load_blend_const_color_a_float,
    nir_intrinsic_op_nir_intrinsic_load_blend_const_color_aaaa8888_unorm,
    nir_intrinsic_op_nir_intrinsic_load_blend_const_color_b_float,
    nir_intrinsic_op_nir_intrinsic_load_blend_const_color_g_float,
    nir_intrinsic_op_nir_intrinsic_load_blend_const_color_r_float,
    nir_intrinsic_op_nir_intrinsic_load_blend_const_color_rgba,
    nir_intrinsic_op_nir_intrinsic_load_blend_const_color_rgba8888_unorm,
    nir_intrinsic_op_nir_intrinsic_load_blend_descriptor_pan,
    nir_intrinsic_op_nir_intrinsic_load_btd_global_arg_addr_intel,
    nir_intrinsic_op_nir_intrinsic_load_btd_local_arg_addr_intel,
    nir_intrinsic_op_nir_intrinsic_load_btd_shader_type_intel,
    nir_intrinsic_op_nir_intrinsic_load_call_return_address_amd,
    nir_intrinsic_op_nir_intrinsic_load_clamp_vertex_color_amd,
    nir_intrinsic_op_nir_intrinsic_load_clip_half_line_width_amd,
    nir_intrinsic_op_nir_intrinsic_load_const_buf_base_addr_lvp,
    nir_intrinsic_op_nir_intrinsic_load_constant_base_ptr,
    nir_intrinsic_op_nir_intrinsic_load_core_count_arm,
    nir_intrinsic_op_nir_intrinsic_load_core_max_id_arm,
    nir_intrinsic_op_nir_intrinsic_load_cull_any_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_face_negative_determinant_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_face_positive_determinant_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_line_viewport_xy_scale_and_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_small_line_precision_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_small_lines_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_small_triangle_precision_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_small_triangles_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_triangle_viewport_xy_scale_and_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_debug_log_desc_amd,
    nir_intrinsic_op_nir_intrinsic_load_descriptor_set_agx,
    nir_intrinsic_op_nir_intrinsic_load_draw_id,
    nir_intrinsic_op_nir_intrinsic_load_esgs_vertex_stride_amd,
    nir_intrinsic_op_nir_intrinsic_load_fb_layers_v3d,
    nir_intrinsic_op_nir_intrinsic_load_fbfetch_image_desc_amd,
    nir_intrinsic_op_nir_intrinsic_load_fbfetch_image_fmask_desc_amd,
    nir_intrinsic_op_nir_intrinsic_load_fep_w_v3d,
    nir_intrinsic_op_nir_intrinsic_load_first_vertex,
    nir_intrinsic_op_nir_intrinsic_load_force_vrs_rates_amd,
    nir_intrinsic_op_nir_intrinsic_load_frag_shading_rate_intel,
    nir_intrinsic_op_nir_intrinsic_load_frame_arg_pan,
    nir_intrinsic_op_nir_intrinsic_load_front_face_select_amd,
    nir_intrinsic_op_nir_intrinsic_load_fs_config_intel,
    nir_intrinsic_op_nir_intrinsic_load_fs_start_intel,
    nir_intrinsic_op_nir_intrinsic_load_fs_z_c_intel,
    nir_intrinsic_op_nir_intrinsic_load_fs_z_c0_intel,
    nir_intrinsic_op_nir_intrinsic_load_gs_wave_id_amd,
    nir_intrinsic_op_nir_intrinsic_load_hs_out_patch_data_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_hs_patch_stride_ir3,
    nir_intrinsic_op_nir_intrinsic_load_indirect_address_intel,
    nir_intrinsic_op_nir_intrinsic_load_is_indexed_draw,
    nir_intrinsic_op_nir_intrinsic_load_lds_ngg_gs_out_vertex_base_amd,
    nir_intrinsic_op_nir_intrinsic_load_line_width,
    nir_intrinsic_op_nir_intrinsic_load_lshs_vertex_stride_amd,
    nir_intrinsic_op_nir_intrinsic_load_max_polygon_intel,
    nir_intrinsic_op_nir_intrinsic_load_merged_wave_info_amd,
    nir_intrinsic_op_nir_intrinsic_load_msaa_rate_intel,
    nir_intrinsic_op_nir_intrinsic_load_multisampled_pan,
    nir_intrinsic_op_nir_intrinsic_load_noperspective_varyings_pan,
    nir_intrinsic_op_nir_intrinsic_load_num_subgroups,
    nir_intrinsic_op_nir_intrinsic_load_num_vertices,
    nir_intrinsic_op_nir_intrinsic_load_num_vertices_per_primitive_amd,
    nir_intrinsic_op_nir_intrinsic_load_num_workgroups,
    nir_intrinsic_op_nir_intrinsic_load_ordered_id_amd,
    nir_intrinsic_op_nir_intrinsic_load_patch_vertices_in,
    nir_intrinsic_op_nir_intrinsic_load_pipeline_stat_query_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_poly_line_smooth_enabled,
    nir_intrinsic_op_nir_intrinsic_load_polygon_stipple_buffer_amd,
    nir_intrinsic_op_nir_intrinsic_load_preamble,
    nir_intrinsic_op_nir_intrinsic_load_prim_gen_query_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_prim_xfb_query_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_primitive_location_ir3,
    nir_intrinsic_op_nir_intrinsic_load_printf_buffer_address,
    nir_intrinsic_op_nir_intrinsic_load_printf_buffer_size,
    nir_intrinsic_op_nir_intrinsic_load_provoking_vtx_amd,
    nir_intrinsic_op_nir_intrinsic_load_provoking_vtx_in_prim_amd,
    nir_intrinsic_op_nir_intrinsic_load_ps_iter_mask_amd,
    nir_intrinsic_op_nir_intrinsic_load_push_constant_zink,
    nir_intrinsic_op_nir_intrinsic_load_rasterization_primitive_amd,
    nir_intrinsic_op_nir_intrinsic_load_rasterization_samples_amd,
    nir_intrinsic_op_nir_intrinsic_load_rasterization_stream,
    nir_intrinsic_op_nir_intrinsic_load_raw_vertex_offset,
    nir_intrinsic_op_nir_intrinsic_load_ray_base_mem_addr_intel,
    nir_intrinsic_op_nir_intrinsic_load_ray_hw_stack_size_intel,
    nir_intrinsic_op_nir_intrinsic_load_ray_launch_size,
    nir_intrinsic_op_nir_intrinsic_load_ray_num_dss_rt_stacks_intel,
    nir_intrinsic_op_nir_intrinsic_load_ray_query_global_intel,
    nir_intrinsic_op_nir_intrinsic_load_reloc_const_intel,
    nir_intrinsic_op_nir_intrinsic_load_resume_shader_address_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_attr_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_attr_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_es2gs_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_esgs_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_gs2vs_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_gsvs_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_mesh_scratch_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_mesh_scratch_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_task_draw_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_task_payload_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_tess_factors_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_tess_factors_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_tess_offchip_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_tess_offchip_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_ro_sink_address_poly,
    nir_intrinsic_op_nir_intrinsic_load_root_agx,
    nir_intrinsic_op_nir_intrinsic_load_rt_conversion_pan,
    nir_intrinsic_op_nir_intrinsic_load_sample_positions_intel,
    nir_intrinsic_op_nir_intrinsic_load_sample_positions_pan,
    nir_intrinsic_op_nir_intrinsic_load_samples_log2_agx,
    nir_intrinsic_op_nir_intrinsic_load_scalar_arg_amd,
    nir_intrinsic_op_nir_intrinsic_load_shader_output_pan,
    nir_intrinsic_op_nir_intrinsic_load_simd_width_intel,
    nir_intrinsic_op_nir_intrinsic_load_sm_count_nv,
    nir_intrinsic_op_nir_intrinsic_load_streamout_buffer_amd,
    nir_intrinsic_op_nir_intrinsic_load_streamout_config_amd,
    nir_intrinsic_op_nir_intrinsic_load_streamout_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_streamout_write_index_amd,
    nir_intrinsic_op_nir_intrinsic_load_subgroup_id_shift_ir3,
    nir_intrinsic_op_nir_intrinsic_load_subgroup_size,
    nir_intrinsic_op_nir_intrinsic_load_task_ring_entry_amd,
    nir_intrinsic_op_nir_intrinsic_load_tcs_mem_attrib_stride,
    nir_intrinsic_op_nir_intrinsic_load_tcs_num_patches_amd,
    nir_intrinsic_op_nir_intrinsic_load_tcs_primitive_mode_amd,
    nir_intrinsic_op_nir_intrinsic_load_tcs_tess_levels_to_tes_amd,
    nir_intrinsic_op_nir_intrinsic_load_tess_config_intel,
    nir_intrinsic_op_nir_intrinsic_load_tess_factor_base_ir3,
    nir_intrinsic_op_nir_intrinsic_load_tess_level_inner_default,
    nir_intrinsic_op_nir_intrinsic_load_tess_level_outer_default,
    nir_intrinsic_op_nir_intrinsic_load_tess_param_base_ir3,
    nir_intrinsic_op_nir_intrinsic_load_topology_id_intel,
    nir_intrinsic_op_nir_intrinsic_load_ttmp_register_amd,
    nir_intrinsic_op_nir_intrinsic_load_use_float_frag_coord_xy_amd,
    nir_intrinsic_op_nir_intrinsic_load_use_quad_pos_amd,
    nir_intrinsic_op_nir_intrinsic_load_use_sample_mask_in_amd,
    nir_intrinsic_op_nir_intrinsic_load_user_clip_plane,
    nir_intrinsic_op_nir_intrinsic_load_user_data_amd,
    nir_intrinsic_op_nir_intrinsic_load_viewport_offset,
    nir_intrinsic_op_nir_intrinsic_load_viewport_scale,
    nir_intrinsic_op_nir_intrinsic_load_viewport_x_offset,
    nir_intrinsic_op_nir_intrinsic_load_viewport_x_scale,
    nir_intrinsic_op_nir_intrinsic_load_viewport_y_offset,
    nir_intrinsic_op_nir_intrinsic_load_viewport_y_scale,
    nir_intrinsic_op_nir_intrinsic_load_viewport_z_offset,
    nir_intrinsic_op_nir_intrinsic_load_viewport_z_scale,
    nir_intrinsic_op_nir_intrinsic_load_vs_primitive_stride_ir3,
    nir_intrinsic_op_nir_intrinsic_load_vs_vertex_stride_ir3,
    nir_intrinsic_op_nir_intrinsic_load_warp_max_id_arm,
    nir_intrinsic_op_nir_intrinsic_load_warps_per_sm_nv,
    nir_intrinsic_op_nir_intrinsic_load_work_dim,
    nir_intrinsic_op_nir_intrinsic_load_workgroup_num_input_primitives_amd,
    nir_intrinsic_op_nir_intrinsic_load_workgroup_num_input_vertices_amd,
    nir_intrinsic_op_nir_intrinsic_load_workgroup_size,
    nir_intrinsic_op_nir_intrinsic_load_xfb_address,
    nir_intrinsic_op_nir_intrinsic_load_xfb_state_address_gfx12_amd,
    nir_intrinsic_op_nir_intrinsic_optimization_barrier_sgpr_amd,
    nir_intrinsic_op_nir_intrinsic_preamble_start_ir3,
    nir_intrinsic_op_nir_intrinsic_read_handle_intel,
    nir_intrinsic_op_nir_intrinsic_select_active_intel,
    nir_intrinsic_op_nir_intrinsic_subgroup_barrier_index_intel,
    nir_intrinsic_op_nir_intrinsic_test_fs_config_intel,
    nir_intrinsic_op_nir_intrinsic_unit_test_uniform_input,
};

/// Number of inputs of each ALU opcode, indexed by `nir_op` value `0..451`.
/// This is `nir_op_infos[op].num_inputs`, ported data standing in for the
/// un-linkable `nir_op_infos` extern. It is a hand-checked one-off port of the
/// dev env Mesa build tree's `nir_opcodes.py`, pinned by spot tests below, and a
/// drift gate like the bindings gen-nir gate is a `RUST_PORT.md` watch item.
#[rustfmt::skip]
static ALU_NUM_INPUTS: [u8; 452] = [
    3, 2, 3, 3, 3, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 3, 3, 1, 2, 2, 3, 3, 2, 2, 2, 2, 3, 3, 3,
    2, 2, 2, 1, 4, 3, 1, 3, 2, 2, 3, 3, 1, 1, 3, 3,
    1, 3, 4, 2, 2, 2, 2, 3, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 1,
    1, 1, 2, 1, 1, 1, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1,
    3, 3, 3, 1, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 3,
    2, 2, 2, 2, 2, 2, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2,
    1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 2, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1,
    2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 1,
    2, 3, 2, 2, 3, 3, 3, 2, 2, 2, 2, 1, 1, 2, 2, 2,
    2, 3, 2, 2, 2, 3, 3, 3, 3, 4, 2, 2, 2, 4, 2, 2,
    2, 2, 2, 2, 2, 2, 2, 1, 1, 2, 2, 2, 2, 2, 2, 2,
    2, 1, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 1, 3,
    3, 1, 1, 1, 1, 2, 1, 2, 1, 4, 2, 2, 1, 2, 1, 1,
    1, 2, 2, 1, 1, 1, 1, 2, 1, 1, 1, 1, 3, 3, 3, 3,
    3, 3, 3, 3, 3, 3, 3, 2, 2, 3, 3, 3, 3, 3, 2, 2,
    1, 3, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 3, 2,
    2, 2, 3, 3, 1, 2, 1, 3, 3, 3, 3, 1, 1, 2, 2, 2,
    2, 3, 2, 2, 2, 3, 3, 4, 3, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 16, 2,
    3, 4, 5, 8,
];

/// Whether each intrinsic has a destination, indexed by `nir_intrinsic_op`
/// value `0..964`. This is `nir_intrinsic_infos[op].has_dest`, ported data
/// standing in for the un-linkable `nir_intrinsic_infos` extern. A hand-checked
/// one-off port of the dev env Mesa build tree's `nir_intrinsics.py`, pinned by
/// spot tests below, the same `RUST_PORT.md` drift-gate watch item as above.
#[rustfmt::skip]
static NIR_INTRINSIC_HAS_DEST: [u8; 965] = [
    0, 0, 1, 1, 1, 1, 1, 1, 0, 1, 0, 0, 0, 0, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 0, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 0, 1,
    0, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0, 1, 1, 0, 1, 0,
    1, 1, 0, 1, 1, 1, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0,
    0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 0, 0, 0, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 1, 1, 1,
    0, 1, 1, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 1, 1, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    0, 1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 1, 1, 0, 1, 1,
    1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 1,
    1, 1, 0, 1, 1, 1, 1, 0, 1, 0, 0, 0, 1, 0, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 1,
    0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 0, 1, 1, 1, 0, 1, 0, 1, 1, 1, 1,
    1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1,
    1, 1, 1, 1, 0, 1, 1, 0, 0, 0, 1, 1, 1, 1, 1, 1,
    0, 0, 0, 1, 0, 1, 1, 0, 0, 0, 1, 1, 1, 1, 1, 1,
    1, 0, 1, 0, 1,
];

/// Intrinsic enum values the upstream divergence analysis marks uniformly for
/// every intrinsic in this set, the unconditional `is_divergent = false` group,
/// at default options. A hand-checked one-off port, the same `RUST_PORT.md`
/// drift-gate watch item as the source-count tables.
#[rustfmt::skip]
static INTRINSIC_ALWAYS_UNIFORM: &[nir_intrinsic_op] = &[
    nir_intrinsic_op_nir_intrinsic_load_preamble, nir_intrinsic_op_nir_intrinsic_load_push_constant_zink, nir_intrinsic_op_nir_intrinsic_load_work_dim, nir_intrinsic_op_nir_intrinsic_load_num_workgroups,
    nir_intrinsic_op_nir_intrinsic_load_workgroup_size, nir_intrinsic_op_nir_intrinsic_load_num_subgroups, nir_intrinsic_op_nir_intrinsic_load_ray_launch_size, nir_intrinsic_op_nir_intrinsic_load_subgroup_size,
    nir_intrinsic_op_nir_intrinsic_load_subgroup_id_shift_ir3, nir_intrinsic_op_nir_intrinsic_load_base_instance, nir_intrinsic_op_nir_intrinsic_load_base_vertex, nir_intrinsic_op_nir_intrinsic_load_raw_vertex_offset,
    nir_intrinsic_op_nir_intrinsic_load_first_vertex, nir_intrinsic_op_nir_intrinsic_load_draw_id, nir_intrinsic_op_nir_intrinsic_load_is_indexed_draw, nir_intrinsic_op_nir_intrinsic_load_viewport_scale,
    nir_intrinsic_op_nir_intrinsic_load_user_clip_plane, nir_intrinsic_op_nir_intrinsic_load_viewport_x_scale, nir_intrinsic_op_nir_intrinsic_load_viewport_y_scale, nir_intrinsic_op_nir_intrinsic_load_viewport_z_scale,
    nir_intrinsic_op_nir_intrinsic_load_viewport_offset, nir_intrinsic_op_nir_intrinsic_load_viewport_x_offset, nir_intrinsic_op_nir_intrinsic_load_viewport_y_offset, nir_intrinsic_op_nir_intrinsic_load_viewport_z_offset,
    nir_intrinsic_op_nir_intrinsic_load_cull_triangle_viewport_xy_scale_and_offset_amd, nir_intrinsic_op_nir_intrinsic_load_cull_line_viewport_xy_scale_and_offset_amd, nir_intrinsic_op_nir_intrinsic_load_blend_const_color_a_float, nir_intrinsic_op_nir_intrinsic_load_blend_const_color_b_float,
    nir_intrinsic_op_nir_intrinsic_load_blend_const_color_g_float, nir_intrinsic_op_nir_intrinsic_load_blend_const_color_r_float, nir_intrinsic_op_nir_intrinsic_load_blend_const_color_rgba, nir_intrinsic_op_nir_intrinsic_load_blend_const_color_aaaa8888_unorm,
    nir_intrinsic_op_nir_intrinsic_load_blend_const_color_rgba8888_unorm, nir_intrinsic_op_nir_intrinsic_load_line_width, nir_intrinsic_op_nir_intrinsic_load_aa_line_width, nir_intrinsic_op_nir_intrinsic_load_xfb_address,
    nir_intrinsic_op_nir_intrinsic_load_rasterization_stream, nir_intrinsic_op_nir_intrinsic_load_num_vertices, nir_intrinsic_op_nir_intrinsic_load_fb_layers_v3d, nir_intrinsic_op_nir_intrinsic_load_fep_w_v3d,
    nir_intrinsic_op_nir_intrinsic_load_tcs_num_patches_amd, nir_intrinsic_op_nir_intrinsic_load_tcs_tess_levels_to_tes_amd, nir_intrinsic_op_nir_intrinsic_load_tcs_primitive_mode_amd, nir_intrinsic_op_nir_intrinsic_load_patch_vertices_in,
    nir_intrinsic_op_nir_intrinsic_load_ring_tess_factors_amd, nir_intrinsic_op_nir_intrinsic_load_ring_tess_offchip_amd, nir_intrinsic_op_nir_intrinsic_load_ring_tess_factors_offset_amd, nir_intrinsic_op_nir_intrinsic_load_ring_tess_offchip_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_mesh_scratch_amd, nir_intrinsic_op_nir_intrinsic_load_ring_mesh_scratch_offset_amd, nir_intrinsic_op_nir_intrinsic_load_ring_esgs_amd, nir_intrinsic_op_nir_intrinsic_load_ring_es2gs_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_task_draw_amd, nir_intrinsic_op_nir_intrinsic_load_ring_task_payload_amd, nir_intrinsic_op_nir_intrinsic_load_rasterization_samples_amd, nir_intrinsic_op_nir_intrinsic_load_ring_gsvs_amd,
    nir_intrinsic_op_nir_intrinsic_load_ring_gs2vs_offset_amd, nir_intrinsic_op_nir_intrinsic_load_streamout_config_amd, nir_intrinsic_op_nir_intrinsic_load_streamout_write_index_amd, nir_intrinsic_op_nir_intrinsic_load_streamout_offset_amd,
    nir_intrinsic_op_nir_intrinsic_load_task_ring_entry_amd, nir_intrinsic_op_nir_intrinsic_load_ring_attr_amd, nir_intrinsic_op_nir_intrinsic_load_ring_attr_offset_amd, nir_intrinsic_op_nir_intrinsic_load_provoking_vtx_amd,
    nir_intrinsic_op_nir_intrinsic_load_sample_positions_pan, nir_intrinsic_op_nir_intrinsic_load_shader_output_pan, nir_intrinsic_op_nir_intrinsic_load_blend_descriptor_pan, nir_intrinsic_op_nir_intrinsic_load_workgroup_num_input_vertices_amd,
    nir_intrinsic_op_nir_intrinsic_load_workgroup_num_input_primitives_amd, nir_intrinsic_op_nir_intrinsic_load_pipeline_stat_query_enabled_amd, nir_intrinsic_op_nir_intrinsic_load_prim_gen_query_enabled_amd, nir_intrinsic_op_nir_intrinsic_load_prim_xfb_query_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_merged_wave_info_amd, nir_intrinsic_op_nir_intrinsic_load_clamp_vertex_color_amd, nir_intrinsic_op_nir_intrinsic_load_cull_face_negative_determinant_enabled_amd, nir_intrinsic_op_nir_intrinsic_load_cull_face_positive_determinant_enabled_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_small_triangles_enabled_amd, nir_intrinsic_op_nir_intrinsic_load_cull_small_lines_enabled_amd, nir_intrinsic_op_nir_intrinsic_load_cull_any_enabled_amd, nir_intrinsic_op_nir_intrinsic_load_cull_small_triangle_precision_amd,
    nir_intrinsic_op_nir_intrinsic_load_cull_small_line_precision_amd, nir_intrinsic_op_nir_intrinsic_load_user_data_amd, nir_intrinsic_op_nir_intrinsic_load_force_vrs_rates_amd, nir_intrinsic_op_nir_intrinsic_load_tess_level_inner_default,
    nir_intrinsic_op_nir_intrinsic_load_tess_level_outer_default, nir_intrinsic_op_nir_intrinsic_load_resume_shader_address_amd, nir_intrinsic_op_nir_intrinsic_load_reloc_const_intel, nir_intrinsic_op_nir_intrinsic_load_btd_global_arg_addr_intel,
    nir_intrinsic_op_nir_intrinsic_load_btd_local_arg_addr_intel, nir_intrinsic_op_nir_intrinsic_load_simd_width_intel, nir_intrinsic_op_nir_intrinsic_load_ray_num_dss_rt_stacks_intel, nir_intrinsic_op_nir_intrinsic_load_topology_id_intel,
    nir_intrinsic_op_nir_intrinsic_load_lshs_vertex_stride_amd, nir_intrinsic_op_nir_intrinsic_load_esgs_vertex_stride_amd, nir_intrinsic_op_nir_intrinsic_load_hs_out_patch_data_offset_amd, nir_intrinsic_op_nir_intrinsic_load_clip_half_line_width_amd,
    nir_intrinsic_op_nir_intrinsic_load_num_vertices_per_primitive_amd, nir_intrinsic_op_nir_intrinsic_load_streamout_buffer_amd, nir_intrinsic_op_nir_intrinsic_load_ordered_id_amd, nir_intrinsic_op_nir_intrinsic_load_gs_wave_id_amd,
    nir_intrinsic_op_nir_intrinsic_load_provoking_vtx_in_prim_amd, nir_intrinsic_op_nir_intrinsic_load_lds_ngg_gs_out_vertex_base_amd, nir_intrinsic_op_nir_intrinsic_load_btd_shader_type_intel, nir_intrinsic_op_nir_intrinsic_load_base_global_invocation_id,
    nir_intrinsic_op_nir_intrinsic_load_base_workgroup_id, nir_intrinsic_op_nir_intrinsic_load_alpha_reference_amd, nir_intrinsic_op_nir_intrinsic_load_barycentric_optimize_amd, nir_intrinsic_op_nir_intrinsic_load_poly_line_smooth_enabled,
    nir_intrinsic_op_nir_intrinsic_load_rasterization_primitive_amd, nir_intrinsic_op_nir_intrinsic_unit_test_uniform_input, nir_intrinsic_op_nir_intrinsic_load_debug_log_desc_amd, nir_intrinsic_op_nir_intrinsic_load_xfb_state_address_gfx12_amd,
    nir_intrinsic_op_nir_intrinsic_cmat_length, nir_intrinsic_op_nir_intrinsic_cmat_get_coordinate, nir_intrinsic_op_nir_intrinsic_load_vs_primitive_stride_ir3, nir_intrinsic_op_nir_intrinsic_load_vs_vertex_stride_ir3,
    nir_intrinsic_op_nir_intrinsic_load_hs_patch_stride_ir3, nir_intrinsic_op_nir_intrinsic_load_tess_factor_base_ir3, nir_intrinsic_op_nir_intrinsic_load_tess_param_base_ir3, nir_intrinsic_op_nir_intrinsic_load_primitive_location_ir3,
    nir_intrinsic_op_nir_intrinsic_preamble_start_ir3, nir_intrinsic_op_nir_intrinsic_optimization_barrier_sgpr_amd, nir_intrinsic_op_nir_intrinsic_load_fbfetch_image_fmask_desc_amd, nir_intrinsic_op_nir_intrinsic_load_fbfetch_image_desc_amd,
    nir_intrinsic_op_nir_intrinsic_load_polygon_stipple_buffer_amd, nir_intrinsic_op_nir_intrinsic_load_use_float_frag_coord_xy_amd, nir_intrinsic_op_nir_intrinsic_load_use_quad_pos_amd, nir_intrinsic_op_nir_intrinsic_load_ps_iter_mask_amd,
    nir_intrinsic_op_nir_intrinsic_load_use_sample_mask_in_amd, nir_intrinsic_op_nir_intrinsic_load_front_face_select_amd, nir_intrinsic_op_nir_intrinsic_load_tcs_mem_attrib_stride, nir_intrinsic_op_nir_intrinsic_load_printf_buffer_address,
    nir_intrinsic_op_nir_intrinsic_load_printf_buffer_size, nir_intrinsic_op_nir_intrinsic_load_abort_buffer_address, nir_intrinsic_op_nir_intrinsic_load_abort_buffer_size, nir_intrinsic_op_nir_intrinsic_load_samples_log2_agx,
    nir_intrinsic_op_nir_intrinsic_load_active_subgroup_count_agx, nir_intrinsic_op_nir_intrinsic_load_root_agx, nir_intrinsic_op_nir_intrinsic_load_descriptor_set_agx, nir_intrinsic_op_nir_intrinsic_load_sm_count_nv,
    nir_intrinsic_op_nir_intrinsic_load_warps_per_sm_nv, nir_intrinsic_op_nir_intrinsic_load_fs_config_intel, nir_intrinsic_op_nir_intrinsic_load_constant_base_ptr, nir_intrinsic_op_nir_intrinsic_load_const_buf_base_addr_lvp,
    nir_intrinsic_op_nir_intrinsic_load_max_polygon_intel, nir_intrinsic_op_nir_intrinsic_load_fs_start_intel, nir_intrinsic_op_nir_intrinsic_load_fs_z_c_intel, nir_intrinsic_op_nir_intrinsic_load_fs_z_c0_intel,
    nir_intrinsic_op_nir_intrinsic_load_ray_base_mem_addr_intel, nir_intrinsic_op_nir_intrinsic_load_ray_hw_stack_size_intel, nir_intrinsic_op_nir_intrinsic_load_core_count_arm, nir_intrinsic_op_nir_intrinsic_load_core_max_id_arm,
    nir_intrinsic_op_nir_intrinsic_load_warp_max_id_arm, nir_intrinsic_op_nir_intrinsic_load_tess_config_intel, nir_intrinsic_op_nir_intrinsic_load_ray_query_global_intel, nir_intrinsic_op_nir_intrinsic_load_call_return_address_amd,
    nir_intrinsic_op_nir_intrinsic_load_indirect_address_intel, nir_intrinsic_op_nir_intrinsic_load_alpha_to_coverage_enable_ir3, nir_intrinsic_op_nir_intrinsic_load_frag_shading_rate_intel, nir_intrinsic_op_nir_intrinsic_load_sample_positions_intel,
    nir_intrinsic_op_nir_intrinsic_load_msaa_rate_intel, nir_intrinsic_op_nir_intrinsic_test_fs_config_intel, nir_intrinsic_op_nir_intrinsic_select_active_intel, nir_intrinsic_op_nir_intrinsic_read_handle_intel,
    nir_intrinsic_op_nir_intrinsic_load_ttmp_register_amd, nir_intrinsic_op_nir_intrinsic_load_scalar_arg_amd, nir_intrinsic_op_nir_intrinsic_load_ro_sink_address_poly, nir_intrinsic_op_nir_intrinsic_load_frame_arg_pan,
    nir_intrinsic_op_nir_intrinsic_load_noperspective_varyings_pan, nir_intrinsic_op_nir_intrinsic_load_multisampled_pan, nir_intrinsic_op_nir_intrinsic_load_rt_conversion_pan, nir_intrinsic_op_nir_intrinsic_subgroup_barrier_index_intel,
];

/// The mutable analysis state threaded through the control-flow walk, the port
/// of the upstream `struct divergence_state`. The `options` and `stage` fields
/// are dropped because the consumer passes default options and the ported
/// branches do not read the stage. The `loop_` field is a raw pointer because the
/// mutation pass walks the NIR with raw pointers, the analysis holds exclusive
/// access to the impl for the whole pass, and a borrowed loop would fight the
/// borrow checker at every control-flow navigation step.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the bool fields mirror the upstream struct divergence_state flags one to one, and splitting them into a separate type would diverge from the C the port is diffed against"
)]
#[derive(Debug, Copy, Clone)]
struct DivergenceState {
    /// The innermost loop being visited, `None` outside any loop.
    loop_: Option<*mut nir_loop>,
    /// True when the current loop header has a single predecessor, so every
    /// loop-body value is invariant at the header.
    loop_all_invariant: bool,
    /// True if some active invocations might take a different control-flow path.
    divergent_cf: bool,
    /// True if a divergent continue happened since the loop header.
    divergent_loop_continue: bool,
    /// True if a divergent break happened since the loop header.
    divergent_loop_break: bool,
    /// True while visiting a block for the first time, which resets divergence.
    first_visit: bool,
    /// True when visiting a block dominated by a loop with a divergent break,
    /// which makes a source's divergence depend on the loop rather than its def.
    consider_loop_invariance: bool,
}

impl DivergenceState {
    /// The initial state for one function impl, matching the upstream entry
    /// point's field defaults.
    fn new() -> Self {
        Self {
            loop_: None,
            loop_all_invariant: false,
            divergent_cf: false,
            divergent_loop_continue: false,
            divergent_loop_break: false,
            first_visit: true,
            consider_loop_invariance: false,
        }
    }
}

/// The `nir_def` a `nir_src` reads, or `None` for a source without an SSA def.
fn src_ssa(src: &nir_src) -> Option<&nir_def> {
    // SAFETY: src.ssa is either NULL, which as_ref yields None for, or a valid
    // nir_def the shader owns for as long as src.
    unsafe { src.ssa.as_ref() }
}

/// Whether a definition is divergent as read in `block`, the port of
/// `nir_def_is_divergent_at_use_block`. A def already marked divergent is
/// divergent everywhere. Otherwise a def used in the same control-flow node as
/// it was defined is not divergent, and a def computed in a loop with a divergent
/// break is divergent outside that loop unless it is loop invariant.
#[must_use]
pub(crate) fn is_divergent_at_use_block(def: &nir_def, block: &nir_block) -> bool {
    if def.divergent {
        return true;
    }

    // SAFETY: block.cf_node.parent is the enclosing control-flow node, NULL only
    // for an extracted node, and def_block reads the defining block's parent the
    // same way.
    let use_node = block.cf_node.parent;
    let def_node = def_block(def).map_or(std::ptr::null_mut(), |b| b.cf_node.parent);

    if std::ptr::eq(use_node, def_node) {
        return false;
    }

    let mut loop_invariant = def.loop_invariant;
    let mut cur = def_node;
    while !cur.is_null() {
        // SAFETY: cur is a non-null control-flow node from the parent chain.
        let Some(node) = (unsafe { cur.as_ref() }) else {
            break;
        };

        if node.type_ == nir_cf_node_type_nir_cf_node_loop {
            let mut invocation = use_node;
            let mut inside_loop = false;
            while !invocation.is_null() {
                if std::ptr::eq(invocation, cur) {
                    inside_loop = true;
                    break;
                }
                // SAFETY: invocation is a non-null control-flow node.
                invocation = match unsafe { invocation.as_ref() } {
                    Some(n) => n.parent,
                    None => break,
                };
            }
            if inside_loop {
                return false;
            }

            let divergent_break = as_loop(node).is_some_and(|l| l.divergent_break);
            if divergent_break && !loop_invariant {
                return true;
            }

            loop_invariant = false;
        }

        cur = node.parent;
    }

    false
}

/// Whether a source is divergent as read where it is used, the port of
/// `nir_src_is_divergent`, which combines the source's def with the block the
/// use reads it in.
#[must_use]
fn src_is_divergent(src: &nir_src) -> bool {
    let Some(ssa) = src_ssa(src) else {
        return false;
    };
    let Some(use_block) = src_get_block(src) else {
        return false;
    };
    is_divergent_at_use_block(ssa, use_block)
}

/// Whether a source is divergent for the current visit, the port of the inline
/// `src_divergent`. Outside a loop with a divergent break the def's own
/// `divergent` flag decides, inside one the full at-use-block check decides.
#[must_use]
fn src_divergent(src: &nir_src, state: &DivergenceState) -> bool {
    if !state.consider_loop_invariance {
        return src_ssa(src).is_some_and(|ssa| ssa.divergent);
    }
    src_is_divergent(src)
}

/// Whether a source is invariant with respect to `loop_`, the port of
/// `src_invariant`. A source defined before the loop's first block is invariant,
/// and otherwise a loop-invariant source whose innermost loop is `loop_` is
/// invariant.
#[must_use]
fn src_invariant(src: &nir_src, loop_: &nir_loop) -> bool {
    let Some(ssa) = src_ssa(src) else {
        return false;
    };
    let Some(first_block) = loop_first_block(loop_) else {
        return false;
    };
    let Some(def_block) = def_block(ssa) else {
        return false;
    };

    if def_block.index < first_block.index {
        return true;
    }
    if !ssa.loop_invariant {
        return false;
    }

    let mut cur = def_block.cf_node.parent;
    while !cur.is_null() {
        // SAFETY: cur is a non-null control-flow node from the parent chain.
        let Some(node) = (unsafe { cur.as_ref() }) else {
            return false;
        };
        if node.type_ == nir_cf_node_type_nir_cf_node_loop {
            return as_loop(node).is_some_and(|l| std::ptr::eq(l, loop_));
        }
        cur = node.parent;
    }

    false
}

/// Whether every source of an instruction is invariant with respect to `loop_`,
/// the port of the `nir_foreach_src(instr, src_invariant, loop)` walk. It
/// checks an ALU's inputs, a deref's parent and array index, a texture's
/// sources and a phi's predecessor sources, returns true for a `load_const` or
/// `undef`, which have no sources, and returns false for any other instruction.
#[must_use]
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir_divergence_analysis.c switches, so the names stay lowercase to match the upstream C"
)]
fn all_srcs_invariant(instr: &nir_instr, loop_: &nir_loop) -> bool {
    match instr.type_ {
        nir_instr_type_nir_instr_type_alu => {
            let Some(alu) = as_alu(instr) else {
                return false;
            };
            let Some(num) = alu_num_inputs(alu.op) else {
                return false;
            };
            // SAFETY: alu.src is the flexible array at the end of the ALU
            // instruction and num is the opcode's input count, so reading num
            // nir_alu_src elements from it stays within the instruction.
            let srcs = unsafe { std::slice::from_raw_parts(alu.src.as_ptr(), num) };
            srcs.iter().all(|s| src_invariant(&s.src, loop_))
        }
        nir_instr_type_nir_instr_type_deref => {
            let Some(deref) = as_deref(instr) else {
                return false;
            };
            if deref.deref_type != nir_deref_type_nir_deref_type_var {
                // SAFETY: a non-var deref stores its parent nir_src in the first
                // union member, so reading it here is within the deref.
                if !src_invariant(unsafe { &deref.__bindgen_anon_1.parent }, loop_) {
                    return false;
                }
            }
            if deref.deref_type == nir_deref_type_nir_deref_type_array
                || deref.deref_type == nir_deref_type_nir_deref_type_ptr_as_array
            {
                // SAFETY: an array deref stores its index in the second union
                // member's arr.index, so reading it here is within the deref.
                if !src_invariant(unsafe { &deref.__bindgen_anon_2.arr.index }, loop_) {
                    return false;
                }
            }
            true
        }
        nir_instr_type_nir_instr_type_tex => {
            let Some(tex) = as_tex(instr) else {
                return false;
            };
            // INFALLIBLE: num_srcs is a c_uint and every supported target has a
            // usize at least 32 bits wide, so the conversion never fails.
            let num = usize::try_from(tex.num_srcs).unwrap_or(0);
            // SAFETY: tex.src is the flexible array at the end of the texture
            // instruction and num_srcs counts its elements, so reading num_srcs
            // nir_tex_src elements from it stays within the instruction.
            let srcs = unsafe { std::slice::from_raw_parts(tex.src, num) };
            srcs.iter().all(|s| src_invariant(&s.src, loop_))
        }
        nir_instr_type_nir_instr_type_phi => {
            let Some(phi) = as_phi(instr) else {
                return false;
            };
            iter_phi_srcs(phi).all(|ps| src_invariant(&ps.src, loop_))
        }
        nir_instr_type_nir_instr_type_load_const | nir_instr_type_nir_instr_type_undef => true,
        _ => false,
    }
}

/// The input count of an ALU opcode, or `None` when the opcode is out of range.
/// `pub(crate)` so the instruction selector's regular `emit_alu` path resolves
/// the same source count the C++ reads from `nir_op_infos[].num_inputs`.
pub(crate) fn alu_num_inputs(op: u32) -> Option<usize> {
    let idx = usize::try_from(op).ok()?;
    ALU_NUM_INPUTS.get(idx).copied().map(usize::from)
}

/// The next real container node in an `exec_list` after `node`, or `None` at the
/// tail sentinel. The raw-pointer step of the `ExecListIter` walk for the
/// mutation pass: a real node's `next` is the following node or the tail, and
/// the tail sentinel's `next` is NULL, so a node whose `next`'s `next` is NULL is
/// the tail and ends the walk.
fn exec_list_next_real(node: *mut exec_node) -> Option<*mut exec_node> {
    // SAFETY: node is the head sentinel or a real node of a well-formed list the
    // analysis owns, so its next pointer is either NULL (past the end) or a
    // valid node.
    let next: *mut exec_node = unsafe { (*node).next };
    if next.is_null() {
        return None;
    }
    // SAFETY: next is a valid node, and its next is NULL only for the tail
    // sentinel, which is not a container, so this rejects it.
    if unsafe { (*next).next }.is_null() {
        return None;
    }
    Some(next)
}

/// An iterator over the phi instructions of a block as mutable pointers, the
/// `nir_foreach_phi` walk for the mutation pass. It yields `*mut nir_phi_instr`
/// so the caller can mark each phi's def without a borrowed reference the
/// in-place writes would alias.
struct PhiIter {
    cursor: *mut exec_node,
}

impl Iterator for PhiIter {
    type Item = *mut nir_phi_instr;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let next = exec_list_next_real(self.cursor)?;
            self.cursor = next;
            let instr: *mut nir_instr = next.cast::<nir_instr>();
            // SAFETY: instr is a valid instruction the block's list owns, so
            // reading its type is within the instruction.
            if unsafe { (*instr).type_ } == nir_instr_type_nir_instr_type_phi {
                return Some(next.cast::<nir_phi_instr>());
            }
        }
    }
}

/// Start a [`PhiIter`] over `block`'s instruction list.
fn phi_iter(block: *mut nir_block) -> PhiIter {
    // SAFETY: block is a valid block the analysis owns, so its instr_list is a
    // well-formed instruction list whose head sentinel the walk starts from.
    let list: *mut exec_list = unsafe { std::ptr::from_mut(&mut (*block).instr_list) };
    PhiIter {
        cursor: list.cast::<exec_node>(),
    }
}

/// The `nir_def` an instruction defines as a mutable pointer, or `None` for an
/// instruction that defines nothing. It recovers the def at the shared offset
/// `offset_of!(nir_undef_instr, def)` that every def-bearing instruction type
/// embeds its def at, the property the `nir.h` `nir_def_instr_nonconst`
/// `static_asserts` pin. A jump defines nothing, and the `call` and `cmat_call`
/// types are not verified to share that offset here, so this returns `None` for
/// them.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir_divergence_analysis.c switches, so the names stay lowercase to match the upstream C"
)]
fn instr_def_raw(instr: *mut nir_instr) -> Option<*mut nir_def> {
    const DEF_OFFSET: usize = std::mem::offset_of!(nir_undef_instr, def);
    // INFALLIBLE: the assertions pin the shared def offset the arithmetic below
    // relies on, the property the nir.h static_asserts guarantee.
    const _: () = assert!(DEF_OFFSET == 40);
    const _: () = assert!(std::mem::offset_of!(nir_alu_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_deref_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_tex_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_intrinsic_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_load_const_instr, def) == DEF_OFFSET);
    const _: () = assert!(std::mem::offset_of!(nir_phi_instr, def) == DEF_OFFSET);
    // SAFETY: instr.type_ is one of the def-bearing types verified above to embed
    // its nir_def at DEF_OFFSET, so adding DEF_OFFSET to the instruction address
    // lands on that def, a valid nir_def the analysis owns.
    match unsafe { (*instr).type_ } {
        nir_instr_type_nir_instr_type_alu
        | nir_instr_type_nir_instr_type_deref
        | nir_instr_type_nir_instr_type_tex
        | nir_instr_type_nir_instr_type_intrinsic
        | nir_instr_type_nir_instr_type_load_const
        | nir_instr_type_nir_instr_type_undef
        | nir_instr_type_nir_instr_type_phi => {
            // SAFETY: instr.type_ is one of the def-bearing types verified above
            // to embed its nir_def at DEF_OFFSET, so adding DEF_OFFSET to the
            // instruction address lands on that def, a valid nir_def the
            // analysis owns for the pass.
            Some(unsafe { instr.byte_add(DEF_OFFSET).cast::<nir_def>() })
        }
        _ => None,
    }
}

/// Whether a variable's storage mode is uniform, the port of
/// `nir_variable_mode_is_uniform`. A mode made only of uniform bits is uniform.
#[must_use]
fn variable_mode_is_uniform(mode: nir_variable_mode) -> bool {
    const UNIFORM_MODES: nir_variable_mode = nir_variable_mode_nir_var_uniform
        | nir_variable_mode_nir_var_mem_ubo
        | nir_variable_mode_nir_var_mem_push_const
        | nir_variable_mode_nir_var_mem_ssbo
        | nir_variable_mode_nir_var_mem_shared
        | nir_variable_mode_nir_var_mem_task_payload
        | nir_variable_mode_nir_var_mem_global
        | nir_variable_mode_nir_var_mem_constant;
    mode & !UNIFORM_MODES == 0
}

/// Whether a definition is divergent. `load_const` and `undef` defs are never
/// divergent, the port of `visit_def`, which always returns false.
#[must_use]
fn visit_def(_def: &nir_def, _state: &DivergenceState) -> bool {
    false
}

/// The divergence effect of a jump instruction, the port of `visit_jump`. A
/// divergent continue or break sets the loop's flag, halt and abort kill
/// invocations and add no divergence, and the unsupported return and goto forms
/// are treated as adding no divergence because structured control flow does not
/// contain them.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir_divergence_analysis.c switches, so the names stay lowercase to match the upstream C"
)]
fn visit_jump(jump: &nir_jump_instr, state: &mut DivergenceState) -> bool {
    match jump.type_ {
        nir_jump_type_nir_jump_continue => {
            if state.divergent_loop_continue {
                return false;
            }
            if state.divergent_cf {
                state.divergent_loop_continue = true;
            }
            state.divergent_loop_continue
        }
        nir_jump_type_nir_jump_break => {
            if state.divergent_loop_break {
                return false;
            }
            if state.divergent_cf {
                state.divergent_loop_break = true;
            }
            state.divergent_loop_break
        }
        // halt and abort kill invocations, and return and goto do not appear in
        // structured control flow, so every other jump type adds no divergence.
        _ => false,
    }
}

/// Whether an instruction is loop invariant, the port of
/// `instr_is_loop_invariant`. Outside a loop nothing is invariant, constants,
/// undefs and jumps are invariant, and an ALU, deref or texture instruction is
/// invariant when all its sources are. `nir_intrinsic_can_reorder` is an
/// un-linkable extern, so intrinsics are conservatively treated as not
/// invariant, and `call` and `cmat_call` are not invariant. The catch-all arm
/// returns false for all of them.
#[must_use]
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir_divergence_analysis.c switches, so the names stay lowercase to match the upstream C"
)]
fn instr_is_loop_invariant(instr: &nir_instr, state: &DivergenceState) -> bool {
    let Some(loop_) = state.loop_ else {
        return false;
    };
    match instr.type_ {
        nir_instr_type_nir_instr_type_load_const
        | nir_instr_type_nir_instr_type_undef
        | nir_instr_type_nir_instr_type_jump => true,
        nir_instr_type_nir_instr_type_alu
        | nir_instr_type_nir_instr_type_deref
        | nir_instr_type_nir_instr_type_tex => {
            // SAFETY: loop_ is the innermost loop the analysis owns for the pass,
            // and this reads the instruction's sources for the invariance check.
            all_srcs_invariant(instr, unsafe { &*loop_ })
        }
        _ => false,
    }
}

/// Whether an ALU instruction is divergent, the port of `visit_alu`. An
/// instruction whose def is already divergent stays divergent, otherwise the
/// instruction is divergent when any of its inputs is divergent. The
/// uniform-local-invocation-id-z source skip is dropped because it needs an
/// option the analysis does not set.
fn visit_alu(instr: *mut nir_alu_instr, state: &DivergenceState) -> bool {
    // SAFETY: instr is a valid ALU instruction the analysis owns for the pass.
    if unsafe { (*instr).def.divergent } {
        return false;
    }
    // SAFETY: instr is a valid ALU instruction, op is its opcode.
    let Some(num_src) = alu_num_inputs(unsafe { (*instr).op }) else {
        return true;
    };
    // SAFETY: instr is a valid ALU instruction the analysis owns for the pass,
    // so reading its src field head is within the instruction.
    let src_ptr = unsafe { (*instr).src.as_ptr() };
    // SAFETY: src_ptr is the flexible-array head and num_src is the opcode's
    // input count, so reading num_src nir_alu_src elements stays in bounds.
    let srcs = unsafe { std::slice::from_raw_parts(src_ptr, num_src) };
    for alu_src in srcs {
        if src_divergent(&alu_src.src, state) {
            // SAFETY: instr is the ALU instruction being visited, this is the
            // analysis's in-place divergence write.
            unsafe { (*instr).def.divergent = true };
            return true;
        }
    }
    false
}

/// Whether an intrinsic is divergent, the port of `visit_intrinsic` at default
/// options. An intrinsic without a destination has nothing to mark, and an
/// already-divergent def stays divergent. The always-uniform set is uniform, and
/// every other intrinsic is conservatively marked divergent, which over-approximates
/// and is safe for the rejecting consumer. The `ACCESS_SKIP_HELPERS` and
/// `ACCESS_SMEM_AMD` post-processing is dropped because both clauses only
/// ever affect an intrinsic carrying an access slot, and no always-uniform
/// intrinsic declares one in this Mesa, so neither can change a uniform
/// result. `ACCESS_SKIP_HELPERS` adds divergence and `ACCESS_SMEM_AMD`
/// removes it, and the port marks every non-uniform intrinsic divergent and
/// never clears a mark, covering both directions.
fn visit_intrinsic(instr: *mut nir_intrinsic_instr, _state: &DivergenceState) -> bool {
    // SAFETY: instr is a valid intrinsic instruction the analysis owns.
    let intrinsic = unsafe { (*instr).intrinsic };
    let Ok(idx) = usize::try_from(intrinsic) else {
        return false;
    };
    if NIR_INTRINSIC_HAS_DEST
        .get(idx)
        .is_none_or(|&has_dest| has_dest == 0)
    {
        return false;
    }
    // SAFETY: instr is a valid intrinsic instruction, def is its definition.
    if unsafe { (*instr).def.divergent } {
        return false;
    }
    let is_divergent = !INTRINSIC_ALWAYS_UNIFORM.contains(&intrinsic);
    // SAFETY: instr is the intrinsic being visited, this is the analysis's
    // in-place divergence write.
    unsafe { (*instr).def.divergent = is_divergent };
    is_divergent
}

/// Whether a texture instruction is divergent, the port of `visit_tex`. The
/// sparse-residency operations are divergent, the sampler and texture sources
/// are divergent only when their non-uniform flag is set, and any other source
/// makes the instruction divergent when it is divergent. Skipping helpers adds
/// divergence on its own.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir_divergence_analysis.c switches, so the names stay lowercase to match the upstream C"
)]
fn visit_tex(instr: *mut nir_tex_instr, state: &DivergenceState) -> bool {
    // SAFETY: instr is a valid texture instruction the analysis owns.
    if unsafe { (*instr).def.divergent } {
        return false;
    }
    // SAFETY: instr is a valid texture instruction, op is its texop.
    let op = unsafe { (*instr).op };
    if op == nir_texop_nir_texop_sparse_residency_intel
        || op == nir_texop_nir_texop_sparse_residency_txf_intel
    {
        return true;
    }
    // SAFETY: instr is a valid texture instruction the analysis owns, so its
    // sampler_non_uniform flag is within the instruction.
    let sampler_non_uniform = unsafe { (*instr).sampler_non_uniform };
    // SAFETY: instr is a valid texture instruction the analysis owns, so its
    // texture_non_uniform flag is within the instruction.
    let texture_non_uniform = unsafe { (*instr).texture_non_uniform };
    let mut is_divergent = false;
    // SAFETY: instr is a valid texture instruction the analysis owns, so its
    // num_srcs count is within the instruction.
    let num_srcs = unsafe { (*instr).num_srcs };
    // INFALLIBLE: num_srcs is a c_uint and every supported target has a usize
    // at least 32 bits wide, so the conversion never fails.
    let num = usize::try_from(num_srcs).unwrap_or(0);
    // SAFETY: instr is a valid texture instruction, so its src field is the head
    // of the source array within the instruction.
    let src_ptr = unsafe { (*instr).src };
    // SAFETY: src_ptr points at num_srcs nir_tex_src elements at the end of the
    // texture instruction, so from_raw_parts reads them in bounds.
    let srcs = unsafe { std::slice::from_raw_parts(src_ptr, num) };
    for tex_src in srcs {
        match tex_src.src_type {
            nir_tex_src_type_nir_tex_src_sampler_deref
            | nir_tex_src_type_nir_tex_src_sampler_2_deref
            | nir_tex_src_type_nir_tex_src_sampler_handle
            | nir_tex_src_type_nir_tex_src_sampler_offset => {
                is_divergent |= src_divergent(&tex_src.src, state) && sampler_non_uniform;
            }
            nir_tex_src_type_nir_tex_src_texture_deref
            | nir_tex_src_type_nir_tex_src_texture_2_deref
            | nir_tex_src_type_nir_tex_src_texture_handle
            | nir_tex_src_type_nir_tex_src_texture_offset => {
                is_divergent |= src_divergent(&tex_src.src, state) && texture_non_uniform;
            }
            _ => {
                is_divergent |= src_divergent(&tex_src.src, state);
            }
        }
    }
    // SAFETY: instr is a valid texture instruction, skip_helpers is its flag.
    if unsafe { (*instr).skip_helpers() } != 0 {
        is_divergent = true;
    }
    // SAFETY: instr is the texture being visited, this is the analysis's
    // in-place divergence write.
    unsafe { (*instr).def.divergent = is_divergent };
    is_divergent
}

/// Whether a deref instruction is divergent, the port of `visit_deref`. A var
/// deref is divergent unless its variable's mode is uniform, an array deref is
/// divergent when its index or parent is, and a cast is divergent when its parent
/// is. The system-value fake-intrinsic and the stage-gated shader-in and
/// shader-out uniformity of `nir_variable_is_uniform` are dropped, so those
/// variables are conservatively divergent.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir_divergence_analysis.c switches, so the names stay lowercase to match the upstream C"
)]
fn visit_deref(deref: *mut nir_deref_instr, state: &DivergenceState) -> bool {
    // SAFETY: deref is a valid deref instruction the analysis owns for the pass,
    // so the reborrow yields a valid &nir_deref_instr for the reads below.
    let deref_ref = unsafe { &*deref };
    if deref_ref.def.divergent {
        return false;
    }
    let deref_type = deref_ref.deref_type;
    let is_divergent = match deref_type {
        nir_deref_type_nir_deref_type_var => {
            // SAFETY: a var deref stores its nir_variable in the first union
            // member, so reading the member is within the deref.
            let var = unsafe { deref_ref.__bindgen_anon_1.var };
            // SAFETY: var is the nir_variable pointer the union stores, a valid
            // object the shader owns or NULL, so as_ref yields None or a valid
            // &nir_variable.
            let uniform =
                unsafe { var.as_ref() }.is_some_and(|v| variable_mode_is_uniform(v.data.mode()));
            !uniform
        }
        nir_deref_type_nir_deref_type_array
        | nir_deref_type_nir_deref_type_ptr_as_array
        | nir_deref_type_nir_deref_type_struct
        | nir_deref_type_nir_deref_type_array_wildcard => {
            let mut divergent = false;
            if deref_type == nir_deref_type_nir_deref_type_array
                || deref_type == nir_deref_type_nir_deref_type_ptr_as_array
            {
                // SAFETY: an array deref stores its index in the second union
                // member's arr.index, so reading the member is within the deref.
                divergent |= src_divergent(unsafe { &deref_ref.__bindgen_anon_2.arr.index }, state);
            }
            // SAFETY: a non-var deref stores its parent nir_src in the first
            // union member, so reading the member is within the deref.
            divergent |= src_divergent(unsafe { &deref_ref.__bindgen_anon_1.parent }, state);
            divergent
        }
        nir_deref_type_nir_deref_type_cast => {
            // SAFETY: a cast deref stores its parent nir_src in the first union
            // member, so reading the member is within the deref.
            let parent_src = unsafe { &deref_ref.__bindgen_anon_1.parent };
            let mut divergent = src_divergent(parent_src, state);
            // Upstream (nir_divergence_analysis.c:1325) ORs in the deref mode
            // when the parent source is not a deref, because a generic or
            // private pointer carries its uniformity in the mode, not a parent.
            let parent_is_deref = src_ssa(parent_src)
                .map(def_instr)
                .and_then(as_deref)
                .is_some();
            if !parent_is_deref {
                divergent |= !variable_mode_is_uniform(deref_ref.modes);
            }
            divergent
        }
        _ => true,
    };
    // SAFETY: deref is the deref being visited, the mutable reborrow yields a
    // valid &mut nir_deref_instr for the divergence write.
    let deref_mut = unsafe { &mut *deref };
    deref_mut.def.divergent = is_divergent;
    is_divergent
}

/// The divergence of one instruction, the port of `update_instr_divergence`,
/// dispatching on the instruction type. Jump and phi are handled by the
/// control-flow walk, and `call`, `cmat_call` and any other type fall to the
/// catch-all arm which is conservatively not divergent.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir_divergence_analysis.c switches, so the names stay lowercase to match the upstream C"
)]
fn update_instr_divergence(instr: *mut nir_instr, state: &DivergenceState) -> bool {
    // SAFETY: instr is a valid instruction, type_ is its type, and the cast in
    // each arm lands on the instruction type that arm's type_ names.
    match unsafe { (*instr).type_ } {
        nir_instr_type_nir_instr_type_alu => visit_alu(instr.cast::<nir_alu_instr>(), state),
        nir_instr_type_nir_instr_type_intrinsic => {
            visit_intrinsic(instr.cast::<nir_intrinsic_instr>(), state)
        }
        nir_instr_type_nir_instr_type_tex => visit_tex(instr.cast::<nir_tex_instr>(), state),
        nir_instr_type_nir_instr_type_load_const | nir_instr_type_nir_instr_type_undef => {
            let Some(def) = instr_def_raw(instr) else {
                return false;
            };
            // SAFETY: def is the def instr_def_raw recovered, a valid nir_def the
            // analysis owns for the pass, so the reborrow yields a valid ref.
            visit_def(unsafe { &*def }, state)
        }
        nir_instr_type_nir_instr_type_deref => visit_deref(instr.cast::<nir_deref_instr>(), state),
        _ => false,
    }
}

/// The divergence of one block, the port of `visit_block`. Each instruction's
/// def is reset on the first visit and then visited, jumps go through
/// `visit_jump`, and the block's divergent flag follows the control-flow state.
fn visit_block(block: *mut nir_block, state: &mut DivergenceState) -> bool {
    let mut has_changed = false;
    // SAFETY: block is a valid block the analysis owns, so its instr_list is a
    // well-formed instruction list the raw walk steps through.
    let list: *mut exec_list = unsafe { std::ptr::from_mut(&mut (*block).instr_list) };
    let mut cursor: *mut exec_node = list.cast::<exec_node>();
    while let Some(next) = exec_list_next_real(cursor) {
        cursor = next;
        let instr: *mut nir_instr = cursor.cast::<nir_instr>();
        // SAFETY: instr is a valid instruction the block's list owns.
        let type_ = unsafe { (*instr).type_ };
        if type_ == nir_instr_type_nir_instr_type_phi {
            continue;
        }
        if state.first_visit {
            // SAFETY: instr is a valid instruction the block's list owns, so the
            // reborrow yields a valid &nir_instr for the invariance check.
            let instr_ref = unsafe { &*instr };
            let invariant = state.loop_all_invariant || instr_is_loop_invariant(instr_ref, state);
            if let Some(def) = instr_def_raw(instr) {
                // SAFETY: def is the instruction's def, a valid nir_def the
                // analysis owns, so the mutable reborrow yields a valid
                // &mut nir_def for the first-visit reset.
                let def_mut = unsafe { &mut *def };
                def_mut.divergent = false;
                def_mut.loop_invariant = invariant;
            }
        }
        if type_ == nir_instr_type_nir_instr_type_jump {
            // SAFETY: instr is a valid jump instruction, as_jump reads it.
            if let Some(jump) = as_jump(unsafe { &*instr }) {
                has_changed |= visit_jump(jump, state);
            }
        } else {
            has_changed |= update_instr_divergence(instr, state);
        }
    }
    // SAFETY: block is a valid block the analysis owns, so the mutable reborrow
    // yields a valid &mut nir_block for the divergent flag.
    let block_mut = unsafe { &mut *block };
    if state.divergent_cf != block_mut.divergent {
        block_mut.divergent = state.divergent_cf;
        has_changed = true;
    }
    has_changed
}

/// The divergence of the phis that merge an `if`, the port of
/// `visit_if_merge_phi`. The phi is divergent when any source is divergent or
/// the branch condition is divergent. The `ignore_undef_if_phi_srcs` option is
/// dropped because the analysis does not set it, which makes the defined-source
/// count always irrelevant.
fn visit_if_merge_phi(phi: *mut nir_phi_instr, if_cond_divergent: bool) -> bool {
    // SAFETY: phi is a valid phi instruction the analysis owns.
    if unsafe { (*phi).def.divergent } {
        return false;
    }
    // The source scan reads through a borrowed phi and the divergence write
    // happens after the borrow ends, so the in-place write never aliases the
    // phi-source iterator.
    let mut any_divergent = false;
    // SAFETY: phi is a valid phi instruction the analysis owns for the pass, so
    // the reborrow yields a valid &nir_phi_instr the source scan reads.
    for phi_src in iter_phi_srcs(unsafe { &*phi }) {
        if src_is_divergent(&phi_src.src) {
            any_divergent = true;
            break;
        }
    }
    if any_divergent || if_cond_divergent {
        // SAFETY: phi is the merge phi being visited, this is the analysis's
        // in-place divergence write.
        unsafe { (*phi).def.divergent = true };
        return true;
    }
    false
}

/// The divergence of a loop header phi, the port of `visit_loop_header_phi`. The
/// phi is divergent when any source is divergent, or when a divergent continue
/// carries loop-carried values from more than one SSA def.
fn visit_loop_header_phi(
    phi: *mut nir_phi_instr,
    preheader: Option<*mut nir_block>,
    divergent_continue: bool,
) -> bool {
    // SAFETY: phi is a valid phi instruction the analysis owns.
    if unsafe { (*phi).def.divergent } {
        return false;
    }
    let mut divergent = false;
    let mut same: Option<*mut nir_def> = None;
    // SAFETY: phi is a valid phi instruction the analysis owns for the pass, so
    // the reborrow yields a valid &nir_phi_instr the source scan reads.
    for phi_src in iter_phi_srcs(unsafe { &*phi }) {
        if src_is_divergent(&phi_src.src) {
            divergent = true;
            break;
        }
        if !divergent_continue {
            continue;
        }
        // Upstream skips a source only when its pred is the preheader
        // (nir_divergence_analysis.c:1515). With no preheader nothing is skipped,
        // so the same-def check runs on every source, the conservative direction.
        if preheader.is_some_and(|p| std::ptr::eq(phi_src.pred, p)) {
            continue;
        }
        let Some(src_def) = src_ssa(&phi_src.src) else {
            continue;
        };
        let src_def = std::ptr::from_ref(src_def).cast_mut();
        match same {
            None => same = Some(src_def),
            Some(prev) if !std::ptr::eq(prev, src_def) => {
                divergent = true;
                break;
            }
            Some(_) => {}
        }
    }
    if divergent {
        // SAFETY: phi is the header phi being visited, this is the analysis's
        // in-place divergence write.
        unsafe { (*phi).def.divergent = true };
        return true;
    }
    false
}

/// The divergence of a phi that leaves a loop, the port of `visit_loop_exit_phi`.
/// The phi is divergent when a loop exit condition is divergent for a value that
/// is not loop invariant, when a source is divergent, or when a divergent break
/// carries loop-exit values from more than one SSA def.
fn visit_loop_exit_phi(phi: *mut nir_phi_instr, loop_: &nir_loop) -> bool {
    // SAFETY: phi is a valid phi instruction the analysis owns.
    if unsafe { (*phi).def.divergent } {
        return false;
    }
    let mut divergent = false;
    let mut same: Option<*mut nir_def> = None;
    // SAFETY: phi is a valid phi instruction the analysis owns for the pass, so
    // the reborrow yields a valid &nir_phi_instr the source scan reads.
    for phi_src in iter_phi_srcs(unsafe { &*phi }) {
        let exit_divergent = loop_.divergent_break && !src_invariant(&phi_src.src, loop_);
        if exit_divergent || src_is_divergent(&phi_src.src) {
            divergent = true;
            break;
        }
        if !loop_.divergent_break {
            continue;
        }
        let Some(src_def) = src_ssa(&phi_src.src) else {
            continue;
        };
        let src_def = std::ptr::from_ref(src_def).cast_mut();
        match same {
            None => same = Some(src_def),
            Some(prev) if !std::ptr::eq(prev, src_def) => {
                divergent = true;
                break;
            }
            Some(_) => {}
        }
    }
    if divergent {
        // SAFETY: phi is the exit phi being visited, this is the analysis's
        // in-place divergence write.
        unsafe { (*phi).def.divergent = true };
        return true;
    }
    false
}

/// The divergence of an `if` node, the port of `visit_if`. The condition's
/// divergence seeds both legs, the legs are visited with their own state copies,
/// the merge phis after the `if` are visited, and the loop divergence flags from
/// both legs are joined.
fn visit_if(iff: *mut nir_if, state: &mut DivergenceState) -> bool {
    let mut progress = false;
    // SAFETY: iff is a valid if node, condition is its branch condition.
    let cond_divergent = src_divergent(unsafe { &(*iff).condition }, state);

    let mut then_state = *state;
    then_state.divergent_cf |= cond_divergent;
    // SAFETY: iff.then_list is the if's then-leg body, a well-formed control-flow
    // list the walk steps through.
    let then_list: *mut exec_list = unsafe { std::ptr::from_mut(&mut (*iff).then_list) };
    progress |= visit_cf_list(then_list, &mut then_state);

    let mut else_state = *state;
    else_state.divergent_cf |= cond_divergent;
    // SAFETY: iff.else_list is the if's else-leg body, a well-formed control-flow
    // list the walk steps through.
    let else_list: *mut exec_list = unsafe { std::ptr::from_mut(&mut (*iff).else_list) };
    progress |= visit_cf_list(else_list, &mut else_state);

    // SAFETY: iff is a valid if node and state.loop_ is the innermost loop the
    // analysis owns, condition is read for the invariance check.
    let invariant = state
        .loop_
        .is_some_and(|l| src_invariant(unsafe { &(*iff).condition }, unsafe { &*l }));
    // SAFETY: iff.cf_node is the if's control-flow node, cf_node_cf_tree_next
    // walks to the block after it.
    let next_block =
        cf_node_cf_tree_next(unsafe { &(*iff).cf_node }).map(|b| std::ptr::from_ref(b).cast_mut());
    if let Some(next_block) = next_block {
        for phi in phi_iter(next_block) {
            if state.first_visit {
                let reset_invariant = invariant
                    && state.loop_.is_some_and(|l| {
                        // SAFETY: phi is a valid merge phi the analysis owns, so the
                        // cast lands on the instruction and the reborrow yields a
                        // valid &nir_instr for the invariance check.
                        let phi_instr = unsafe { &*phi.cast::<nir_instr>() };
                        // SAFETY: l is the innermost loop the analysis owns, so the
                        // reborrow yields a valid &nir_loop.
                        all_srcs_invariant(phi_instr, unsafe { &*l })
                    });
                // SAFETY: phi is a valid merge phi the analysis owns, so the
                // mutable reborrow yields a valid &mut nir_phi_instr for the
                // first-visit reset.
                let phi_mut = unsafe { &mut *phi };
                phi_mut.def.divergent = false;
                phi_mut.def.loop_invariant = reset_invariant;
            }
            progress |= visit_if_merge_phi(phi, cond_divergent);
        }
    }

    state.divergent_loop_continue |=
        then_state.divergent_loop_continue || else_state.divergent_loop_continue;
    state.divergent_loop_break |=
        then_state.divergent_loop_break || else_state.divergent_loop_break;
    state.divergent_cf |= state.divergent_loop_continue;
    state.consider_loop_invariance |=
        then_state.consider_loop_invariance || else_state.consider_loop_invariance;

    progress
}

/// The divergence of a `loop` node, the port of `visit_loop`. The loop header
/// phis are seeded first, the body is revisited until it stops changing, the
/// loop's divergent flags are stored, and the exit phis after the loop are
/// visited. The analysis requires a continue construct to be absent.
fn visit_loop(loop_: *mut nir_loop, state: &mut DivergenceState) -> bool {
    // The debug_assert below mirrors the upstream `visit_loop` assert that a loop
    // carries no continue construct (nir_divergence_analysis.c). The lg1xx NIR
    // the cargo path consumes carries none (UNVERIFIED whether the pipeline
    // guarantees that for every input), so the continue list is empty and the
    // body walk below never needs the continue block.
    // SAFETY: loop_ is a valid loop node the analysis owns.
    debug_assert!(!loop_has_continue_construct(unsafe { &*loop_ }));

    let mut progress = false;
    // SAFETY: loop_ is a valid loop, loop_first_block reads its body's first
    // block, which the analysis owns.
    let Some(loop_header) =
        loop_first_block(unsafe { &*loop_ }).map(|b| std::ptr::from_ref(b).cast_mut())
    else {
        return false;
    };
    // SAFETY: loop_header is a valid block, block_cf_tree_prev reads its
    // predecessor, which the analysis owns.
    let loop_preheader =
        block_cf_tree_prev(unsafe { &*loop_header }).map(|b| std::ptr::from_ref(b).cast_mut());

    for phi in phi_iter(loop_header) {
        // SAFETY: phi is a valid header phi the analysis owns.
        if !state.first_visit && unsafe { (*phi).def.divergent } {
            continue;
        }
        // SAFETY: phi is the header phi being seeded, loop_invariant resets.
        unsafe { (*phi).def.loop_invariant = false };
        // The source scan reads through a borrowed phi and the divergence write
        // happens after the borrow ends, so the in-place write never aliases the
        // phi-source iterator.
        let mut found = false;
        let mut seeded = false;
        // SAFETY: phi is a valid phi instruction the analysis owns for the pass,
        // so the reborrow yields a valid &nir_phi_instr the source scan reads.
        for phi_src in iter_phi_srcs(unsafe { &*phi }) {
            let is_preheader = loop_preheader.is_some_and(|p| std::ptr::eq(phi_src.pred, p));
            if is_preheader {
                found = true;
                seeded = src_is_divergent(&phi_src.src);
                break;
            }
        }
        // Upstream (nir_divergence_analysis.c:1632) writes the divergent flag
        // only when a preheader source is found, so a phi without a preheader
        // source keeps whatever divergence it already carried.
        if found {
            // SAFETY: phi is the header phi being seeded, this is the analysis's
            // in-place divergence write.
            unsafe { (*phi).def.divergent = seeded };
        }
        // SAFETY: phi is the header phi just seeded, reading its divergent flag
        // is within the phi.
        progress |= unsafe { (*phi).def.divergent };
    }

    let mut loop_state = *state;
    loop_state.loop_ = Some(loop_);
    // SAFETY: loop_header is a valid block, block_num_preds reads its predecessor
    // count.
    loop_state.loop_all_invariant = block_num_preds(unsafe { &*loop_header }) == 1;
    loop_state.divergent_cf = false;
    loop_state.divergent_loop_continue = false;
    loop_state.divergent_loop_break = false;

    let mut repeat;
    loop {
        // SAFETY: loop_.body is the loop body, a well-formed control-flow list the
        // walk steps through.
        let body: *mut exec_list = unsafe { std::ptr::from_mut(&mut (*loop_).body) };
        progress |= visit_cf_list(body, &mut loop_state);
        repeat = false;
        for phi in phi_iter(loop_header) {
            repeat |=
                visit_loop_header_phi(phi, loop_preheader, loop_state.divergent_loop_continue);
        }
        loop_state.divergent_cf = false;
        loop_state.first_visit = false;
        if !repeat {
            break;
        }
    }

    if loop_state.divergent_loop_break || state.divergent_cf {
        // SAFETY: loop_.cf_node is the loop's control-flow node, the analysis
        // marks its blocks divergent.
        mark_blocks_divergent(unsafe { std::ptr::from_mut(&mut (*loop_).cf_node) });
    }

    // SAFETY: loop_ is the loop being visited, so the mutable reborrow yields a
    // valid &mut nir_loop for the analysis's divergent-flag writes.
    let loop_mut = unsafe { &mut *loop_ };
    loop_mut.divergent_continue = loop_state.divergent_loop_continue;
    loop_mut.divergent_break = loop_state.divergent_loop_break;

    // SAFETY: loop_.cf_node is the loop's control-flow node, cf_node_cf_tree_next
    // walks to the block after it.
    let next_block = cf_node_cf_tree_next(unsafe { &(*loop_).cf_node })
        .map(|b| std::ptr::from_ref(b).cast_mut());
    if let Some(next_block) = next_block {
        for phi in phi_iter(next_block) {
            if state.first_visit {
                // SAFETY: phi is a valid exit phi the analysis owns, so the
                // mutable reborrow yields a valid &mut nir_phi_instr for the
                // first-visit reset.
                let phi_mut = unsafe { &mut *phi };
                phi_mut.def.divergent = false;
                phi_mut.def.loop_invariant = false;
            }
            // SAFETY: loop_ is a valid loop, visit_loop_exit_phi reads its
            // divergent_break flag.
            progress |= visit_loop_exit_phi(phi, unsafe { &*loop_ });
        }
    }

    // SAFETY: loop_ is the loop being visited, divergent_break is read for the
    // state join.
    state.consider_loop_invariance |=
        loop_state.consider_loop_invariance || unsafe { (*loop_).divergent_break };
    progress
}

/// Mark every block under a control-flow node divergent, the port of the
/// `nir_foreach_block_in_cf_node` loop in `visit_loop`.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir_divergence_analysis.c switches, so the names stay lowercase to match the upstream C"
)]
fn mark_blocks_divergent(node: *mut nir_cf_node) {
    // SAFETY: node is a valid control-flow node, type_ is its type.
    if unsafe { (*node).type_ } == nir_cf_node_type_nir_cf_node_block {
        // SAFETY: type_ is block, so the memory is a nir_block whose first field
        // is the nir_cf_node this pointer points to, and divergent is its flag.
        unsafe {
            let block = node.cast::<nir_block>();
            (*block).divergent = true;
        }
        return;
    }
    // A structured parent's blocks are its child lists, walked recursively. The
    // function node has no blocks and is not visited here.
    // SAFETY: node is a valid control-flow node, the cast in each arm lands on
    // the control-flow node type that arm's type_ names.
    match unsafe { (*node).type_ } {
        nir_cf_node_type_nir_cf_node_if => {
            // SAFETY: node is a valid if node the analysis owns, so the mutable
            // reborrow yields a valid &mut nir_if whose leg lists are well-formed.
            let iff = unsafe { &mut *node.cast::<nir_if>() };
            mark_list_blocks_divergent(std::ptr::from_mut(&mut iff.then_list));
            mark_list_blocks_divergent(std::ptr::from_mut(&mut iff.else_list));
        }
        nir_cf_node_type_nir_cf_node_loop => {
            // SAFETY: node is a valid loop node the analysis owns, so the mutable
            // reborrow yields a valid &mut nir_loop whose body is a well-formed
            // control-flow list.
            let loop_ref = unsafe { &mut *node.cast::<nir_loop>() };
            mark_list_blocks_divergent(std::ptr::from_mut(&mut loop_ref.body));
        }
        _ => {}
    }
}

/// Mark every block in an `exec_list` of control-flow nodes divergent.
fn mark_list_blocks_divergent(list: *mut exec_list) {
    // SAFETY: list is a well-formed control-flow list the analysis owns, the raw
    // walk steps through its nodes.
    let mut cursor: *mut exec_node = list.cast::<exec_node>();
    while let Some(next) = exec_list_next_real(cursor) {
        cursor = next;
        mark_blocks_divergent(cursor.cast::<nir_cf_node>());
    }
}

/// The divergence of a list of control-flow nodes, the port of `visit_cf_list`.
/// Each node is visited by its type, and a function node is not expected in a
/// body.
#[expect(
    non_upper_case_globals,
    reason = "the NIR enum constants come from bindgen and keep the C lowercase names, and these pattern arms port the nir_divergence_analysis.c switches, so the names stay lowercase to match the upstream C"
)]
fn visit_cf_list(list: *mut exec_list, state: &mut DivergenceState) -> bool {
    let mut has_changed = false;
    // SAFETY: list is a well-formed control-flow list the analysis owns, the raw
    // walk steps through its nodes, and the cast in each arm lands on the
    // control-flow node type that arm's type_ names.
    let mut cursor: *mut exec_node = list.cast::<exec_node>();
    while let Some(next) = exec_list_next_real(cursor) {
        cursor = next;
        let node: *mut nir_cf_node = cursor.cast::<nir_cf_node>();
        // SAFETY: node is a valid control-flow node the list owns, type_ is its
        // type, and the cast in each arm lands on the type that arm's type_ names.
        match unsafe { (*node).type_ } {
            nir_cf_node_type_nir_cf_node_block => {
                has_changed |= visit_block(node.cast::<nir_block>(), state);
            }
            nir_cf_node_type_nir_cf_node_if => {
                has_changed |= visit_if(node.cast::<nir_if>(), state);
            }
            nir_cf_node_type_nir_cf_node_loop => {
                has_changed |= visit_loop(node.cast::<nir_loop>(), state);
            }
            _ => {}
        }
    }
    has_changed
}

/// Run the divergence analysis over a function impl, the port of
/// `nir_divergence_analysis_impl` at default options. It seeds the state and
/// walks the impl body, marking every def, block and loop divergent or uniform.
pub(crate) fn divergence_analysis(func_impl: &mut nir_function_impl) {
    let mut state = DivergenceState::new();
    // SAFETY: func_impl is the impl the caller hands over mutably and the
    // analysis is its sole mutator, so a raw pointer to its body is valid for the
    // walk.
    let body: *mut exec_list = std::ptr::from_mut(&mut func_impl.body);
    visit_cf_list(body, &mut state);
}

#[cfg(test)]
mod tests {
    use super::{
        ALU_NUM_INPUTS, DivergenceState, INTRINSIC_ALWAYS_UNIFORM, NIR_INTRINSIC_HAS_DEST,
        alu_num_inputs, divergence_analysis, is_divergent_at_use_block, visit_alu, visit_deref,
        visit_if, visit_intrinsic, visit_loop, visit_loop_header_phi, visit_tex,
    };
    use crate::nir::body_is_empty;
    use crate::testutil::{
        alu_fixture, alu_vec_fixture, block, instr_parent, intrinsic_fixture, leak_with,
        leak_with_tail, load_const_fixture, wire_doubly, wire_empty,
    };
    use lg1xx_nir_bindings::generated::{
        nir_cf_node_type_nir_cf_node_function, nir_cf_node_type_nir_cf_node_if,
        nir_cf_node_type_nir_cf_node_loop, nir_def, nir_deref_instr,
        nir_deref_type_nir_deref_type_cast, nir_deref_type_nir_deref_type_var, nir_function_impl,
        nir_if, nir_instr, nir_instr_type_nir_instr_type_deref, nir_instr_type_nir_instr_type_jump,
        nir_instr_type_nir_instr_type_phi, nir_instr_type_nir_instr_type_tex,
        nir_intrinsic_index_flag_NIR_INTRINSIC_ACCESS,
        nir_intrinsic_op_nir_intrinsic_load_base_vertex, nir_intrinsic_op_nir_intrinsic_load_input,
        nir_intrinsic_op_nir_intrinsic_store_output, nir_jump_instr, nir_jump_type_nir_jump_break,
        nir_loop, nir_op_nir_op_f2i32, nir_op_nir_op_f2u32, nir_op_nir_op_fabs, nir_op_nir_op_fadd,
        nir_op_nir_op_fceil, nir_op_nir_op_fcos, nir_op_nir_op_fdiv, nir_op_nir_op_fdot3,
        nir_op_nir_op_fexp2, nir_op_nir_op_ffloor, nir_op_nir_op_ffma, nir_op_nir_op_ffract,
        nir_op_nir_op_flog2, nir_op_nir_op_flrp, nir_op_nir_op_fmax, nir_op_nir_op_fmin,
        nir_op_nir_op_fmod, nir_op_nir_op_fmul, nir_op_nir_op_fneg, nir_op_nir_op_fpow,
        nir_op_nir_op_frcp, nir_op_nir_op_frem, nir_op_nir_op_frsq, nir_op_nir_op_fsat,
        nir_op_nir_op_fsign, nir_op_nir_op_fsin, nir_op_nir_op_fsqrt, nir_op_nir_op_fsub,
        nir_op_nir_op_ftrunc, nir_op_nir_op_i2f32, nir_op_nir_op_iadd, nir_op_nir_op_iand,
        nir_op_nir_op_ior, nir_op_nir_op_ishl, nir_op_nir_op_ishr, nir_op_nir_op_isign,
        nir_op_nir_op_ixor, nir_op_nir_op_mov, nir_op_nir_op_u2f32, nir_op_nir_op_ushr,
        nir_phi_instr, nir_phi_src, nir_tex_instr, nir_tex_src,
        nir_tex_src_type_nir_tex_src_sampler_deref, nir_texop_nir_texop_sparse_residency_intel,
        nir_texop_nir_texop_tex, nir_variable, nir_variable_mode_nir_var_function_temp,
        nir_variable_mode_nir_var_uniform,
    };
    use lg1xx_nir_bindings::nir_intrinsics_meta::NIR_INTRINSIC_INDEX_MAP;

    /// A function impl whose `cf_node` is a function node, the root parent the
    /// control-flow fixtures hang their top-level blocks off.
    fn fn_impl() -> &'static mut nir_function_impl {
        leak_with(|i: &mut nir_function_impl| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_function;
        })
    }

    /// A `nir_deref_instr` of kind `var` dereferencing `var`, the shape
    /// `visit_deref` reads its variable mode from.
    fn var_deref(var: *mut nir_variable) -> &'static mut nir_deref_instr {
        leak_with(|d: &mut nir_deref_instr| {
            d.instr.type_ = nir_instr_type_nir_instr_type_deref;
            d.deref_type = nir_deref_type_nir_deref_type_var;
            d.__bindgen_anon_1.var = var;
        })
    }

    /// A `nir_tex_instr` for `nir_texop_tex` with one `sampler_deref` source
    /// reading `ssa`, and `sampler_non_uniform` set, the gate `visit_tex`
    /// applies to a divergent sampler source.
    fn tex_sampler_fixture(
        sampler_non_uniform: bool,
        ssa: *mut nir_def,
    ) -> &'static mut nir_tex_instr {
        leak_with_tail(1, |p: &mut nir_tex_instr, tail: &mut [nir_tex_src]| {
            p.instr.type_ = nir_instr_type_nir_instr_type_tex;
            p.op = nir_texop_nir_texop_tex;
            p.num_srcs = 1;
            p.sampler_non_uniform = sampler_non_uniform;
            p.src = std::ptr::from_mut(&mut tail[0]);
            tail[0].src_type = nir_tex_src_type_nir_tex_src_sampler_deref;
            tail[0].src.ssa = ssa;
        })
    }

    #[test]
    fn checked_in_tables_pin_source_counts_dest_flags_and_the_uniform_set() {
        // The checked-in tables stand in for the un-linkable nir_op_infos and
        // nir_intrinsic_infos externs. The lengths pin the table sizes, the
        // spot values pin the counts the analysis reads, and the loop pins the
        // two invariants that justify the conservative intrinsic handling:
        // every always-uniform intrinsic writes a destination, which lets
        // visit_intrinsic treat the set as uniform, and none declares an access
        // slot, which keeps the dropped ACCESS post-processing from flipping a
        // member to divergent.
        assert_eq!(ALU_NUM_INPUTS.len(), 452);
        assert_eq!(NIR_INTRINSIC_HAS_DEST.len(), 965);
        assert_eq!(INTRINSIC_ALWAYS_UNIFORM.len(), 172);
        // fadd and iadd are binary, mov is unary.
        assert_eq!(alu_num_inputs(nir_op_nir_op_fadd), Some(2));
        assert_eq!(alu_num_inputs(nir_op_nir_op_iadd), Some(2));
        assert_eq!(alu_num_inputs(nir_op_nir_op_mov), Some(1));
        // An opcode past the table is rejected, which visit_alu turns into the
        // conservative divergent answer.
        assert_eq!(alu_num_inputs(1000), None);
        // store_output writes nothing, load_input and load_base_vertex write a
        // def.
        let store = usize::try_from(nir_intrinsic_op_nir_intrinsic_store_output)
            .expect("the store_output value fits a usize");
        let load_input = usize::try_from(nir_intrinsic_op_nir_intrinsic_load_input)
            .expect("the load_input value fits a usize");
        let base_vertex = usize::try_from(nir_intrinsic_op_nir_intrinsic_load_base_vertex)
            .expect("the load_base_vertex value fits a usize");
        assert_eq!(NIR_INTRINSIC_HAS_DEST[store], 0);
        assert_eq!(NIR_INTRINSIC_HAS_DEST[load_input], 1);
        assert_eq!(NIR_INTRINSIC_HAS_DEST[base_vertex], 1);
        assert!(
            INTRINSIC_ALWAYS_UNIFORM.contains(&nir_intrinsic_op_nir_intrinsic_load_base_vertex)
        );
        assert!(!INTRINSIC_ALWAYS_UNIFORM.contains(&nir_intrinsic_op_nir_intrinsic_load_input));
        for &op in INTRINSIC_ALWAYS_UNIFORM {
            let idx = usize::try_from(op).expect("an intrinsic value fits a usize");
            assert_eq!(
                NIR_INTRINSIC_HAS_DEST[idx], 1,
                "every always-uniform intrinsic writes a destination"
            );
            // The ACCESS_SKIP_HELPERS and ACCESS_SMEM_AMD post-processing the
            // port drops only ever affects an intrinsic carrying an access
            // slot, so the drop stays safe only while no always-uniform
            // intrinsic declares one. The index map row holds the 1-based slot,
            // 0 when the intrinsic does not map the flag.
            let row = NIR_INTRINSIC_INDEX_MAP
                .get(idx)
                .expect("the index map has a row");
            let access_flag = usize::try_from(nir_intrinsic_index_flag_NIR_INTRINSIC_ACCESS)
                .expect("the access flag fits a usize");
            let access_slot = *row
                .get(access_flag)
                .expect("the flag is below the row length");
            assert_eq!(
                access_slot, 0,
                "an always-uniform intrinsic declares an access slot"
            );
        }
    }

    #[test]
    fn alu_num_inputs_pins_every_regular_alu_op_count() {
        // The regular ALU path sizes its source walk from this table for each op
        // it lowers, the stand-in for the un-linkable nir_op_infos. These counts
        // pin every op the isel emit_alu lowers, the single-op mappings
        // (lg1xx_aco_isel.cpp:2520) and the float lowering sequences (fmax
        // through frem, :2555-2847). flrp joins ffma as a three-source op,
        // fabs, fsat, fsign and isign carry one source like the conversions,
        // fmax, fmin, fdiv, fdot3, fpow, fmod and frem carry two. A wrong count
        // here mis-sizes the source walk the isel path reads, so the counts are
        // pinned next to the table.
        let table: &[(u32, u8)] = &[
            (nir_op_nir_op_mov, 1),
            (nir_op_nir_op_fadd, 2),
            (nir_op_nir_op_fsub, 2),
            (nir_op_nir_op_fmul, 2),
            (nir_op_nir_op_ffma, 3),
            (nir_op_nir_op_fsqrt, 1),
            (nir_op_nir_op_frcp, 1),
            (nir_op_nir_op_ffract, 1),
            (nir_op_nir_op_ftrunc, 1),
            (nir_op_nir_op_fceil, 1),
            (nir_op_nir_op_ffloor, 1),
            (nir_op_nir_op_fexp2, 1),
            (nir_op_nir_op_flog2, 1),
            (nir_op_nir_op_frsq, 1),
            (nir_op_nir_op_fsin, 1),
            (nir_op_nir_op_fcos, 1),
            (nir_op_nir_op_fneg, 1),
            (nir_op_nir_op_iand, 2),
            (nir_op_nir_op_ior, 2),
            (nir_op_nir_op_ixor, 2),
            (nir_op_nir_op_ishl, 2),
            (nir_op_nir_op_ushr, 2),
            (nir_op_nir_op_ishr, 2),
            (nir_op_nir_op_i2f32, 1),
            (nir_op_nir_op_u2f32, 1),
            (nir_op_nir_op_f2i32, 1),
            (nir_op_nir_op_f2u32, 1),
            (nir_op_nir_op_iadd, 2),
            (nir_op_nir_op_fabs, 1),
            (nir_op_nir_op_fdiv, 2),
            (nir_op_nir_op_flrp, 3),
            (nir_op_nir_op_fmax, 2),
            (nir_op_nir_op_fmin, 2),
            (nir_op_nir_op_fsat, 1),
            (nir_op_nir_op_fsign, 1),
            (nir_op_nir_op_isign, 1),
            (nir_op_nir_op_fdot3, 2),
            (nir_op_nir_op_fpow, 2),
            (nir_op_nir_op_fmod, 2),
            (nir_op_nir_op_frem, 2),
        ];
        for &(op, expected) in table {
            assert_eq!(
                alu_num_inputs(op),
                Some(usize::from(expected)),
                "the op {op:?} carries {expected} sources"
            );
        }
    }

    #[test]
    fn is_divergent_at_use_block_returns_true_for_an_already_divergent_def() {
        // A def the analysis already marked divergent is divergent everywhere,
        // the first check of is_divergent_at_use_block, before any block is
        // read.
        let lc = load_const_fixture(&[0x3f80_0000]);
        lc.def.divergent = true;
        let b = block();
        assert!(is_divergent_at_use_block(&lc.def, b));
    }

    #[test]
    fn is_divergent_at_use_block_returns_false_for_a_def_used_in_its_own_block() {
        // A def used in the same control-flow node it was defined in is not
        // divergent, the same-parent early return. Both the use block and the
        // defining block hang off the same function node, so their parents are
        // equal.
        let f = fn_impl();
        let b = block();
        b.cf_node.parent = std::ptr::from_mut(&mut f.cf_node);
        let lc = load_const_fixture(&[0]);
        lc.instr.block = std::ptr::from_mut(b);
        assert!(!is_divergent_at_use_block(&lc.def, b));
    }

    #[test]
    fn is_divergent_at_use_block_flags_a_def_from_a_loop_with_a_divergent_break() {
        // A def computed inside a loop with a divergent break is divergent
        // outside that loop, unless it is loop invariant. The def is defined in
        // a block parented by the loop, the use block is parented by the
        // function, so the use is outside the loop.
        let f = fn_impl();
        let l = leak_with(|l: &mut nir_loop| {
            l.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        l.cf_node.parent = std::ptr::from_mut(&mut f.cf_node);
        let in_loop = block();
        in_loop.cf_node.parent = std::ptr::from_mut(&mut l.cf_node);
        let lc = load_const_fixture(&[0]);
        lc.instr.block = std::ptr::from_mut(in_loop);
        lc.def.loop_invariant = false;
        let out = block();
        out.cf_node.parent = std::ptr::from_mut(&mut f.cf_node);
        l.divergent_break = true;
        assert!(is_divergent_at_use_block(&lc.def, out));
        // A loop-invariant def survives the divergent break, the `!loop_invariant`
        // half of the check.
        lc.def.loop_invariant = true;
        assert!(!is_divergent_at_use_block(&lc.def, out));
    }

    #[test]
    fn visit_alu_marks_a_def_divergent_when_an_input_is_divergent() {
        let state = DivergenceState::new();
        // One divergent input marks the def divergent.
        let one = load_const_fixture(&[1]);
        one.def.divergent = true;
        let two = load_const_fixture(&[2]);
        let alu = alu_vec_fixture(
            nir_op_nir_op_fadd,
            &[
                std::ptr::from_mut(&mut one.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        assert!(visit_alu(std::ptr::from_mut(alu), &state));
        assert!(alu.def.divergent);

        // Both inputs uniform: the def stays uniform.
        let three = load_const_fixture(&[3]);
        let four = load_const_fixture(&[4]);
        let uniform_alu = alu_vec_fixture(
            nir_op_nir_op_fadd,
            &[
                std::ptr::from_mut(&mut three.def),
                std::ptr::from_mut(&mut four.def),
            ],
            0,
        );
        assert!(!visit_alu(std::ptr::from_mut(uniform_alu), &state));
        assert!(!uniform_alu.def.divergent);

        // An already-divergent def reports no new divergence and stays divergent.
        let pre = load_const_fixture(&[5]);
        let pre_alu = alu_vec_fixture(
            nir_op_nir_op_fadd,
            &[
                std::ptr::from_mut(&mut pre.def),
                std::ptr::from_mut(&mut two.def),
            ],
            0,
        );
        pre_alu.def.divergent = true;
        assert!(!visit_alu(std::ptr::from_mut(pre_alu), &state));
        assert!(pre_alu.def.divergent);

        // An opcode past the source-count table is conservatively divergent.
        let oob = alu_fixture(1000);
        assert!(visit_alu(std::ptr::from_mut(oob), &state));
    }

    #[test]
    fn visit_intrinsic_marks_only_non_uniform_intrinsics_with_a_dest() {
        let state = DivergenceState::new();
        // store_output has no destination, so there is nothing to mark.
        let store = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_store_output);
        assert!(!visit_intrinsic(std::ptr::from_mut(store), &state));
        assert!(!store.def.divergent);
        // load_base_vertex writes a def but is in the always-uniform set.
        let base_vertex = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_load_base_vertex);
        assert!(!visit_intrinsic(std::ptr::from_mut(base_vertex), &state));
        assert!(!base_vertex.def.divergent);
        // load_input writes a def and is not in the set, so it is conservatively
        // divergent, the over-approximation the rejecting consumer needs.
        let load_input = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_load_input);
        assert!(visit_intrinsic(std::ptr::from_mut(load_input), &state));
        assert!(load_input.def.divergent);
    }

    #[test]
    fn visit_deref_var_is_divergent_unless_the_variable_is_uniform() {
        let state = DivergenceState::new();
        // A uniform variable makes the var deref uniform.
        let uniform_var = leak_with(|v: &mut nir_variable| {
            v.data.set_mode(nir_variable_mode_nir_var_uniform);
        });
        let uniform_deref = var_deref(std::ptr::from_mut(uniform_var));
        assert!(!visit_deref(std::ptr::from_mut(uniform_deref), &state));
        assert!(!uniform_deref.def.divergent);
        // A non-uniform variable makes it divergent.
        let temp_var = leak_with(|v: &mut nir_variable| {
            v.data.set_mode(nir_variable_mode_nir_var_function_temp);
        });
        let temp_deref = var_deref(std::ptr::from_mut(temp_var));
        assert!(visit_deref(std::ptr::from_mut(temp_deref), &state));
        assert!(temp_deref.def.divergent);
        // A NULL variable is conservatively divergent.
        let null_deref = var_deref(std::ptr::null_mut());
        assert!(visit_deref(std::ptr::from_mut(null_deref), &state));
        assert!(null_deref.def.divergent);
    }

    #[test]
    fn visit_tex_gates_sampler_sources_on_the_non_uniform_flag() {
        let state = DivergenceState::new();
        let divergent = load_const_fixture(&[1]);
        divergent.def.divergent = true;
        // A divergent sampler source with sampler_non_uniform clear is not
        // divergent, the `&& sampler_non_uniform` gate.
        let tex_off = tex_sampler_fixture(false, std::ptr::from_mut(&mut divergent.def));
        assert!(!visit_tex(std::ptr::from_mut(tex_off), &state));
        assert!(!tex_off.def.divergent);
        // With the flag set, the same source makes the instruction divergent.
        let tex_on = tex_sampler_fixture(true, std::ptr::from_mut(&mut divergent.def));
        assert!(visit_tex(std::ptr::from_mut(tex_on), &state));
        assert!(tex_on.def.divergent);
        // The sparse-residency operations are divergent on their own.
        let sparse = leak_with(|p: &mut nir_tex_instr| {
            p.instr.type_ = nir_instr_type_nir_instr_type_tex;
            p.op = nir_texop_nir_texop_sparse_residency_intel;
        });
        assert!(visit_tex(std::ptr::from_mut(sparse), &state));
    }

    #[test]
    fn visit_if_marks_a_merge_phi_when_its_condition_is_divergent() {
        // The body is preheader, if, merge. The if condition is divergent, so
        // the merge phi after the if is marked divergent even though its only
        // source, defined in the preheader, is uniform.
        let f = fn_impl();
        let p = block();
        let m = block();
        p.cf_node.parent = std::ptr::from_mut(&mut f.cf_node);
        m.cf_node.parent = std::ptr::from_mut(&mut f.cf_node);
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        iff.cf_node.parent = std::ptr::from_mut(&mut f.cf_node);
        let cond = load_const_fixture(&[1]);
        cond.def.divergent = true;
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        wire_empty(&mut iff.then_list);
        wire_empty(&mut iff.else_list);
        let src_def = load_const_fixture(&[2]);
        src_def.instr.block = std::ptr::from_mut(p);
        let phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
        });
        let phi_src = leak_with(|_: &mut nir_phi_src| {});
        phi_src.pred = std::ptr::from_mut(p);
        phi_src.src.ssa = std::ptr::from_mut(&mut src_def.def);
        phi_src.src._parent = instr_parent(std::ptr::from_mut(phi).cast::<nir_instr>());
        wire_doubly(&mut phi.srcs, &mut [&mut phi_src.node]);
        wire_doubly(&mut m.instr_list, &mut [&mut phi.instr.node]);
        wire_doubly(
            &mut f.body,
            &mut [
                &mut p.cf_node.node,
                &mut iff.cf_node.node,
                &mut m.cf_node.node,
            ],
        );

        let mut state = DivergenceState::new();
        assert!(visit_if(std::ptr::from_mut(iff), &mut state));
        assert!(phi.def.divergent);
    }

    #[test]
    fn visit_loop_flags_a_divergent_break_and_marks_its_blocks() {
        // The loop body is a header block and an if whose divergent condition
        // guards a block holding a break. The break is divergent because the
        // enclosing if condition is, so the loop gets divergent_break and every
        // block under the loop is marked divergent.
        let l = leak_with(|l: &mut nir_loop| {
            l.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        wire_empty(&mut l.continue_list);
        let header = block();
        header.cf_node.parent = std::ptr::from_mut(&mut l.cf_node);
        let iff = leak_with(|i: &mut nir_if| {
            i.cf_node.type_ = nir_cf_node_type_nir_cf_node_if;
        });
        iff.cf_node.parent = std::ptr::from_mut(&mut l.cf_node);
        let cond = load_const_fixture(&[1]);
        cond.def.divergent = true;
        iff.condition.ssa = std::ptr::from_mut(&mut cond.def);
        let break_block = block();
        break_block.cf_node.parent = std::ptr::from_mut(&mut iff.cf_node);
        let jump = leak_with(|j: &mut nir_jump_instr| {
            j.instr.type_ = nir_instr_type_nir_instr_type_jump;
            j.type_ = nir_jump_type_nir_jump_break;
        });
        wire_doubly(
            &mut l.body,
            &mut [&mut header.cf_node.node, &mut iff.cf_node.node],
        );
        wire_doubly(&mut iff.then_list, &mut [&mut break_block.cf_node.node]);
        wire_empty(&mut iff.else_list);
        wire_doubly(&mut break_block.instr_list, &mut [&mut jump.instr.node]);
        wire_empty(&mut header.instr_list);

        let mut state = DivergenceState::new();
        assert!(visit_loop(std::ptr::from_mut(l), &mut state));
        assert!(l.divergent_break);
        assert!(!l.divergent_continue);
        assert!(header.divergent);
        assert!(break_block.divergent);
    }

    #[test]
    fn divergence_analysis_marks_a_non_uniform_intrinsic_and_leaves_the_block_uniform() {
        // The entry point walks a one-block body holding a load_input. The
        // intrinsic def is marked divergent, the block stays uniform because no
        // control-flow divergence reached it.
        let f = fn_impl();
        let b = block();
        b.cf_node.parent = std::ptr::from_mut(&mut f.cf_node);
        let li = intrinsic_fixture(nir_intrinsic_op_nir_intrinsic_load_input);
        wire_doubly(&mut b.instr_list, &mut [&mut li.instr.node]);
        wire_doubly(&mut f.body, &mut [&mut b.cf_node.node]);
        divergence_analysis(&mut *f);
        assert!(li.def.divergent);
        assert!(!b.divergent);
    }

    #[test]
    fn divergence_analysis_accepts_an_empty_body() {
        // An empty body is walked without touching any node and stays empty.
        let f = fn_impl();
        wire_empty(&mut f.body);
        divergence_analysis(&mut *f);
        assert!(body_is_empty(f));
    }

    #[test]
    fn visit_deref_cast_checks_the_mode_when_the_parent_is_not_a_deref() {
        // A cast deref whose parent source is not a deref carries its uniformity
        // in the deref mode, the upstream fallback (nir_divergence_analysis.c:1325).
        // A non-uniform mode is divergent, a uniform mode is not. Reverting the
        // mode check makes the non-uniform case uniform, the unsafe direction.
        let state = DivergenceState::new();
        let non_uniform = leak_with(|d: &mut nir_deref_instr| {
            d.instr.type_ = nir_instr_type_nir_instr_type_deref;
            d.deref_type = nir_deref_type_nir_deref_type_cast;
            d.modes = nir_variable_mode_nir_var_function_temp;
            d.__bindgen_anon_1.parent.ssa = std::ptr::null_mut();
        });
        assert!(visit_deref(std::ptr::from_mut(non_uniform), &state));
        assert!(non_uniform.def.divergent);
        let uniform = leak_with(|d: &mut nir_deref_instr| {
            d.instr.type_ = nir_instr_type_nir_instr_type_deref;
            d.deref_type = nir_deref_type_nir_deref_type_cast;
            d.modes = nir_variable_mode_nir_var_uniform;
            d.__bindgen_anon_1.parent.ssa = std::ptr::null_mut();
        });
        assert!(!visit_deref(std::ptr::from_mut(uniform), &state));
        assert!(!uniform.def.divergent);
    }

    #[test]
    fn visit_loop_header_phi_seeding_keeps_a_divergent_phi_without_a_preheader_src() {
        // A header phi pre-marked divergent with no sources, so the seeding scan
        // finds no preheader source and upstream (nir_divergence_analysis.c:1632)
        // leaves the divergent flag untouched. A port that writes the seeded
        // value unconditionally clears the flag here, the unsafe direction.
        let l = leak_with(|l: &mut nir_loop| {
            l.cf_node.type_ = nir_cf_node_type_nir_cf_node_loop;
        });
        wire_empty(&mut l.continue_list);
        let header = block();
        header.cf_node.parent = std::ptr::from_mut(&mut l.cf_node);
        let phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
            ph.def.divergent = true;
        });
        wire_empty(&mut phi.srcs);
        wire_doubly(&mut header.instr_list, &mut [&mut phi.instr.node]);
        wire_doubly(&mut l.body, &mut [&mut header.cf_node.node]);

        let mut state = DivergenceState::new();
        visit_loop(std::ptr::from_mut(l), &mut state);
        assert!(phi.def.divergent);
    }

    #[test]
    fn visit_loop_header_phi_checks_every_source_with_no_preheader() {
        // Upstream (nir_divergence_analysis.c:1515) skips a header-phi source
        // only when its pred is the preheader, so a NULL preheader skips nothing
        // and a divergent continue carrying loop-carried values from two defs
        // marks the phi divergent. The port's guard used to skip the same-def
        // check entirely on a None preheader, the unsafe direction. visit_loop
        // asserts no continue construct, so this calls the function directly
        // with divergent_continue. A null _parent makes src_get_block yield
        // None, so src_is_divergent is false and the same-def check runs.
        let phi = leak_with(|ph: &mut nir_phi_instr| {
            ph.instr.type_ = nir_instr_type_nir_instr_type_phi;
        });
        let alu_a = alu_fixture(nir_op_nir_op_fadd);
        let alu_b = alu_fixture(nir_op_nir_op_fadd);
        let src_a = leak_with(|s: &mut nir_phi_src| {
            s.src.ssa = std::ptr::from_mut(&mut alu_a.def);
            s.src._parent = 0;
        });
        let src_b = leak_with(|s: &mut nir_phi_src| {
            s.src.ssa = std::ptr::from_mut(&mut alu_b.def);
            s.src._parent = 0;
        });
        wire_doubly(&mut phi.srcs, &mut [&mut src_a.node, &mut src_b.node]);

        assert!(visit_loop_header_phi(std::ptr::from_mut(phi), None, true));
    }
}
