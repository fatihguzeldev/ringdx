use super::*;

// These descriptors contain only DWORDs on both guest architectures.
fn write(out: &mut [u8], words: &[u32]) -> Result<()> {
    let out = out.get_mut(..words.len() * 4).ok_or(Error::INVALID_CALL)?;
    for (bytes, value) in out.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

fn pool_id(pool: Pool) -> u32 {
    match pool {
        Pool::Default => 0,
        Pool::Managed => 1,
        Pool::SystemMemory => 2,
        Pool::Scratch => 3,
    }
}

fn image_desc(
    out: &mut [u8],
    version: Version,
    surface: &Surface,
    depth: Option<u32>,
) -> Result<()> {
    let img = surface.image();
    let format = abi::native_format(img.format());
    let pool = pool_id(surface.pool());
    let usage = surface.usage.0;
    let (w, h) = (img.width(), img.height());
    let bytes = || {
        w.checked_mul(h)?
            .checked_mul(img.format().bytes_per_pixel())?
            .checked_mul(depth.unwrap_or(1))
    };
    match (version, depth) {
        (Version::D3d8, Some(d)) => write(
            out,
            &[
                format,
                2,
                usage,
                pool,
                bytes().ok_or(Error::INVALID_CALL)?,
                w,
                h,
                d,
            ],
        ),
        (Version::D3d8, None) => write(
            out,
            &[
                format,
                1,
                usage,
                pool,
                bytes().ok_or(Error::INVALID_CALL)?,
                surface.multisample_type(),
                w,
                h,
            ],
        ),
        (_, Some(d)) => write(out, &[format, 2, usage, pool, w, h, d]),
        (_, None) => write(
            out,
            &[format, 1, usage, pool, surface.multisample_type(), 0, w, h],
        ),
    }
}
fn level_desc(out: &mut [u8], version: Version, texture: &Texture, level: usize) -> Result<()> {
    let slices = texture.levels.get(level).ok_or(Error::INVALID_CALL)?;
    let depth = (texture.kind == TextureKind::Volume).then_some(slices.len() as u32);
    image_desc(out, version, &slices[0], depth)
}
fn mono_desc(out: &mut [u8], m: &mono::MonoSurface) -> Result<()> {
    let [w, h] = m.dimensions();
    write(
        out,
        &[
            118,
            1,
            m.backing.usage().0,
            pool_id(m.backing.pool()),
            0,
            0,
            w,
            h,
        ],
    )
}
impl Objects {
    pub fn get_level_desc(&self, id: ObjectId, level: usize, out: &mut [u8]) -> Result<()> {
        match &self.entry(id)?.object {
            Object::Texture(t) => level_desc(
                out,
                self.device(self.owning_device(id)?)?.version(),
                t,
                level,
            ),
            Object::Mono(m) if level == 0 && id.interface == Interface::Texture9 => {
                mono_desc(out, m)
            }
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn get_desc(&self, id: ObjectId, out: &mut [u8]) -> Result<()> {
        match &self.entry(id)?.object {
            Object::Surface(s) => image_desc(
                out,
                self.device(self.owning_device(id)?)?.version(),
                s,
                None,
            ),
            Object::Volume(_) => {
                let (t, level) = self.volume(id)?;
                level_desc(
                    out,
                    self.device(self.owning_device(id)?)?.version(),
                    t,
                    level,
                )
            }
            Object::Mono(m) if id.interface == Interface::Surface9 => mono_desc(out, m),
            Object::Buffer(b) => {
                let (format, kind) = match b.kind() {
                    BufferKind::Vertex => (100, 6),
                    BufferKind::Index16 => (101, 7),
                    BufferKind::Index32 => (102, 7),
                };
                let size = u32::try_from(b.len()).map_err(|_| Error::INVALID_CALL)?;
                let fields = [format, kind, b.usage().0, pool_id(b.pool()), size, b.fvf()];
                write(out, &fields[..if kind == 6 { 6 } else { 5 }])
            }
            _ => Err(Error::INVALID_CALL),
        }
    }
}
