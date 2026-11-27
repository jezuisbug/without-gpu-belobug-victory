//! Mesh shaders on hosts without them (Intel UHD and Iris Xe graphics,
//! AMD before RDNA 2, NVIDIA before Turing): a console mesh program runs as
//! a compute program that writes its vertices and primitives to two buffers,
//! and a vertex shader of ours draws them with the title's pixel shader.
//!
//! The console's mesh programs suit this: lane `n` writes vertex `n` and
//! primitive `n` of its group and no others (`lower`'s mesh notes), each
//! primitive starts culled (indices 0, 0, 0), and the counts are the
//! declared maxima. So every group has a fixed number of records, and a
//! record's place is known from the group and the lane alone:
//!
//! * the **vertex buffer**, root UAV `u<SLOT_MESH_VERTICES>` of the compute
//!   program and root SRV `t<SLOT_MESH_VERTICES>` of the vertex shader (both
//!   in space 1, `ROOT_CBV_SPACE`): for local group `g` and vertex `v`, record
//!   `g * max_vertices + v` of [`MeshLayout::vertex_dwords`] dwords; output
//!   element `e` of the mesh signature at dwords `4e..4e + 4`.
//! * the **primitive buffer**, `u<SLOT_MESH_PRIMITIVES>` and
//!   `t<SLOT_MESH_PRIMITIVES>`: record `g * max_primitives + p` of
//!   [`MeshLayout::primitive_dwords`] dwords, the three vertex indices (in
//!   the group) at dwords 0 to 2, then per-primitive element `e` at dwords
//!   `4 + 4e..`.
//!
//! The buffers hold [`USER_MESH_GROUP_LIMIT`] groups and a spare one,
//! which the groups past the limit all write and no draw reads. The first
//! lane of each group also raises the instance count of a draw's arguments
//! (root UAV `u<SLOT_MESH_DRAW>`) to its group number + 1: after an indirect
//! dispatch only the GPU knows how many groups ran.
//!
//! The host dispatches `n` groups at a time (the compute program reads its
//! first title group from the user-data dword of kind
//! [`USER_MESH_GROUP_BASE`]), then draws `max_primitives * 3` vertices for
//! each of `n` instances, without an index buffer: instance `g`, vertex
//! `3p + k` is corner `k` of primitive `p` of local group `g`. A culled
//! primitive has three equal corners and covers nothing. Per-primitive
//! values reach the pixel shader as constant-interpolated vertex outputs,
//! the same at the three corners. A program that outputs lines is drawn the
//! same way as a line list, two corners a primitive
//! ([`MeshLayout::corners`]); a culled line has two equal ends and lights
//! nothing.
//!
//! The vertex shader's outputs are the pixel shader's inputs, register for
//! register ([`EmulatedMesh::vertex_shader`]): a semantic the mesh program
//! does not write reads zero.
//!
//! Costs: the records go through memory, and each corner is shaded
//! (fetched) once per primitive. A host with mesh shaders never takes this
//! path.

use super::bitcode::{Attr, Bin, Cast, Term, V, pred};
use super::container::SigElement;
use super::lower::{self, Emulated};
use super::shader::Shader;
use super::{HostShader, signature};
use crate::ShaderError;
use crate::dxbc::{Container, FourCC};
use crate::native::HwStage;

/// The root UAV of the compute program (and root SRV of the vertex shader)
/// holding the vertex records, `u250`/`t250` in space 1 (`ROOT_CBV_SPACE`).
pub const SLOT_MESH_VERTICES: u8 = 250;
/// Likewise for the primitive records: `u251`/`t251`.
pub const SLOT_MESH_PRIMITIVES: u8 = 251;
/// The root UAV `u249` of the compute program: the arguments of the draw
/// after an indirect dispatch (`D3D12_DRAW_ARGUMENTS`), whose instance count
/// (dword 1) each group raises to its number + 1, at most
/// [`USER_MESH_GROUP_LIMIT`]. The host sets the other dwords and zeroes the
/// count before the dispatch.
pub const SLOT_MESH_DRAW: u8 = 249;
/// `RootType::Other` code of a user-data dword the host sets at each
/// emulated mesh dispatch: the title's group number of the dispatch's
/// group 0.
pub const USER_MESH_GROUP_BASE: u32 = 0x107;
/// `RootType::Other` code of the user-data dword with the most groups the
/// record buffers hold (they hold one more, the spare group that groups past
/// these all write and no draw reads).
pub const USER_MESH_GROUP_LIMIT: u32 = 0x108;

/// Dwords of a vertex record with `elements` output elements.
pub(super) fn vertex_dwords(elements: usize) -> u32 {
    (4 * elements as u32).max(4)
}

/// Dwords of a primitive record with `elements` per-primitive elements.
pub(super) fn primitive_dwords(elements: usize) -> u32 {
    4 + 4 * elements as u32
}

/// What the host allocates and draws for an emulated mesh program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshLayout {
    /// Lanes of a group.
    pub threads: u32,
    pub max_vertices: u32,
    pub max_primitives: u32,
    /// Dwords of a vertex record.
    pub vertex_dwords: u32,
    /// Dwords of a primitive record.
    pub primitive_dwords: u32,
    /// Corners of a primitive: 3 for triangles, 2 for lines (drawn as a
    /// line list).
    pub corners: u32,
}

impl MeshLayout {
    /// Bytes of the vertex buffer for `groups` groups.
    pub fn vertex_bytes(&self, groups: u32) -> u64 {
        u64::from(groups) * u64::from(self.max_vertices) * u64::from(self.vertex_dwords) * 4
    }

    /// Bytes of the primitive buffer for `groups` groups.
    pub fn primitive_bytes(&self, groups: u32) -> u64 {
        u64::from(groups) * u64::from(self.max_primitives) * u64::from(self.primitive_dwords) * 4
    }

    /// Vertices the draw takes per instance (one instance per group).
    pub fn vertices_per_group(&self) -> u32 {
        self.max_primitives * self.corners
    }

    /// Whether the draw is a line list.
    pub fn lines(&self) -> bool {
        self.corners == 2
    }

    /// The most groups whose records fit in `bytes` for each buffer.
    pub fn groups_within(&self, bytes: u64) -> u32 {
        let per = (self.vertex_bytes(1)).max(self.primitive_bytes(1)).max(1);
        u32::try_from(bytes / per).unwrap_or(u32::MAX)
    }
}

/// A console mesh program translated for a host without mesh shaders.
#[derive(Debug, Clone)]
pub struct EmulatedMesh {
    /// The mesh program as a compute program (`cs_6_6`, stage
    /// [`HwStage::Cs`]): the title's user data, descriptors and root views as
    /// the mesh shader had them, plus the two root UAVs and the group base.
    pub compute: HostShader,
    pub layout: MeshLayout,
    outputs: Vec<SigElement>,
    prims: Vec<SigElement>,
}

/// Translates the mesh program of a console container for a host without
/// mesh shaders.
pub fn translate_mesh_emulated(container: &[u8]) -> Result<EmulatedMesh, ShaderError> {
    let compute = lower::with_mesh_emulation(|| super::translate(container))?;
    finish(compute)
}

/// [`translate_mesh_emulated`] from the earlier stages' results.
#[cfg(test)]
pub(super) fn emulate(
    c: &Container,
    native: &crate::native::NativeProgram,
    p: &crate::ir::Program,
    st: &crate::structure::Structured,
    io: &crate::io::Io,
    res: &crate::resource::Resources,
) -> Result<EmulatedMesh, ShaderError> {
    let compute = lower::with_mesh_emulation(|| super::emit(c, native, p, st, io, res))?;
    finish(compute)
}

fn finish(mut compute: HostShader) -> Result<EmulatedMesh, ShaderError> {
    let Some(Emulated {
        mesh,
        threads,
        outputs,
        prims,
    }) = lower::take_emulated()
    else {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "mesh emulation of a container without a mesh program",
        });
    };
    // (DXIL's topology 2: triangles; 1 is lines.)
    let corners = match mesh.topology {
        1 => 2,
        2 => 3,
        _ => {
            return Err(ShaderError::Unsupported {
                offset: 0,
                what: "mesh emulation of a program that outputs neither triangles nor lines",
            });
        }
    };
    compute.stage = HwStage::Cs;
    Ok(EmulatedMesh {
        compute,
        layout: MeshLayout {
            threads,
            max_vertices: mesh.max_vertices,
            max_primitives: mesh.max_primitives,
            vertex_dwords: vertex_dwords(outputs.len()),
            primitive_dwords: primitive_dwords(prims.len()),
            corners,
        },
        outputs,
        prims,
    })
}

/// The first bytes of [`EmulatedMesh::rest_bytes`].
const REST_MAGIC: &[u8; 4] = b"VME1";

impl EmulatedMesh {
    /// Everything but the compute program, as bytes, for a cache of
    /// translations ([`EmulatedMesh::with_rest`] reads them back).
    pub fn rest_bytes(&self) -> Vec<u8> {
        let mut out = REST_MAGIC.to_vec();
        let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
        let l = self.layout;
        for v in [
            l.threads,
            l.max_vertices,
            l.max_primitives,
            l.vertex_dwords,
            l.primitive_dwords,
            l.corners,
        ] {
            word(&mut out, v);
        }
        for elements in [&self.outputs, &self.prims] {
            word(&mut out, elements.len() as u32);
            for e in elements {
                word(&mut out, e.name.len() as u32);
                out.extend(e.name.as_bytes());
                word(&mut out, e.index);
                word(&mut out, e.row.unwrap_or(u32::MAX));
                out.extend([
                    e.kind,
                    e.comp,
                    e.interp,
                    e.col,
                    e.cols,
                    e.usage,
                    u8::from(e.half),
                ]);
            }
        }
        out
    }

    /// The emulated program of `compute` and [`EmulatedMesh::rest_bytes`];
    /// `None` if they do not read.
    pub fn with_rest(compute: HostShader, bytes: &[u8]) -> Option<Self> {
        struct Reader<'a>(&'a [u8]);
        impl<'a> Reader<'a> {
            fn take(&mut self, n: usize) -> Option<&'a [u8]> {
                let (head, rest) = self.0.split_at_checked(n)?;
                self.0 = rest;
                Some(head)
            }
            fn word(&mut self) -> Option<u32> {
                Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
            }
        }
        let mut r = Reader(bytes.strip_prefix(REST_MAGIC)?);
        let layout = MeshLayout {
            threads: r.word()?,
            max_vertices: r.word()?,
            max_primitives: r.word()?,
            vertex_dwords: r.word()?,
            primitive_dwords: r.word()?,
            corners: r.word()?,
        };
        if !matches!(layout.corners, 2 | 3) {
            return None;
        }
        let mut lists = Vec::new();
        for _ in 0..2 {
            let n = r.word()? as usize;
            let mut elements = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                let len = r.word()? as usize;
                let name = String::from_utf8(r.take(len)?.to_vec()).ok()?;
                let (index, row) = (r.word()?, r.word()?);
                let b = r.take(7)?;
                elements.push(SigElement {
                    name,
                    index,
                    row: (row != u32::MAX).then_some(row),
                    kind: b[0],
                    comp: b[1],
                    interp: b[2],
                    col: b[3],
                    cols: b[4],
                    usage: b[5],
                    half: b[6] != 0,
                });
            }
            lists.push(elements);
        }
        if !r.0.is_empty() {
            return None;
        }
        let prims = lists.pop()?;
        let outputs = lists.pop()?;
        Some(Self {
            compute,
            layout,
            outputs,
            prims,
        })
    }
}

/// Where a pixel input comes from: an element of the vertex or primitive
/// record, or nowhere (zero); for a pixel shader translated without host
/// barycentrics (`super::bary`), the weights, or an element of the record
/// of the primitive's corner `k`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Vertex(usize),
    Primitive(usize),
    Zero,
    Weights,
    Corner(u8, usize),
}

impl EmulatedMesh {
    /// The vertex shader that draws this program's records for `ps` (the
    /// title's pixel shader, translated; none for a pipeline without one):
    /// its outputs are `ps`'s inputs, matched by semantic to the mesh
    /// program's vertex and per-primitive outputs, plus the position.
    pub fn vertex_shader(&self, ps: Option<&HostShader>) -> Result<HostShader, ShaderError> {
        let Some(ps) = ps else {
            return Ok(self.vertex_shader_for(&[]));
        };
        let c = Container::parse(&ps.dxil)?;
        let mut inputs = match c.part(FourCC::ISG1) {
            Some(part) => signature(part.data)?,
            None => Vec::new(),
        };
        if let Some(psv) = c.part(FourCC::PSV0) {
            super::psv_interpolation(psv.data, 0, false, &mut inputs)?;
        }
        Ok(self.vertex_shader_for(&inputs))
    }

    fn source(&self, e: &SigElement) -> Source {
        if e.kind == 0 && e.name == super::bary::WEIGHTS {
            return Source::Weights;
        }
        let (name, corner) = match super::bary::copied(&e.name).filter(|_| e.kind == 0) {
            Some((k, name)) => (name, Some(k)),
            None => (e.name.as_str(), None),
        };
        let same = |o: &&SigElement| {
            o.kind == e.kind && o.index == e.index && o.name.eq_ignore_ascii_case(name)
        };
        if let Some(i) = self.outputs.iter().position(|o| same(&o)) {
            corner.map_or(Source::Vertex(i), |k| Source::Corner(k, i))
        } else if let Some(i) = self.prims.iter().position(|o| same(&o)) {
            // (The same at every corner.)
            Source::Primitive(i)
        } else {
            Source::Zero
        }
    }

    pub(super) fn vertex_shader_for(&self, ps_inputs: &[SigElement]) -> HostShader {
        // The outputs: every pixel input a vertex shader can feed (arbitrary
        // values, the position, clip and cull distances), at its register.
        let mut outputs: Vec<(SigElement, Source)> = ps_inputs
            .iter()
            .filter(|e| matches!(e.kind, 0 | 3 | 6 | 7) && e.row.is_some())
            .map(|e| {
                let mut out = e.clone();
                out.usage = (1u8 << out.cols) - 1;
                out.half = false;
                (out, self.source(e))
            })
            .collect();
        if !outputs.iter().any(|(e, _)| e.kind == 3) {
            // The rasteriser needs the position whether the pixel shader
            // reads it or not: in the first free register.
            let row = outputs
                .iter()
                .filter_map(|(e, _)| e.row)
                .map(|r| r + 1)
                .max()
                .unwrap_or(0);
            let position = self
                .outputs
                .iter()
                .position(|o| o.kind == 3)
                .map_or(Source::Zero, Source::Vertex);
            outputs.push((
                SigElement {
                    name: "SV_Position".into(),
                    index: 0,
                    kind: 3,
                    comp: 9,
                    interp: 4,
                    row: Some(row),
                    col: 0,
                    cols: 4,
                    usage: 0xF,
                    half: false,
                },
                position,
            ));
        }

        let mut s = Shader::new(false);
        let b = s.entry;
        let i32t = s.t.i32;
        s.inputs = vec![
            SigElement {
                name: "SV_VertexID".into(),
                index: 0,
                kind: 1,
                comp: 5,
                interp: 0,
                row: Some(0),
                col: 0,
                cols: 1,
                usage: 1,
                half: false,
            },
            SigElement {
                name: "SV_InstanceID".into(),
                index: 0,
                kind: 2,
                comp: 5,
                interp: 0,
                row: Some(1),
                col: 0,
                cols: 1,
                usage: 1,
                half: false,
            },
        ];
        let input = |s: &mut Shader, id: u32| {
            let u = s.m.undef(i32t);
            let (id, row, col) = (s.m.i32(id), s.m.i32(0), s.m.i8(0));
            s.op(
                b,
                "loadInput.i32",
                Attr::ReadNone,
                i32t,
                4,
                &[id, row, col, u],
            )
        };
        let vertex = input(&mut s, 0);
        let group = input(&mut s, 1);
        let k = |s: &mut Shader, v: u32| s.m.i32(v);
        let corners = k(&mut s, self.layout.corners);
        let primitive = s.m.bin(b, Bin::UDiv, vertex, corners);
        let corner = s.m.bin(b, Bin::URem, vertex, corners);
        let l = self.layout;
        // Byte offsets of the primitive's and the corner's records.
        let record = |s: &mut Shader, per_group: u32, index: V, dwords: u32| {
            let n = s.m.i32(per_group);
            let first = s.m.bin(b, Bin::Mul, group, n);
            let r = s.m.bin(b, Bin::Add, first, index);
            let bytes = s.m.i32(dwords * 4);
            s.m.bin(b, Bin::Mul, r, bytes)
        };
        let prims = s.root_srv_handle(SLOT_MESH_PRIMITIVES);
        let verts = s.root_srv_handle(SLOT_MESH_VERTICES);
        let at_primitive = record(&mut s, l.max_primitives, primitive, l.primitive_dwords);
        let load = |s: &mut Shader, h: V, byte: V, mask: u8| {
            let u = s.m.undef(i32t);
            let (mask, align) = (s.m.i8(mask), s.m.i32(4));
            let res = s.t.res_ret;
            s.op(
                b,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                res,
                139,
                &[h, byte, u, mask, align],
            )
        };
        // A primitive the mesh program culls through `SV_CullPrimitive`
        // has three equal corners, like one it culls by its indices.
        let culled = self.prims.iter().position(|e| e.kind == 30).map(|c| {
            let off = s.m.i32((4 + 4 * c as u32) * 4);
            let at = s.m.bin(b, Bin::Add, at_primitive, off);
            let cull = load(&mut s, prims, at, 1);
            let cull = s.m.extract(b, cull, 0);
            let cull = s.m.cast(b, Cast::Bitcast, cull, i32t);
            let zero = s.m.i32(0);
            s.m.cmp(b, pred::NE, cull, zero)
        });
        // The byte offset of the vertex record of corner `corner`.
        let corner_record = |s: &mut Shader, corner: V| {
            let four = s.m.i32(4);
            let corner_at = s.m.bin(b, Bin::Mul, corner, four);
            let corner_at = s.m.bin(b, Bin::Add, at_primitive, corner_at);
            let index = load(s, prims, corner_at, 1);
            let index = s.m.extract(b, index, 0);
            let index = s.m.cast(b, Cast::Bitcast, index, i32t);
            let index = match culled {
                Some(culled) => {
                    let zero = s.m.i32(0);
                    s.m.select(b, culled, zero, index)
                }
                None => index,
            };
            record(s, l.max_vertices, index, l.vertex_dwords)
        };
        let at_vertex = corner_record(&mut s, corner);
        // The records of the primitive's corners, as the pixel shader reads
        // other vertices' values (vertex 0 is its own input).
        let mut at_corner: [Option<V>; 3] = [None; 3];
        for (_, source) in &outputs {
            if let Source::Corner(k, _) = *source
                && u32::from(k) < l.corners
                && at_corner[usize::from(k)].is_none()
            {
                let k_value = s.m.i32(u32::from(k));
                at_corner[usize::from(k)] = Some(corner_record(&mut s, k_value));
            }
        }

        for (id, (e, source)) in outputs.iter().enumerate() {
            let place = match *source {
                Source::Vertex(i) => Some((verts, at_vertex, 4 * i as u32)),
                Source::Primitive(i) => Some((prims, at_primitive, 4 + 4 * i as u32)),
                Source::Corner(k, i) => at_corner[usize::from(k)].map(|at| (verts, at, 4 * i as u32)),
                Source::Zero | Source::Weights => None,
            };
            let loaded = place.map(|(h, base, first)| {
                let off = s.m.i32(first * 4);
                let byte = s.m.bin(b, Bin::Add, base, off);
                load(&mut s, h, byte, 0xF)
            });
            for col in 0..e.cols {
                // The record keeps the mesh element's own components: pixel
                // input column `col` of the element is its component `col`.
                let value = match loaded {
                    Some(r) => s.m.extract(b, r, u32::from(col)),
                    // 1 in the column of the corner drawn.
                    None if *source == Source::Weights => {
                        let column = s.m.i32(u32::from(col));
                        let here = s.m.cmp(b, pred::EQ, corner, column);
                        let (one, zero) = (s.m.f32(1f32.to_bits()), s.m.f32(0));
                        s.m.select(b, here, one, zero)
                    }
                    None => s.m.f32(0),
                };
                let (suffix, value) = if e.comp == 9 {
                    (".f32", value)
                } else {
                    (".i32", s.m.cast(b, Cast::Bitcast, value, i32t))
                };
                let args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), value];
                let void = s.t.void;
                s.op(
                    b,
                    &format!("storeOutput{suffix}"),
                    Attr::NoUnwind,
                    void,
                    5,
                    &args,
                );
            }
        }
        s.outputs = outputs.into_iter().map(|(e, _)| e).collect();
        s.m.terminate(b, Term::Ret);
        HostShader {
            stage: HwStage::Vs,
            dxil: s.finish(),
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: vec![SLOT_MESH_PRIMITIVES, SLOT_MESH_VERTICES],
            root_uavs: Vec::new(),
            root_indexed_views: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::RootType;

    /// The DXIL program kind of a container (0 pixel, 1 vertex, 5 compute,
    /// 13 mesh).
    fn kind(container: &[u8]) -> u32 {
        let c = Container::parse(container).unwrap();
        let dxil = c.part(FourCC::DXIL).expect("a DXIL part");
        crate::dxbc::u32_at(dxil.data, 0).unwrap() >> 16
    }

    fn declared() -> Vec<String> {
        super::super::shader::DECLARED.with(|d| d.borrow().clone())
    }

    fn element(name: &str, kind: u8, row: u32, cols: u8, interp: u8) -> SigElement {
        SigElement {
            name: name.into(),
            index: 0,
            kind,
            comp: 9,
            interp,
            row: Some(row),
            col: 0,
            cols,
            usage: (1 << cols) - 1,
            half: false,
        }
    }

    /// The mesh program becomes a compute program of the same group size
    /// that stores its records through the two root UAVs, reads its group
    /// base, and calls no mesh-shader operation.
    #[test]
    fn a_mesh_program_runs_as_a_compute_program() {
        let em =
            super::super::tests::triangle_mesh_emulated(super::super::tests::TRIANGLE).unwrap();
        let names = declared();
        assert_eq!(em.compute.stage, HwStage::Cs);
        assert_eq!(kind(&em.compute.dxil), 5, "cs_6_6");
        for mesh_op in [
            "setMeshOutputCounts",
            "emitIndices",
            "storeVertexOutput",
            "storePrimitiveOutput",
        ] {
            assert!(
                !names.iter().any(|n| n.contains(mesh_op)),
                "{mesh_op} in {names:?}"
            );
        }
        assert!(
            names.iter().any(|n| n == "dx.op.rawBufferStore.i32"),
            "{names:?}"
        );
        assert!(em.compute.root_uavs.contains(&SLOT_MESH_VERTICES));
        assert!(em.compute.root_uavs.contains(&SLOT_MESH_PRIMITIVES));
        assert!(em.compute.root_uavs.contains(&SLOT_MESH_DRAW));
        assert!(
            names.iter().any(|n| n == "dx.op.atomicBinOp.i32"),
            "{names:?}"
        );
        assert!(
            em.compute
                .user_data
                .iter()
                .any(|u| u.root == RootType::Other(USER_MESH_GROUP_LIMIT))
        );
        assert_eq!(
            em.layout,
            MeshLayout {
                threads: 32,
                max_vertices: 32,
                max_primitives: 32,
                vertex_dwords: 4,
                primitive_dwords: 4,
                corners: 3,
            }
        );
        assert_eq!(em.layout.vertex_bytes(10), 10 * 32 * 16);
        assert_eq!(em.layout.vertices_per_group(), 96);
        assert_eq!(em.layout.groups_within(32 * 16 * 3 + 5), 3);
        // The program reads no group id here (one group's worth of lanes),
        // so no group base either; a culled export translates the same way.
        let culled = super::super::tests::triangle_mesh_emulated(
            super::super::tests::TRIANGLE | super::super::tests::CULL,
        )
        .unwrap();
        assert_eq!(kind(&culled.compute.dxil), 5);
        assert!(
            em.compute
                .user_data
                .iter()
                .all(|u| u.root != RootType::Other(USER_MESH_GROUP_BASE) || u.dword == 0)
        );
    }

    /// Without emulation the same program is still a mesh shader.
    #[test]
    fn the_mesh_shader_is_unchanged() {
        let ms = super::super::tests::triangle_mesh(super::super::tests::TRIANGLE).unwrap();
        assert_eq!(kind(&ms.dxil), 13, "ms_6_6");
        let names = declared();
        assert!(names.iter().any(|n| n == "dx.op.emitIndices"), "{names:?}");
        assert!(
            !names.iter().any(|n| n.contains("rawBufferStore")),
            "{names:?}"
        );
        assert!(ms.root_uavs.is_empty());
    }

    /// The vertex shader's outputs are the pixel shader's inputs register
    /// for register; the position comes from the vertex record, other
    /// semantics the mesh program lacks read zero, and rasteriser values
    /// (the front face) are left to the rasteriser.
    #[test]
    fn the_vertex_shader_feeds_the_pixel_inputs() {
        let em =
            super::super::tests::triangle_mesh_emulated(super::super::tests::TRIANGLE).unwrap();
        let mut texcoord = element("TEXCOORD", 0, 1, 2, 2);
        texcoord.col = 2;
        let mut face = element("SV_IsFrontFace", 13, 2, 1, 1);
        face.comp = 5;
        let inputs = [element("SV_Position", 3, 0, 4, 4), texcoord.clone(), face];
        assert_eq!(em.source(&inputs[0]), Source::Vertex(0));
        assert_eq!(em.source(&inputs[1]), Source::Zero);
        let vs = em.vertex_shader_for(&inputs);
        assert_eq!(vs.stage, HwStage::Vs);
        assert_eq!(kind(&vs.dxil), 1, "vs_6_6");
        let names = declared();
        for op in [
            "dx.op.loadInput.i32",
            "dx.op.rawBufferLoad.f32",
            "dx.op.storeOutput.f32",
        ] {
            assert!(names.iter().any(|n| n == op), "{op} not in {names:?}");
        }
        assert_eq!(vs.root_srvs, [SLOT_MESH_PRIMITIVES, SLOT_MESH_VERTICES]);
        assert!(vs.user_data.is_empty() && vs.root_uavs.is_empty());
        let c = Container::parse(&vs.dxil).unwrap();
        let outputs = signature(c.part(FourCC::OSG1).unwrap().data).unwrap();
        let placed: Vec<_> = outputs
            .iter()
            .map(|e| (e.name.as_str(), e.row, e.col, e.cols))
            .collect();
        assert_eq!(
            placed,
            [("SV_Position", Some(0), 0, 4), ("TEXCOORD", Some(1), 2, 2)]
        );
        let inputs = signature(c.part(FourCC::ISG1).unwrap().data).unwrap();
        let kinds: Vec<_> = inputs.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [1, 2], "SV_VertexID, SV_InstanceID");
    }

    /// A pixel shader that reads nothing still gets a position, from the
    /// vertex record.
    #[test]
    fn a_position_is_always_written() {
        let em =
            super::super::tests::triangle_mesh_emulated(super::super::tests::TRIANGLE).unwrap();
        let vs = em.vertex_shader_for(&[]);
        let c = Container::parse(&vs.dxil).unwrap();
        let outputs = signature(c.part(FourCC::OSG1).unwrap().data).unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(
            (outputs[0].kind, outputs[0].row, outputs[0].cols),
            (3, Some(0), 4)
        );
    }

    /// Per-primitive pixel inputs come from the primitive record, after
    /// its indices.
    #[test]
    fn per_primitive_inputs_come_from_the_primitive_record() {
        let mut em =
            super::super::tests::triangle_mesh_emulated(super::super::tests::TRIANGLE).unwrap();
        em.prims.push(element("MATERIAL", 0, 1, 1, 1));
        em.layout.primitive_dwords = primitive_dwords(em.prims.len());
        let input = element("material", 0, 3, 1, 1);
        assert_eq!(em.source(&input), Source::Primitive(0));
        let vs = em.vertex_shader_for(&[element("SV_Position", 3, 0, 4, 4), input]);
        assert_eq!(kind(&vs.dxil), 1);
        assert_eq!(em.layout.primitive_dwords, 8);
        // A culling output makes the shader compare and select.
        let mut cull = element("SV_CullPrimitive", 30, 2, 1, 1);
        cull.comp = 5;
        em.prims.push(cull);
        em.layout.primitive_dwords = primitive_dwords(em.prims.len());
        let vs = em.vertex_shader_for(&[element("SV_Position", 3, 0, 4, 4)]);
        assert_eq!(kind(&vs.dxil), 1);
        assert_eq!(em.layout.primitive_dwords, 12);
    }

    /// dxil.dll, where there is one, takes the compute program and the
    /// vertex shader (culled or not, with a per-primitive value or not).
    #[test]
    #[cfg(windows)]
    fn the_programs_validate() {
        use super::super::tests::{CULL, TRIANGLE, line_mesh_emulated, triangle_mesh_emulated};
        use super::super::validator::Validator;
        let Ok(mut v) = Validator::load(Validator::default_path().as_deref()) else {
            eprintln!("no dxil.dll; skipped");
            return;
        };
        const LINE: u32 = 3 << 10;
        let programs = [
            (
                TRIANGLE,
                triangle_mesh_emulated as fn(u32) -> Result<EmulatedMesh, ShaderError>,
            ),
            (TRIANGLE | CULL, triangle_mesh_emulated),
            (LINE, line_mesh_emulated),
            (LINE | CULL, line_mesh_emulated),
        ];
        for (prim, make) in programs {
            let mut em = make(prim).unwrap();
            v.validate(&mut em.compute.dxil.clone())
                .unwrap_or_else(|e| panic!("compute, {prim:#x}: {e}"));
            let mut texcoord = element("TEXCOORD", 0, 1, 2, 2);
            texcoord.col = 2;
            let inputs = [element("SV_Position", 3, 0, 4, 4), texcoord];
            v.validate(&mut em.vertex_shader_for(&inputs).dxil)
                .unwrap_or_else(|e| panic!("vertex shader, {prim:#x}: {e}"));
            em.prims.push(element("MATERIAL", 0, 1, 1, 1));
            let mut cull = element("SV_CullPrimitive", 30, 2, 1, 1);
            cull.comp = 5;
            em.prims.push(cull);
            em.layout.primitive_dwords = primitive_dwords(em.prims.len());
            let inputs = [
                element("SV_Position", 3, 0, 4, 4),
                element("MATERIAL", 0, 3, 1, 1),
            ];
            v.validate(&mut em.vertex_shader_for(&inputs).dxil)
                .unwrap_or_else(|e| panic!("vertex shader with primitive values, {prim:#x}: {e}"));
        }
        eprintln!("emulated mesh programs validate");
    }

    /// Both halves on the host GPU and on WARP (no mesh shaders needed): the
    /// compute program writes the 32 vertices and, from every lane, the
    /// primitive (0, 1, 2) (culled: 0, 0, 0), and the plain draw of those
    /// records covers the target with the pixel shader's colour, or
    /// nothing.
    #[test]
    #[cfg(windows)]
    fn emulated_triangles_cover_the_target() {
        use super::super::host::{Dispatch, Draw, Host, Root};
        use super::super::tests::{CULL, TRIANGLE, constant_color, triangle_mesh_emulated};
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_SHADER_VISIBILITY_ALL, D3D12_SHADER_VISIBILITY_VERTEX,
        };
        let _one = super::super::valu_tests::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ps = constant_color();
        let mut ran = 0;
        for (label, warp) in [("hardware", false), ("warp", true)] {
            let Ok(host) = Host::new(warp) else {
                eprintln!("no SM 6.6 {label} device; skipped");
                continue;
            };
            for (prim, culled) in [(TRIANGLE, false), (TRIANGLE | CULL, true)] {
                let em = triangle_mesh_emulated(prim).unwrap();
                let l = em.layout;
                let cs = &em.compute;
                let root = host
                    .root_signature_for(&[(cs, D3D12_SHADER_VISIBILITY_ALL)])
                    .unwrap_or_else(|e| panic!("{label}: compute root signature: {e}"));
                let pso = host
                    .compute_pipeline_with(&root, &cs.dxil)
                    .unwrap_or_else(|e| panic!("{label}: compute pipeline: {e}"));
                // Parameter 0 the user data, then the root views by slot:
                // 249 the draw's arguments, 250 the vertices, 251 the
                // primitives (for one group and the spare one).
                let mut user = vec![0; cs.user_data_dwords().max(1) as usize];
                for u in &cs.user_data {
                    if u.root == RootType::Other(USER_MESH_GROUP_LIMIT) {
                        user[u.index as usize] = 1;
                    }
                }
                let records = host
                    .dispatch(
                        &root,
                        &pso,
                        &Dispatch {
                            roots: vec![
                                (0, Root::Constants(user)),
                                (1, Root::Uav(4)),
                                (2, Root::Uav(2 * l.max_vertices * l.vertex_dwords)),
                                (3, Root::Uav(2 * l.max_primitives * l.primitive_dwords)),
                            ],
                            views: &[],
                            samplers: &[],
                            groups: [1, 1, 1],
                        },
                    )
                    .unwrap_or_else(|e| panic!("{label}: dispatch: {e}"));
                let [draw, vertices, primitives] = &records[..] else {
                    panic!("{label}: {} buffers back", records.len());
                };
                assert_eq!(draw[1], 1, "{label}: the draw's instance count");
                for lane in 0..32u32 {
                    let at = (lane * l.vertex_dwords) as usize;
                    let x = if lane & 1 != 0 { 3.0f32 } else { -1.0 };
                    let y = if lane & 2 != 0 { 3.0f32 } else { -1.0 };
                    let want = [x, y, 0.5, 1.0].map(f32::to_bits);
                    assert_eq!(vertices[at..at + 4], want, "{label}: vertex {lane}");
                    let at = (lane * l.primitive_dwords) as usize;
                    let want = if culled { [0; 3] } else { [0, 1, 2] };
                    assert_eq!(
                        primitives[at..at + 3],
                        want,
                        "{label}, {prim:#x}: primitive {lane}"
                    );
                }
                let vs = em.vertex_shader_for(&[]);
                let root = host
                    .root_signature_for(&[(&vs, D3D12_SHADER_VISIBILITY_VERTEX)])
                    .unwrap_or_else(|e| panic!("{label}: graphics root signature: {e}"));
                let pso = host
                    .pipeline_with(&root, &vs.dxil, &ps)
                    .unwrap_or_else(|e| panic!("{label}: graphics pipeline: {e}"));
                let texels = host
                    .draw(
                        &root,
                        &pso,
                        &Draw {
                            roots: vec![
                                (0, Root::Constants(vec![0])),
                                (
                                    1,
                                    Root::View {
                                        srv: true,
                                        data: vertices.clone(),
                                    },
                                ),
                                (
                                    2,
                                    Root::View {
                                        srv: true,
                                        data: primitives.clone(),
                                    },
                                ),
                            ],
                            textures: &[],
                            samplers: &[],
                            vertices: &[],
                            stride: 0,
                            size: (16, 16),
                            mesh_groups: 0,
                            instanced: Some((l.vertices_per_group(), 1)),
                            lines: false,
                        },
                    )
                    .unwrap_or_else(|e| panic!("{label}: draw: {e}"));
                let lit = texels.iter().filter(|t| t[3] != 0.0).count();
                if culled {
                    assert_eq!(lit, 0, "{label}: a culled triangle lit texels");
                } else {
                    assert!(
                        texels.iter().all(|t| *t == [1.0, 0.5, 0.25, 1.0]),
                        "{label}: {lit} of 256 texels lit"
                    );
                }
            }
            eprintln!("{label}: emulated mesh triangles drew");
            ran += 1;
        }
        if ran == 0 {
            eprintln!("no device ran the emulated mesh program");
        }
    }

    /// A pixel shader translated without host barycentrics, drawn from an
    /// emulated mesh program's records: the vertex shader writes the
    /// weights and the other corners' values, as the host's barycentrics
    /// and `GetAttributeAtVertex` would give them.
    #[test]
    #[cfg(windows)]
    fn emulated_triangles_feed_the_barycentrics_fallback() {
        use super::super::barycentric_tests::{first_half_pixel, without_host_barycentrics};
        use super::super::host::{Draw, Host, Root};
        use super::super::tests::{TRIANGLE, triangle_mesh_emulated};
        use windows::Win32::Graphics::Direct3D12::{D3D12_SHADER_VISIBILITY_PIXEL, D3D12_SHADER_VISIBILITY_VERTEX};
        let _one = super::super::valu_tests::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Ok(host) = Host::new(false) else {
            eprintln!("no SM 6.6 device; skipped");
            return;
        };
        let mut em = triangle_mesh_emulated(TRIANGLE).unwrap();
        em.outputs.push(element("TEXCOORD", 0, 1, 4, 2));
        em.layout.vertex_dwords = vertex_dwords(em.outputs.len());
        let l = em.layout;
        // Corner 0 top left, 1 below the target, 2 right of it; TEXCOORD0
        // 2, 6 and 10 at them. Primitive 0 the triangle, the others culled.
        let mut vertices = vec![0u32; (2 * l.max_vertices * l.vertex_dwords) as usize];
        let corners = [(-1.0f32, 1.0f32, 2.0f32), (-1.0, -3.0, 6.0), (3.0, 1.0, 10.0)];
        for (v, (x, y, t)) in corners.into_iter().enumerate() {
            let at = v * l.vertex_dwords as usize;
            let record = [x, y, 0.5, 1.0, t, t, t, t].map(f32::to_bits);
            vertices[at..at + 8].copy_from_slice(&record);
        }
        let mut primitives = vec![0u32; (2 * l.max_primitives * l.primitive_dwords) as usize];
        primitives[..3].copy_from_slice(&[0, 1, 2]);
        for paired in [false, true] {
            let ps = without_host_barycentrics(|| first_half_pixel(paired));
            let vs = em.vertex_shader(Some(&ps)).unwrap();
            let root = host
                .root_signature_for(&[(&vs, D3D12_SHADER_VISIBILITY_VERTEX), (&ps, D3D12_SHADER_VISIBILITY_PIXEL)])
                .unwrap();
            let pso = host.pipeline_with(&root, &vs.dxil, &ps.dxil).expect("graphics pipeline");
            let texels = host
                .draw(
                    &root,
                    &pso,
                    &Draw {
                        roots: vec![
                            (0, Root::Constants(vec![0])),
                            (1, Root::Constants(vec![0])),
                            (2, Root::View { srv: true, data: vertices.clone() }),
                            (3, Root::View { srv: true, data: primitives.clone() }),
                        ],
                        textures: &[],
                        samplers: &[],
                        vertices: &[],
                        stride: 0,
                        size: (8, 8),
                        mesh_groups: 0,
                        instanced: Some((l.vertices_per_group(), 1)),
                        lines: false,
                    },
                )
                .unwrap();
            // As `first_half_values_render_on_hardware_and_warp` has it.
            for (n, texel) in texels.iter().enumerate() {
                let i = (n / 8) as f32 / 16.0 + 0.5 / 16.0;
                let j = (n % 8) as f32 / 16.0 + 0.5 / 16.0;
                let partial = 2.0 + i * 4.0;
                let want = if paired { partial + 2.0 + i * 4.0 + j * 8.0 } else { partial };
                assert!(
                    (texel[0] - want).abs() < 1e-5,
                    "paired={paired} pixel={n}: got {}, want {want}",
                    texel[0]
                );
            }
        }
        eprintln!("the emulated mesh vertex shader feeds the barycentrics fallback");
    }

    /// A program that outputs lines: the line from vertex 0 (-1, -1) to
    /// vertex 3 (3, 3) crosses the target on its diagonal; a culled one
    /// lights nothing.
    #[test]
    #[cfg(windows)]
    fn emulated_lines_cross_the_target() {
        use super::super::host::{Dispatch, Draw, Host, Root};
        use super::super::tests::{CULL, constant_color, line_mesh_emulated};
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_SHADER_VISIBILITY_ALL, D3D12_SHADER_VISIBILITY_VERTEX,
        };
        let _one = super::super::valu_tests::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Ok(host) = Host::new(false) else {
            eprintln!("no SM 6.6 hardware device; skipped");
            return;
        };
        const LINE: u32 = 3 << 10;
        for (prim, culled) in [(LINE, false), (LINE | CULL, true)] {
            let em = line_mesh_emulated(prim).unwrap();
            let l = em.layout;
            assert!(l.lines());
            assert_eq!(l.vertices_per_group(), 64);
            let cs = &em.compute;
            let root = host
                .root_signature_for(&[(cs, D3D12_SHADER_VISIBILITY_ALL)])
                .unwrap();
            let pso = host.compute_pipeline_with(&root, &cs.dxil).unwrap();
            let mut user = vec![0; cs.user_data_dwords().max(1) as usize];
            for u in &cs.user_data {
                if u.root == RootType::Other(USER_MESH_GROUP_LIMIT) {
                    user[u.index as usize] = 1;
                }
            }
            let records = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![
                            (0, Root::Constants(user)),
                            (1, Root::Uav(4)),
                            (2, Root::Uav(2 * l.max_vertices * l.vertex_dwords)),
                            (3, Root::Uav(2 * l.max_primitives * l.primitive_dwords)),
                        ],
                        views: &[],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap();
            let [_, vertices, primitives] = &records[..] else {
                panic!("{} buffers back", records.len());
            };
            let want = if culled { [0; 3] } else { [0, 3, 0] };
            assert_eq!(primitives[..3], want, "{prim:#x}: the line's ends");
            let vs = em.vertex_shader_for(&[]);
            let groot = host
                .root_signature_for(&[(&vs, D3D12_SHADER_VISIBILITY_VERTEX)])
                .unwrap();
            let gpso = host
                .line_pipeline_with(&groot, &vs.dxil, &constant_color())
                .unwrap();
            let texels = host
                .draw(
                    &groot,
                    &gpso,
                    &Draw {
                        roots: vec![
                            (0, Root::Constants(vec![0])),
                            (
                                1,
                                Root::View {
                                    srv: true,
                                    data: vertices.clone(),
                                },
                            ),
                            (
                                2,
                                Root::View {
                                    srv: true,
                                    data: primitives.clone(),
                                },
                            ),
                        ],
                        textures: &[],
                        samplers: &[],
                        vertices: &[],
                        stride: 0,
                        size: (16, 16),
                        mesh_groups: 0,
                        instanced: Some((l.vertices_per_group(), 1)),
                        lines: true,
                    },
                )
                .unwrap();
            let lit: Vec<(usize, usize)> = (0..256)
                .filter(|&i| texels[i][3] != 0.0)
                .map(|i| (i % 16, i / 16))
                .collect();
            if culled {
                assert!(lit.is_empty(), "a culled line lit {lit:?}");
            } else {
                // The diagonal from the bottom left to the top right: one
                // texel a column, at row 15 - x (give or take one).
                assert!(
                    lit.len() >= 15 && lit.len() <= 32,
                    "{} texels lit: {lit:?}",
                    lit.len()
                );
                for &(x, y) in &lit {
                    assert!(
                        (x + y).abs_diff(15) <= 1,
                        "texel ({x}, {y}) off the diagonal"
                    );
                    assert_eq!(texels[y * 16 + x], [1.0, 0.5, 0.25, 1.0]);
                }
            }
        }
    }

    #[test]
    fn the_rest_reads_back() {
        use super::super::tests::{TRIANGLE, line_mesh_emulated, triangle_mesh_emulated};
        for mut em in [
            triangle_mesh_emulated(TRIANGLE).unwrap(),
            line_mesh_emulated(3 << 10).unwrap(),
        ] {
            em.prims.push(element("MATERIAL", 0, 1, 1, 1));
            let bytes = em.rest_bytes();
            let back = EmulatedMesh::with_rest(em.compute.clone(), &bytes).expect("reads back");
            assert_eq!(back.layout, em.layout);
            assert_eq!(back.outputs, em.outputs);
            assert_eq!(back.prims, em.prims);
            assert!(
                EmulatedMesh::with_rest(em.compute.clone(), &bytes[..bytes.len() - 1]).is_none()
            );
            assert!(
                EmulatedMesh::with_rest(em.compute.clone(), &[&bytes[..], &[0]].concat()).is_none()
            );
        }
    }

    /// The indirect form, recorded as `victory-gpu`'s `draw.rs` does: the
    /// draw's arguments written, the record dispatched through a command
    /// signature, the instance count it raises drawn through another. A
    /// record of no groups (one past a count buffer's count) draws nothing;
    /// one of more groups than the buffers hold draws those it holds; two
    /// records in a row reuse the buffers.
    #[test]
    #[cfg(windows)]
    fn emulated_indirect_draws_cover_the_target() {
        use super::super::host::{EmulatedIndirect, Host};
        use super::super::tests::{TRIANGLE, constant_color, triangle_mesh_emulated};
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_SHADER_VISIBILITY_ALL, D3D12_SHADER_VISIBILITY_VERTEX,
        };
        let _one = super::super::valu_tests::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Ok(host) = Host::new(false) else {
            eprintln!("no SM 6.6 hardware device; skipped");
            return;
        };
        let em = triangle_mesh_emulated(TRIANGLE).unwrap();
        let l = em.layout;
        let cs = &em.compute;
        let croot = host
            .root_signature_for(&[(cs, D3D12_SHADER_VISIBILITY_ALL)])
            .unwrap();
        let cpso = host.compute_pipeline_with(&croot, &cs.dxil).unwrap();
        let vs = em.vertex_shader_for(&[]);
        let groot = host
            .root_signature_for(&[(&vs, D3D12_SHADER_VISIBILITY_VERTEX)])
            .unwrap();
        let gpso = host
            .pipeline_with(&groot, &vs.dxil, &constant_color())
            .unwrap();
        // Room for one group and the spare one.
        let mut user = vec![0; cs.user_data_dwords().max(1) as usize];
        for u in &cs.user_data {
            if u.root == RootType::Other(USER_MESH_GROUP_LIMIT) {
                user[u.index as usize] = 1;
            }
        }
        let bytes = [l.vertex_bytes(2), l.primitive_bytes(2)];
        for (records, lit, instances) in [
            (&[[1, 1, 1]][..], true, 1),
            (&[[0, 1, 1]][..], false, 0),
            (&[[1000, 1, 1]][..], true, 1),
            (&[[1, 1, 1], [0, 1, 1]][..], true, 0),
        ] {
            let (texels, args) = host
                .emulated_indirect(&EmulatedIndirect {
                    compute: (&croot, &cpso),
                    user: &user,
                    graphics: (&groot, &gpso),
                    records,
                    vertices_per_group: l.vertices_per_group(),
                    bytes,
                    size: (16, 16),
                })
                .unwrap_or_else(|e| panic!("{records:?}: {e}"));
            assert_eq!(
                args,
                [l.vertices_per_group(), instances, 0, 0],
                "{records:?}: the draw's arguments"
            );
            let n = texels.iter().filter(|t| t[3] != 0.0).count();
            if lit {
                assert!(
                    texels.iter().all(|t| *t == [1.0, 0.5, 0.25, 1.0]),
                    "{records:?}: {n} of 256 texels lit"
                );
            } else {
                assert_eq!(n, 0, "{records:?}: an empty record lit texels");
            }
        }
    }
}
