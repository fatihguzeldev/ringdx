//! Cache version 2. Serialize effective state in little-endian order. The
//! enum tags are part of this version; bump it if their numbering changes.
//! Never persist ABI pointers, uninitialized padding or guest object IDs.
use super::*;
use crate::graphics::modern::{VertexFormat, dxgi_format, vertex_format_for_dxgi};
use crate::shaders::dxbc;

pub(super) const MAGIC: &[u8; 8] = b"RDXPSO\0\x02";
pub(super) const ADAPTER_NOT_FOUND: Error = Error(0x887e0001);
pub(super) const VERSION_MISMATCH: Error = Error(0x887e0002);

pub(in crate::direct3d11::abi::d3d12) enum Source<'a> {
    Compute(&'a [u8]),
    Graphics {
        shaders: api::ShaderSet<'a>,
        topology: u32,
        elements: &'a [api::Element],
        output: api::OutputState,
    },
    Mesh {
        amplification: &'a [u8],
        mesh: &'a [u8],
        pixel: &'a [u8],
        output: api::OutputState,
    },
}

struct Key(Vec<u8>);

impl Key {
    fn words(&mut self, words: &[u32]) {
        self.0
            .extend(words.iter().flat_map(|word| word.to_le_bytes()));
    }
    fn bytes(&mut self, b: &[u8]) {
        self.words(&[b.len() as u32]);
        self.0.extend_from_slice(b);
    }
    fn stage(&mut self, device: &api::Device, root: &Signature, code: &[u8]) -> Result<()> {
        if !code.is_empty()
            && dxbc::root_signature(code)
                .map_err(api::Error::from)?
                .is_some()
            && Signature::parse(device, code)?.as_ref() != root
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.bytes(code);
        Ok(())
    }
    fn layout(&mut self, elements: &[api::Element]) -> Result<()> {
        self.words(&[elements.len() as u32]);
        for e in elements {
            let format = match e.format {
                VertexFormat::Packed(p) => p as u32,
                other => (1..=43)
                    .find(|&v| vertex_format_for_dxgi(v) == Some(other))
                    .ok_or(Error::INVALID_ARGUMENT)?,
            };
            self.bytes(e.semantic.to_ascii_uppercase().as_bytes());
            self.words(&[
                e.index,
                e.slot,
                e.offset,
                format,
                e.instance_step.is_some() as u32,
                e.instance_step.unwrap_or_default(),
            ]);
        }
        Ok(())
    }
    fn output(&mut self, state: &api::OutputState) -> Result<()> {
        let format = |f| dxgi_format(f).ok_or(Error::INVALID_ARGUMENT);
        let float = |v: f32| if v == 0. { 0 } else { v.to_bits() };
        let r = &state.raster;
        self.words(&[
            state.strip_cut.map_or(0, |i| i as u32 + 1),
            state.sampling.count,
            state.sampling.pattern as u32,
            state.lines as u32,
            state.alpha_to_coverage as u32,
            state.depth_clip as u32,
            state.front_ccw as u32,
            float(state.bias_clamp),
            float(state.bias_slope),
            state.depth.map(format).transpose()?.unwrap_or_default(),
            r.sample_mask,
            r.depth_bias as u32,
            r.cull as u32,
            r.fill as u32,
            r.conservative as u32,
            r.depth_test as u32,
            r.depth_write as u32,
            r.forced_sample_count,
            r.logic_op.map_or(0, |v| v as u32 + 1),
        ]);
        for stencil in [r.stencil, r.ccw_stencil] {
            if let Some(s) = stencil {
                self.words(&[
                    1,
                    s.test as u32,
                    s.fail as u32,
                    s.depth_fail as u32,
                    s.pass as u32,
                    s.read_mask as u32,
                    s.write_mask as u32,
                ]);
            } else {
                self.words(&[0]);
            }
        }
        self.words(&[state.formats.len() as u32]);
        for &value in &state.formats {
            self.words(&[format(value)?]);
        }
        for out in &state.outputs {
            self.words(&[out.write_mask as u32, out.blend.is_some() as u32]);
            if let Some(channels) = out.blend {
                for b in channels {
                    self.words(&[b.source as u32, b.destination as u32, b.op as u32]);
                }
            }
        }
        Ok(())
    }
}

impl Source<'_> {
    pub(super) fn record(
        &self,
        device: &api::Device,
        root: &Signature,
        backend: [u8; 16],
    ) -> Result<ShaderCacheRecord> {
        let mut key = Key(Vec::from(MAGIC));
        key.0
            .extend(device.dxgi_device().adapter().desc().luid.to_le_bytes());
        key.0.extend(backend);
        key.0.extend(device.sdk().to_le_bytes());
        root.cache_layout(&mut key.0);
        match self {
            Self::Compute(code) => {
                key.words(&[1]);
                key.stage(device, root, code)?;
            }
            Self::Graphics {
                shaders: s,
                topology,
                elements,
                output,
            } => {
                key.words(&[2, *topology]);
                for stage in [s.vertex, s.pixel, s.geometry, s.hull, s.domain] {
                    key.stage(device, root, stage)?;
                }
                key.layout(elements)?;
                key.output(output)?;
                key.words(&[s.outputs.len() as u32]);
                for (stream, e) in s.outputs {
                    key.words(&[
                        *stream as u32,
                        e.semantic.is_some() as u32,
                        e.semantic_index,
                        e.first_component as u32,
                        e.components as u32,
                        e.output_slot as u32,
                    ]);
                    key.bytes(
                        e.semantic
                            .unwrap_or_default()
                            .to_ascii_uppercase()
                            .as_bytes(),
                    );
                }
                key.words(&[
                    s.rasterized.map_or(0, |v| u32::from(v) + 1),
                    s.strides.len() as u32,
                ]);
                key.words(s.strides);
            }
            Self::Mesh {
                amplification,
                mesh,
                pixel,
                output,
            } => {
                key.words(&[3]);
                for code in [amplification, mesh, pixel] {
                    key.stage(device, root, code)?;
                }
                key.output(output)?;
            }
        }
        // The index only locates candidates. A hit always requires exact
        // equality of the complete validated source and descriptor bytes.
        let index = key.0.iter().fold(0xcbf29ce484222325u64, |hash, &b| {
            (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
        Ok(ShaderCacheRecord {
            index,
            bytes: Rc::new(key.0),
        })
    }
    pub(super) fn compile(self, device: &api::Device, root: Rc<Signature>) -> Result<Rc<Pipeline>> {
        Ok(match self {
            Self::Compute(code) => Pipeline::new(device, root, code)?,
            Self::Graphics {
                shaders,
                topology,
                elements,
                output,
            } => Pipeline::link_graphics(
                device,
                root,
                shaders,
                graphics::topology(topology)?,
                elements,
                output,
            )?,
            Self::Mesh {
                amplification,
                mesh,
                pixel,
                output,
            } => Pipeline::link_mesh(device, root, amplification, mesh, pixel, output)?,
        })
    }
}

pub(super) fn validate_blob(
    h: &impl Host,
    cached: &[u8],
    record: &ShaderCacheRecord,
) -> Result<()> {
    let len = memory::at_pointer(h, cached, memory::pointer_bytes(h));
    if len == 0 {
        return Ok(());
    }
    let p = memory::at_pointer(h, cached, 0);
    if len < 36 || memory::read::<8>(h, p)? != *MAGIC {
        return Err(VERSION_MISMATCH);
    }
    let header = memory::read::<36>(h, p)?;
    if header[8..16] != record.bytes[8..16] {
        return Err(ADAPTER_NOT_FOUND);
    }
    if header[16..] != record.bytes[16..36] {
        return Err(VERSION_MISMATCH);
    }
    if len != record.bytes.len() as u64
        || memory::read_vec(h, p, record.bytes.len())? != *record.bytes
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(())
}
