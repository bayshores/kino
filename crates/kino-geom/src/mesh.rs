//! 3D object files (.glb, .stl, .obj) read into one plain list of triangles, upright and facing the
//! viewer: x to the right, y up, z toward the viewer, as glTF has it. Pictures are handed on as the
//! file holds them; whoever paints with them decodes them.

mod glb;
mod obj;
mod stl;

/// The most triangles kino takes: past this a scan costs more to read than anybody sees of it.
pub const MAX_TRIANGLES: usize = 4_000_000;

/// Which kind of file the bytes are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshKind {
    Glb,
    Stl,
    Obj,
}

impl MeshKind {
    /// The kind a file ending says ("glb", ".STL").
    pub fn of_ending(ending: &str) -> Option<Self> {
        match ending.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "glb" => Some(Self::Glb),
            "stl" => Some(Self::Stl),
            "obj" => Some(Self::Obj),
            _ => None,
        }
    }
}

/// A run of triangles with one paint.
#[derive(Debug, Clone, PartialEq)]
pub struct Paint {
    /// The first triangle after this run.
    pub end: usize,
    /// In linear light.
    pub color: [f32; 3],
    /// Its picture, a number in [`Mesh::pictures`].
    pub picture: Option<usize>,
}

/// The triangles of a whole file, with every part where the file puts it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mesh {
    pub points: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    /// The color of each point in linear light; empty when the file has none.
    pub colors: Vec<[f32; 3]>,
    /// Where each point lies in its picture; empty when there are no pictures.
    pub uvs: Vec<[f32; 2]>,
    /// Runs of triangles, in order; empty when the file says nothing about color.
    pub paints: Vec<Paint>,
    /// PNG, JPEG or WebP files.
    pub pictures: Vec<Vec<u8>>,
}

impl Mesh {
    /// Whether the file says what color it is.
    pub fn has_color(&self) -> bool {
        !self.colors.is_empty()
            || (self.paints.iter()).any(|p| p.picture.is_some() || p.color != [1.0; 3])
    }

    /// The paint of triangle `at`.
    pub fn paint_of(&self, at: usize) -> Option<&Paint> {
        self.paints
            .get(self.paints.partition_point(|paint| paint.end <= at))
    }

    /// Drops triangles that are none, and says why when nothing is left.
    fn checked(mut self) -> Result<Self, String> {
        let points = &self.points;
        let real = |t: &[u32; 3]| {
            let [a, b, c] = t.map(|i| points.get(i as usize));
            let (Some(a), Some(b), Some(c)) = (a, b, c) else {
                return false;
            };
            [a, b, c].iter().all(|p| p.iter().all(|n| n.is_finite())) && a != b && b != c && a != c
        };
        let mut kept = Vec::with_capacity(self.triangles.len());
        let mut from = 0;
        for paint in &mut self.paints {
            kept.extend(self.triangles[from..paint.end].iter().filter(|t| real(t)));
            from = paint.end;
            paint.end = kept.len();
        }
        kept.extend(self.triangles[from..].iter().filter(|t| real(t)));
        self.triangles = kept;
        if self.triangles.is_empty() {
            return Err("this 3D file has no surface: no triangles in it".into());
        }
        if self.triangles.len() > MAX_TRIANGLES {
            return Err(format!(
                "this 3D file has {} triangles; kino reads up to {MAX_TRIANGLES}. Export a simpler version",
                self.triangles.len()
            ));
        }
        Ok(self)
    }
}

/// Reads a whole file, or says in one sentence why it cannot be used.
pub fn read_mesh(bytes: &[u8], kind: MeshKind) -> Result<Mesh, String> {
    match kind {
        MeshKind::Glb => glb::read(bytes),
        MeshKind::Stl => stl::read(bytes),
        MeshKind::Obj => obj::read(bytes),
    }?
    .checked()
}

fn linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A .glb with one red triangle in a node that is moved up by 2 and twice as large.
    fn tiny_glb() -> Vec<u8> {
        let mut binary = Vec::new();
        for n in [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            binary.extend(n.to_le_bytes());
        }
        binary.extend([0_u8, 1, 2, 0]);
        let mut json = br#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
"nodes":[{"translation":[0,2,0],"children":[1]},{"scale":[2,2,2],"mesh":0}],
"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1,"material":0}]}],
"materials":[{"pbrMetallicRoughness":{"baseColorFactor":[1,0,0,1]}}],
"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},
{"bufferView":1,"componentType":5121,"count":3,"type":"SCALAR"}],
"bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":3}],
"buffers":[{"byteLength":40}]}"#
            .to_vec();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut out = b"glTF\x02\0\0\0".to_vec();
        out.extend((28 + json.len() as u32 + binary.len() as u32).to_le_bytes());
        for (kind, chunk) in [(b"JSON", &json), (b"BIN\0", &binary)] {
            out.extend((chunk.len() as u32).to_le_bytes());
            out.extend(kind);
            out.extend(chunk);
        }
        out
    }

    #[test]
    fn every_kind_of_file_becomes_upright_triangles() {
        let glb = read_mesh(&tiny_glb(), MeshKind::Glb).unwrap();
        assert_eq!(
            glb.points,
            [[0.0, 2.0, 0.0], [2.0, 2.0, 0.0], [0.0, 4.0, 0.0]]
        );
        assert_eq!(glb.paint_of(0).unwrap().color, [1.0, 0.0, 0.0]);
        assert!(glb.has_color());

        // An .stl stands on its z axis and is looked at along y.
        let text = "solid a\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 2 3\nendloop\nendfacet\nendsolid a\n";
        let mut binary = vec![0_u8; 80];
        binary.extend(1_u32.to_le_bytes());
        for n in [
            0.0_f32, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 3.0,
        ] {
            binary.extend(n.to_le_bytes());
        }
        binary.extend([0, 0]);
        for bytes in [text.as_bytes(), &binary] {
            let stl = read_mesh(bytes, MeshKind::Stl).unwrap();
            assert_eq!(stl.points[2], [0.0, 3.0, -2.0]);
            assert!(!stl.has_color());
        }

        let square =
            "v 0 0 0 1 0 0\nv 1 0 0 1 0 0\nv 1 1 0 0 0 1\nv 0 1 0 0 0 1\nf 1/1/1 2/2/1 3 -1\n";
        let obj = read_mesh(square.as_bytes(), MeshKind::Obj).unwrap();
        assert_eq!(obj.triangles, [[0, 1, 2], [0, 2, 3]]);
        assert_eq!(obj.colors[2], [0.0, 0.0, 1.0]);

        for (bytes, kind) in [
            (&b"glTF"[..], MeshKind::Glb),
            (b"solid nothing", MeshKind::Stl),
            (b"v 1 2 3", MeshKind::Obj),
        ] {
            assert!(read_mesh(bytes, kind).is_err());
        }
    }
}
