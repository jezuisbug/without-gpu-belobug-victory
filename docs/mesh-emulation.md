# Mesh shaders without mesh shaders

The title draws much of its world with mesh shaders. A host GPU without them
(Intel UHD and Iris Xe graphics, AMD before RDNA 2, NVIDIA before Turing) used
to lose all of those draws. VIctory now emulates them there. The world is
drawn, more slowly than on a GPU that has mesh shaders. This is experimental:
the translator's tests run it on an Intel UHD (Alder Lake) GPU under Wine and
vkd3d-proton, but it has not run with the title yet.

## How

A console mesh program is translated twice over:

1. **As a compute program** (`victory_shader::emit::translate_mesh_emulated`,
   `crates/victory-shader/src/emit/mesh_emu.rs`). It has the same group size,
   user data, descriptors and root views, but writes each vertex and each
   primitive to one of two buffers of ours instead of to the rasteriser.
   - A group's records sit at a fixed place, because the console's programs
     have lane `n` write vertex `n` and primitive `n` and declare their
     counts as the maxima.
   - A primitive record holds its three vertex indices, then the
     per-primitive values.
   - Primitives start culled (three equal indices), as in the mesh shader
     translation.
2. **A vertex shader of ours** for each pixel shader the program is drawn
   with (`EmulatedMesh::vertex_shader`).
   - Vertex `3p + k` of instance `g` reads corner `k` of primitive `p` of
     group `g`, then that vertex's record.
   - It writes the pixel shader's inputs register for register, by semantic,
     from the vertex record or the primitive record. A semantic the mesh
     program does not write reads zero.
   - A primitive culled by `SV_CullPrimitive` gets three equal corners.

A mesh draw then becomes, in `victory-gpu` (`draw.rs`,
`dispatch_mesh_emulated`):

1. The compute program is bound with the roots the title set for the mesh
   shader (the graphics roots) and dispatched.
2. A UAV-to-SRV barrier follows.
3. `DrawInstanced(max_primitives * 3, groups)` draws a triangle list with the
   title's pixel shader and graphics state.

A dispatch larger than 64 MiB of records per buffer, or 65,535 groups, goes in
pieces. The compute program reads the first group of its piece from a user-data
dword (`USER_MESH_GROUP_BASE`). The pipeline side is `emulated_mesh` in
`pipeline/host.rs`.

**Indirect mesh draws** (`ExecuteIndirect` of mesh records, how the title draws
its culled meshlets) run like this (`execute_indirect_mesh_emulated`):

1. The record's three group counts are also a compute dispatch's arguments, so
   the compute program runs through `ExecuteIndirect` with a dispatch
   signature.
2. Only the GPU knows the group count, so each group's first lane raises the
   instance count of a draw's arguments (root UAV `u249`, `SLOT_MESH_DRAW`) to
   its group number + 1 with an atomic.
3. The host writes the arguments' other dwords before the dispatch
   (`WriteBufferImmediate`).
4. An indirect draw of those arguments follows.

The title gives one record at a time and no count buffer. With a count
buffer, only the GPU knows how many records run:

- The argument clamp (`indirect::bound_each`) writes the records past the
  count as empty.
- Every record up to the most asked for then runs as its own dispatch and
  draw. An empty one dispatches no group and draws no instance.
- More than 1,024 records with a count buffer are dropped and logged.

Groups beyond what the buffers hold (`USER_MESH_GROUP_LIMIT`) all write one
spare group past them, which no draw reads. This holds even for an indirect
record that asks for too many, so the compute program never writes outside its
buffers (root UAVs have no bounds).

On a host without barycentrics, the pixel shader may read the fallback's
inputs (`emit/bary.rs`, docs/linux.md). The vertex shader writes them. The
weights are 1 in the column of the corner it draws, and the other corners'
values come from those corners' vertex records.

## Switches

`VICTORY_MESH_EMULATION`:

- unset: emulate only on a host without mesh shaders;
- `0`: never emulate (the mesh draws are lost there, as before);
- `1`: emulate on a host with mesh shaders too, to compare the two on one
  GPU.

## What it costs, and what is missing

- Every vertex goes through memory, and each corner of each primitive is
  fetched again, up to three times per vertex. Culled primitives (most of
  them after the title's own culling) still cost three vertex shader runs
  each.
- Emulated translations go into the shader cache in entries of their own
  (`shader.mesh-emulated`): the compute program, the layout and the
  signatures.
- An indirect mesh draw with a count buffer costs a dispatch and a draw for
  every record up to its most, even the empty ones. `DispatchMeshX` with
  indirect arguments is still dropped, as the host already dropped it.
- Programs that output lines are drawn as a line list, two corners a
  primitive (`MeshLayout::corners`). A culled line has two equal ends and
  lights nothing. Only the emulation takes them: on a host with mesh
  shaders, the translator still refuses a mesh program of lines.
- The record buffers belong to the title's command list. Two runs of the same
  list that overlap on the GPU would share them.
- `SV_PrimitiveID` in the pixel shader is the draw's primitive index, not
  the one the mesh program wrote.

## How it is tested

The native tests (`cargo test -p victory-shader mesh_emu`) check:

- the compute program is `cs_6_6`, writes through its three root UAVs and calls
  no mesh-shader operation;
- the same program without emulation is still `ms_6_6`;
- the vertex shader's signatures match the pixel shader's inputs, take
  per-primitive values from the primitive record and always write a position.

Two Windows tests check the rest. On Linux, `scripts/linux/test-wine.sh
victory-shader mesh_emu` runs them under Wine.

- `the_programs_validate`: Microsoft's `dxil.dll` takes the compute programs
  and the vertex shaders.
- `emulated_triangles_cover_the_target`: on the GPU, the compute program
  writes the 32 vertices, the triangles, a culled one, and the draw's instance
  count. The plain draw of those records then covers the target, or nothing
  for the culled triangle.

- `emulated_lines_cross_the_target`: a program of lines draws the line from
  corner to corner, and nothing when culled.
- `emulated_indirect_draws_cover_the_target`: the indirect form, recorded
  as `draw.rs` records it (`WriteBufferImmediate`, the dispatch's and the
  draw's `ExecuteIndirect`, the barriers), in one list:
  - a record of one group;
  - one of none, as past a count buffer's count;
  - one of 1,000 groups for buffers of one;
  - two records in a row.

  It records that sequence itself, so it does not run `draw.rs`'s own code.
- `warp_records_run_one_at_a_time_past_the_count_are_empty` (victory-gpu):
  the clamp of records behind a count buffer.
- `emulated_mesh_programs_come_back_from_the_cache` (victory-gpu) and
  `the_rest_reads_back`: the cache's entries.

All passed on an Intel UHD (Alder Lake) GPU under Wine and vkd3d-proton
(2026-11-26). On WARP they run on Windows.

## Intel GPUs run waves of 8 to 32 lanes

That run also found something that matters beyond mesh shaders. Intel GPUs pick
each compute program's wave width themselves, at 8, 16 or 32 lanes. The
translator declared `WaveSize` only for programs it knew to depend on the
console's lanes. A program it missed ran in waves of 16, and a ballot saw half
of the console's wave. AMD and NVIDIA run waves of 32 or more, which hid this.

The fix is `set_host_min_wave` in the translator. On a host whose
`WaveLaneCountMin` is below 32, every compute program with wave operations is
given `WaveSize(32)`. Intel accepts a required wave size only for compute,
task and mesh programs, not for vertex and pixel shaders, so those keep the
driver's choice there.
