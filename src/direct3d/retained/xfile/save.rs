use super::*;
use std::collections::BTreeSet;
use std::io::Write;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Binary,
    Compressed,
    Text,
}
struct Writer {
    bytes: Vec<u8>,
    binary: bool,
    names: BTreeSet<String>,
}
impl Writer {
    fn sep(&mut self, b: u8) {
        if !self.binary {
            self.bytes.push(b)
        }
    }
    fn op(&mut self, op: u16, text: u8) {
        if self.binary {
            self.bytes.extend(op.to_le_bytes())
        } else {
            self.bytes.push(text)
        }
    }
    fn word(&mut self, s: &str) {
        if self.binary {
            self.bytes.extend(1u16.to_le_bytes());
            self.bytes.extend((s.len() as u32).to_le_bytes())
        }
        self.bytes.extend(s.as_bytes());
        self.sep(b' ')
    }
    fn begin(&mut self, kind: &str, name: &str) -> Result<()> {
        self.word(kind);
        if !name.is_empty() {
            if !name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
                || name.as_bytes()[0].is_ascii_digit()
            {
                return Err(Error::BAD_VALUE);
            }
            if self.names.insert(name.to_owned()) {
                self.word(name)
            }
        }
        self.op(10, b'{');
        Ok(())
    }
    fn end(&mut self) {
        self.op(11, b'}');
        self.sep(b'\n')
    }
    fn uint(&mut self, n: usize, sep: u8) {
        if self.binary {
            self.bytes.extend(3u16.to_le_bytes());
            self.bytes.extend((n as u32).to_le_bytes())
        } else {
            self.bytes.extend(n.to_string().bytes());
            self.sep(sep)
        }
    }
    fn floats(&mut self, v: &[f32], sep: u8) {
        if self.binary {
            self.bytes.extend(7u16.to_le_bytes());
            self.bytes.extend((v.len() as u32).to_le_bytes());
            for f in v {
                self.bytes.extend(f.to_le_bytes())
            }
        } else {
            for (i, f) in v.iter().enumerate() {
                self.bytes.extend(f.to_string().bytes());
                self.sep(if i + 1 == v.len() { b';' } else { sep })
            }
        }
    }
    fn mesh(&mut self, mesh: &Mesh, flags: u32) -> Result<()> {
        self.begin("Mesh", &mesh.name())?;
        let m = mesh.data();
        let count = m.faces.len();
        let mut corners = vec![];
        for face in &m.faces {
            let f = face.data();
            corners.extend(f.corners.iter().map(|c| {
                (
                    m.positions[c.vertex],
                    c.normal.unwrap_or(f.shape.normal),
                    c.uv,
                )
            }));
        }
        let indices = |w: &mut Self| {
            w.uint(count, b';');
            let mut n = 0;
            for (i, face) in m.faces.iter().enumerate() {
                let len = face.data().corners.len();
                w.uint(len, b';');
                for j in 0..len {
                    w.uint(n, if j + 1 == len { b';' } else { b',' });
                    n += 1
                }
                w.sep(if i + 1 == count { b';' } else { b',' });
            }
        };
        for field in [0, 1, 2] {
            if field != 0 {
                if flags & field == 0 {
                    continue;
                }
                self.begin(
                    if field == 1 {
                        "MeshNormals"
                    } else {
                        "MeshTextureCoords"
                    },
                    "",
                )?;
            }
            self.uint(corners.len(), b';');
            for (i, (p, n, uv)) in corners.iter().enumerate() {
                self.floats(
                    match field {
                        0 => p,
                        1 => n,
                        _ => uv,
                    },
                    b';',
                );
                self.sep(if i + 1 == corners.len() { b';' } else { b',' });
            }
            if field != 2 {
                indices(self)
            }
            if field != 0 {
                self.end()
            }
        }
        if flags & 4 != 0 && count != 0 {
            self.begin("MeshMaterialList", "")?;
            self.uint(count, b';');
            self.uint(count, b';');
            for i in 0..count {
                self.uint(i, if i + 1 == count { b';' } else { b',' })
            }
            for face in &m.faces {
                let a = face.appearance();
                let mat = a.material.map(|m| m.material()).unwrap_or_default();
                self.begin("Material", "")?;
                self.floats(&mat.diffuse, b';');
                self.sep(b';');
                self.floats(&[mat.power], b';');
                self.floats(&mat.specular[..3], b';');
                self.sep(b';');
                self.floats(&mat.emissive[..3], b';');
                self.sep(b';');
                if let Some(t) = a.texture.filter(|_| flags & 8 != 0) {
                    let name = t.name();
                    if !name.is_empty() {
                        if name.contains('"') {
                            return Err(Error::BAD_VALUE);
                        }
                        self.begin("TextureFilename", "")?;
                        if self.binary {
                            self.bytes.extend(2u16.to_le_bytes());
                            self.bytes.extend((name.len() as u32).to_le_bytes());
                            self.bytes.extend(name.bytes());
                            self.bytes.extend(20u16.to_le_bytes());
                        } else {
                            self.bytes.extend(format!("\"{name}\";").as_bytes())
                        }
                        self.end()
                    }
                }
                self.end()
            }
            self.end()
        }
        self.end();
        Ok(())
    }
}
impl Frame {
    pub fn save_x(&self, format: Format, flags: u32, out: &mut impl Write) -> Result<()> {
        if self.version() < Version::V2 {
            return Err(Error::NO_INTERFACE);
        }
        if flags & !15 != 0 {
            return Err(Error::BAD_VALUE);
        }
        let mut w = Writer {
            bytes: vec![],
            binary: format == Format::Binary,
            names: BTreeSet::new(),
        };
        let mut stack = vec![Some(self.clone())];
        while let Some(next) = stack.pop() {
            let Some(f) = next else {
                w.end();
                continue;
            };
            w.begin("Frame", &f.name())?;
            w.begin("FrameTransformMatrix", "")?;
            w.floats(f.local_matrix().as_flattened(), b',');
            w.sep(b';');
            w.end();
            for v in f.visuals() {
                if let Visual::Mesh(mesh) = v {
                    w.mesh(&mesh, flags)?
                }
            }
            stack.push(None);
            stack.extend(f.children().into_iter().rev().map(Some));
            if w.bytes.len() > MAX_BYTES - 16 {
                return Err(Error::BAD_ALLOC);
            }
        }
        let mut bytes = match format {
            Format::Binary => b"xof 0303bin 0032".to_vec(),
            Format::Text => b"xof 0303txt 0032".to_vec(),
            Format::Compressed => b"xof 0303tzip0032".to_vec(),
        };
        if format == Format::Compressed {
            bytes.extend((w.bytes.len() as u32 + 16).to_le_bytes());
            for chunk in w.bytes.chunks(32768) {
                let compressed = miniz_oxide::deflate::compress_to_vec(chunk, 6);
                bytes.extend((chunk.len() as u16).to_le_bytes());
                bytes.extend(((compressed.len() + 2) as u16).to_le_bytes());
                bytes.extend(*b"CK");
                bytes.extend(compressed);
            }
        } else {
            bytes.extend(w.bytes)
        }
        out.write_all(&bytes).map_err(|_| Error::BAD_FILE)
    }
}
