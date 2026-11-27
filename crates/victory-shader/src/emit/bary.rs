//! Barycentrics on hosts without them: no `BarycentricsSupported`, which
//! under vkd3d-proton is `VK_KHR_fragment_shader_barycentric` (Intel's
//! integrated GPUs under Mesa lack it). The host refuses a pixel shader
//! that reads `SV_Barycentrics` or calls `GetAttributeAtVertex`.
//!
//! A pixel shader translated for such a host ([`super::set_host_barycentrics`])
//! reads plain inputs of its own instead:
//!
//! * [`WEIGHTS`] in place of `SV_Barycentrics`, one per interpolation mode
//!   (index 0, 1 as the system value's): three floats that the stage
//!   before sets to (1, 0, 0), (0, 1, 0) and (0, 0, 1) at the three
//!   vertices. Interpolated in the mode the barycentrics were read in, they
//!   are the barycentrics.
//! * for a constant input read at vertex 1 or 2, `VICTORYV1_<name>` and
//!   `VICTORYV2_<name>` (with the input's semantic index), constant, which
//!   the stage before sets to that vertex's value at all three vertices.
//!   Vertex 0 is the input itself: the host's flat value is its provoking
//!   vertex's, which is vertex 0 as the barycentrics order them.
//!
//! Their registers follow the pixel shader's other inputs
//! (`Lower::place_fallback_inputs`).
//!
//! The stage before is [`barycentric_gs`], a geometry shader between the
//! translated vertex and pixel shaders (triangles only), or for an emulated
//! mesh program its vertex shader of ours (`mesh_emu`), which knows the
//! corner it draws. Both take the vertices in the order the host's
//! barycentrics would: the triangle's own.

use super::bitcode::{Attr, Cast, Term, V};
use super::container::SigElement;
use super::shader::{Geometry, Shader};
use crate::ShaderError;
use crate::dxbc::{Container, FourCC};

/// The input that stands for `SV_Barycentrics`.
pub const WEIGHTS: &str = "VICTORYBARY";

/// The prefix of the inputs that hold vertex 1's and 2's values of a
/// constant input: `VICTORYV1_TEXCOORD` index 3 is vertex 1's `TEXCOORD3`.
pub const VERTEX: &str = "VICTORYV";

/// The registers a stage passes to the pixel shader.
pub(super) const MAX_ROWS: u32 = 32;

/// `e` (the console's `SV_Barycentrics`, or a new element) as a
/// [`WEIGHTS`] input; its register is given later.
pub(super) fn as_weights(e: &mut SigElement) {
    e.name = WEIGHTS.into();
    e.kind = 0;
    e.comp = 9;
    e.half = false;
    if e.interp == 0 {
        e.interp = 2;
    }
}

/// The input holding vertex `k`'s value of input `name`.
pub(super) fn vertex_name(k: u8, name: &str) -> String {
    format!("{VERTEX}{k}_{name}")
}

/// The vertex and the input whose value `name` holds, if it is one of ours.
pub(super) fn copied(name: &str) -> Option<(u8, &str)> {
    let rest = name.strip_prefix(VERTEX)?;
    let (k, rest) = rest.split_at_checked(1)?;
    let k = match k {
        "1" => 1,
        "2" => 2,
        _ => return None,
    };
    Some((k, rest.strip_prefix('_')?))
}

/// Whether `e` is an input of the fallback.
pub(super) fn ours(e: &SigElement) -> bool {
    e.kind == 0 && (e.name == WEIGHTS || copied(&e.name).is_some())
}

/// Whether the translated pixel shader `ps` (a DXIL container) reads
/// inputs of the fallback: then the stage before has to write them.
pub fn needs_barycentric_stage(ps: &[u8]) -> bool {
    let Ok(c) = Container::parse(ps) else {
        return false;
    };
    c.part(FourCC::ISG1)
        .and_then(|p| super::signature(p.data).ok())
        .is_some_and(|inputs| inputs.iter().any(ours))
}

/// A pixel shader's inputs with the interpolation modes its `PSV0` gives.
pub(super) fn pixel_inputs(ps: &[u8]) -> Result<Vec<SigElement>, ShaderError> {
    let c = Container::parse(ps)?;
    let mut inputs = match c.part(FourCC::ISG1) {
        Some(part) => super::signature(part.data)?,
        None => Vec::new(),
    };
    if let Some(psv) = c.part(FourCC::PSV0) {
        super::psv_interpolation(psv.data, 0, false, &mut inputs)?;
    }
    Ok(inputs)
}

/// The scalars a geometry shader may emit per invocation.
const MAX_SCALARS: u32 = 1024;

/// What an output of [`barycentric_gs`] carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Feed {
    /// Input element `n` at the vertex emitted.
    Input(usize),
    /// Input element `n` at vertex `k`, at all three.
    Vertex(u8, usize),
    /// The weights: 1 in the emitted vertex's column.
    Weights,
    /// The primitive's number.
    Primitive,
    Zero,
}

/// The geometry shader (a DXIL container) between the translated vertex
/// shader `vs` and a pixel shader `ps` that reads the fallback's inputs
/// (both as `HostShader::dxil`), for triangles. Its inputs are the vertex
/// shader's outputs, register for register; its outputs the pixel shader's
/// inputs, register for register, taken from the vertex shader's outputs
/// of the same semantic (zero where there is none), plus what else of the
/// vertex shader's the rasteriser takes (the position, clip and cull
/// distances, the target array and viewport index).
pub fn barycentric_gs(vs: &[u8], ps: &[u8]) -> Result<Vec<u8>, ShaderError> {
    let c = Container::parse(vs)?;
    let outputs = match c.part(FourCC::OSG1) {
        Some(part) => super::signature(part.data)?,
        None => Vec::new(),
    };
    build(outputs, &pixel_inputs(ps)?)
}

/// The interpolation mode a vertex shader's output of this kind and
/// component type is declared with (`emit_program`).
fn vertex_mode(e: &SigElement) -> u8 {
    match (e.kind, e.comp) {
        (3, _) => 4,
        (0 | 6 | 7, 9) => 2,
        (0, _) => 1,
        _ => 0,
    }
}

fn build(mut inputs: Vec<SigElement>, ps_inputs: &[SigElement]) -> Result<Vec<u8>, ShaderError> {
    let unsupported = |what| ShaderError::Unsupported { offset: 0, what };
    if inputs.iter().any(|e| e.row.is_none()) {
        return Err(unsupported("a vertex shader output without a register, before the barycentrics stage"));
    }
    for e in &mut inputs {
        e.interp = vertex_mode(e);
        e.usage = (1 << e.cols) - 1;
    }
    let find = |name: &str, index: u32, kind: u8| {
        inputs
            .iter()
            .position(|o| o.kind == kind && o.index == index && o.name.eq_ignore_ascii_case(name))
    };
    let mut outputs: Vec<(SigElement, Feed)> = Vec::new();
    for e in ps_inputs.iter().filter(|e| e.row.is_some()) {
        let from = if e.kind == 0 && e.name == WEIGHTS {
            Feed::Weights
        } else if let Some((k, name)) = copied(&e.name).filter(|_| e.kind == 0) {
            find(name, e.index, 0).map_or(Feed::Zero, |i| Feed::Vertex(k, i))
        } else {
            match e.kind {
                0 | 3 | 4 | 5 | 6 | 7 => find(&e.name, e.index, e.kind).map_or(Feed::Zero, Feed::Input),
                10 => Feed::Primitive,
                // Made by the rasteriser (front face, sample index...).
                _ => continue,
            }
        };
        let mut out = e.clone();
        out.usage = (1 << out.cols) - 1;
        out.half = false;
        if out.interp == 0 {
            out.interp = vertex_mode(&out);
        }
        outputs.push((out, from));
    }
    // What the rasteriser takes that the pixel shader does not read: in
    // registers of its own after the pixel shader's.
    let mut next = outputs.iter().filter_map(|(e, _)| e.row).map(|r| r + 1).max().unwrap_or(0);
    for (i, o) in inputs.iter().enumerate() {
        let fed = |e: &SigElement| e.kind == o.kind && e.index == o.index;
        if !matches!(o.kind, 3..=7) || outputs.iter().any(|(e, _)| fed(e)) {
            continue;
        }
        let out = SigElement {
            row: Some(next),
            col: 0,
            ..o.clone()
        };
        next += 1;
        outputs.push((out, Feed::Input(i)));
    }
    if next > MAX_ROWS {
        return Err(unsupported("more outputs than a geometry shader passes, for the barycentrics stage"));
    }
    if !outputs.iter().any(|(e, from)| e.kind == 3 && matches!(from, Feed::Input(_))) {
        return Err(unsupported("a vertex shader without a position, before the barycentrics stage"));
    }
    let scalars: u32 = outputs.iter().map(|(e, _)| u32::from(e.cols)).sum();
    if scalars * 3 > MAX_SCALARS {
        return Err(unsupported(
            "more output components than a geometry shader emits, for the barycentrics stage",
        ));
    }

    let mut s = Shader::new(false);
    s.geometry = Some(Geometry { max_vertices: 3 });
    s.inputs = inputs;
    s.outputs = outputs.iter().map(|(e, _)| e.clone()).collect();
    let b = s.entry;
    let primitive = outputs
        .iter()
        .any(|(_, from)| *from == Feed::Primitive)
        .then(|| s.op(b, "primitiveID.i32", Attr::ReadNone, s.t.i32, 108, &[]));
    let mut loaded: Vec<((usize, u8, u32), V)> = Vec::new();
    let stream = s.m.i8(0);
    for vertex in 0..3u32 {
        for (id, (e, from)) in outputs.iter().enumerate() {
            let float = e.comp == 9;
            for col in 0..e.cols {
                let at = match *from {
                    Feed::Input(i) => Some((i, vertex)),
                    Feed::Vertex(k, i) => Some((i, u32::from(k))),
                    _ => None,
                };
                // (value, whether it is a float)
                let (value, is_float) = match (*from, at) {
                    (_, Some((i, v))) if col < s.inputs[i].cols => {
                        let key = (i, col, v);
                        let x = match loaded.iter().find(|(k, _)| *k == key) {
                            Some(&(_, x)) => x,
                            None => {
                                let x = load(&mut s, i, col, v);
                                loaded.push((key, x));
                                x
                            }
                        };
                        (x, s.inputs[i].comp == 9)
                    }
                    (Feed::Weights, _) => {
                        let w = if u32::from(col) == vertex { 1f32 } else { 0f32 };
                        (s.m.f32(w.to_bits()), true)
                    }
                    (Feed::Primitive, _) => (primitive.expect("the primitive's number"), false),
                    _ => (if float { s.m.f32(0) } else { s.m.i32(0) }, float),
                };
                let value = match (float, is_float) {
                    (true, false) => s.m.cast(b, Cast::Bitcast, value, s.t.f32),
                    (false, true) => s.m.cast(b, Cast::Bitcast, value, s.t.i32),
                    _ => value,
                };
                let name = if float { "storeOutput.f32" } else { "storeOutput.i32" };
                let args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), value];
                s.op(b, name, Attr::NoUnwind, s.t.void, 5, &args);
            }
        }
        s.op(b, "emitStream", Attr::NoUnwind, s.t.void, 97, &[stream]);
    }
    s.op(b, "cutStream", Attr::NoUnwind, s.t.void, 98, &[stream]);
    s.m.terminate(b, Term::Ret);
    Ok(s.finish())
}

/// Column `col` of input `id` at vertex `vertex` of the triangle.
fn load(s: &mut Shader, id: usize, col: u8, vertex: u32) -> V {
    let (name, ty) = if s.inputs[id].comp == 9 {
        ("loadInput.f32", s.t.f32)
    } else {
        ("loadInput.i32", s.t.i32)
    };
    let args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), s.m.i32(vertex)];
    let entry = s.entry;
    s.op(entry, name, Attr::ReadNone, ty, 4, &args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(name: &str, index: u32, kind: u8, comp: u8, row: u32, cols: u8, interp: u8) -> SigElement {
        SigElement {
            name: name.into(),
            index,
            kind,
            comp,
            interp,
            row: Some(row),
            col: 0,
            cols,
            usage: (1 << cols) - 1,
            half: false,
        }
    }

    #[test]
    fn fallback_names_read_back() {
        let name = vertex_name(2, "TEXCOORD");
        assert_eq!(name, "VICTORYV2_TEXCOORD");
        assert_eq!(copied(&name), Some((2, "TEXCOORD")));
        assert_eq!(copied("VICTORYV0_TEXCOORD"), None);
        assert_eq!(copied("TEXCOORD"), None);
        assert!(ours(&element(WEIGHTS, 0, 0, 9, 3, 3, 2)));
        assert!(!ours(&element("TEXCOORD", 0, 0, 9, 3, 3, 2)));
    }

    /// The stage is a geometry shader of triangles in and three vertices
    /// out, with the vertex shader's outputs as its inputs and the pixel
    /// shader's inputs as its outputs, plus the position the pixel shader
    /// does not read; the validator, where there is one, accepts it.
    #[test]
    fn the_barycentrics_stage_is_a_geometry_shader() {
        let vs = vec![
            element("SV_Position", 0, 3, 9, 0, 4, 0),
            element("TEXCOORD", 0, 0, 9, 1, 4, 0),
            element("TEXCOORD", 1, 0, 5, 2, 2, 0),
        ];
        let ps = vec![
            element("TEXCOORD", 0, 0, 9, 0, 4, 1),
            element("TEXCOORD", 1, 0, 5, 1, 2, 1),
            element(WEIGHTS, 0, 0, 9, 2, 3, 2),
            element(&vertex_name(1, "TEXCOORD"), 0, 0, 9, 3, 4, 1),
            element(&vertex_name(2, "TEXCOORD"), 0, 0, 9, 4, 4, 1),
            element("SV_IsFrontFace", 0, 13, 1, 5, 1, 1),
        ];
        let gs = build(vs, &ps).unwrap();
        let c = Container::parse(&gs).unwrap();
        // Program version: geometry (2), shader model 6.6.
        assert_eq!(c.part(FourCC::DXIL).unwrap().data[..4], [0x66, 0, 2, 0]);
        let sig = |fourcc| super::super::signature(c.part(fourcc).unwrap().data).unwrap();
        let (ins, outs) = (sig(FourCC::ISG1), sig(FourCC::OSG1));
        assert_eq!(ins.len(), 3);
        // The five the pixel shader reads (not the front face) and the
        // position after them.
        let rows: Vec<_> = outs.iter().map(|e| (e.name.as_str(), e.row)).collect();
        assert_eq!(
            rows,
            [
                ("TEXCOORD", Some(0)),
                ("TEXCOORD", Some(1)),
                (WEIGHTS, Some(2)),
                ("VICTORYV1_TEXCOORD", Some(3)),
                ("VICTORYV2_TEXCOORD", Some(4)),
                ("SV_Position", Some(5)),
            ]
        );
        #[cfg(windows)]
        if let Ok(mut v) = super::super::validator::Validator::load(
            super::super::validator::Validator::default_path().as_deref(),
        ) {
            v.validate(&mut gs.clone()).unwrap();
        }
    }

    #[test]
    fn a_vertex_shader_without_a_position_is_refused() {
        let vs = vec![element("TEXCOORD", 0, 0, 9, 0, 4, 0)];
        let ps = vec![element(WEIGHTS, 0, 0, 9, 0, 3, 2)];
        assert!(build(vs, &ps).is_err());
    }
}
