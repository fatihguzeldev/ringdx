//! Device2 streams align each tag/payload pair to a guest word, but only
//! pointer-bearing payloads require padding between their tag and value.
//! Project into the original descriptor layouts so both entry points share
//! root resolution, shader linking, pipeline validation and COM publication.
use super::*;
use memory::at_u32 as word;

const VS: usize = 1;
const CS: usize = 6;
const AS: usize = 24;
const MS: usize = 25;
const SERIALIZED_ROOT: usize = 29;
pub(super) const TAGS: usize = 30;

// (payload alignment, size) per D3D12_PIPELINE_STATE_SUBOBJECT_TYPE.
pub(super) fn shape(tag: usize, width: usize) -> Result<(usize, usize)> {
    Ok(match tag {
        0 => (width, width),
        1..=6 | 12 | 19 | 24 | 25 | SERIALIZED_ROOT => (width, 2 * width),
        7 => (width, 3 * width + 8),
        8 => (4, 328),
        9 | 13 | 14 | 16 | 18 | 20 => (4, 4),
        10 | 27 => (4, 44),
        11 => (4, 52),
        15 => (4, 36),
        17 => (4, 8),
        21 => (4, 56),
        22 => (width, 3 * width),
        26 => (4, 60),
        28 => (4, 40),
        30 => return Err(Error::UNSUPPORTED), // PSDB requires native files.
        _ => return Err(Error::INVALID_ARGUMENT),
    })
}

#[derive(Default)]
pub(super) struct Stream<'a>(pub(super) [Option<&'a [u8]>; TAGS]);

impl<'a> Stream<'a> {
    fn parse(mut bytes: &'a [u8], width: usize) -> Result<Self> {
        let mut stream = Self::default();
        let mut seen = 0u32;
        while !bytes.is_empty() {
            let header = bytes.get(..4).ok_or(Error::INVALID_ARGUMENT)?;
            let tag = word(header, 0) as usize;
            let (start, size) = shape(tag, width)?;
            // Different ABI revisions of a state are still one subobject.
            let key = match tag {
                SERIALIZED_ROOT => 0,
                21 | 26 => 11,
                27 | 28 => 10,
                _ => tag,
            };
            if seen & (1 << key) != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            seen |= 1 << key;
            let end = start + size;
            stream.0[tag] = Some(bytes.get(start..end).ok_or(Error::INVALID_ARGUMENT)?);
            bytes = bytes
                .get(end.next_multiple_of(width)..)
                .ok_or(Error::INVALID_ARGUMENT)?;
        }
        Ok(stream)
    }

    fn program(&self, host: &impl Host) -> Result<usize> {
        let width = memory::pointer_bytes(host);
        let mut present = [false; TAGS];
        for tag in (VS..=CS).chain([AS, MS]) {
            if let Some(shader) = self.0[tag] {
                let pointer = memory::at_pointer(host, shader, 0);
                let length = memory::at_pointer(host, shader, width);
                if (pointer == 0) != (length == 0) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                present[tag] = pointer != 0;
            }
        }
        if present[AS] && !present[MS] {
            return Err(Error::INVALID_ARGUMENT);
        }
        match [VS, CS, MS].map(|tag| present[tag]) {
            [true, false, false] => Ok(VS),
            [false, true, false] => Ok(CS),
            [false, false, true] => {
                // Mesh shaders replace the input assembler, all traditional
                // pre-raster stages and stream output. Validate the shape
                // before following any nested guest bytecode pointers.
                if present[3..=5].contains(&true)
                    || self.0[7].is_some_and(|so| word(so, width) != 0 || word(so, 3 * width) != 0)
                    || self.0[12].is_some_and(|ia| word(ia, width) != 0)
                    || self.0[13].is_some_and(|cut| word(cut, 0) != 0)
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Ok(MS)
            }
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    fn copy(&self, tag: usize, dst: &mut [u8], at: usize) {
        if let Some(src) = self.0[tag] {
            dst[at..at + src.len()].copy_from_slice(src);
        }
    }

    pub(super) fn graphics(&self, width: usize) -> Result<Vec<u8>> {
        let layout = graphics::Layout::new(width);
        let mut desc = vec![0; layout.len];
        let put = |dst: &mut [u8], at: usize, value: u32| {
            dst[at..at + 4].copy_from_slice(&value.to_le_bytes())
        };
        let strip = layout.strip_cut;
        let depth = layout.depth;
        let raster = layout.raster;
        // Absent blend state enables all four channels, blending disabled.
        for target in 0..8 {
            desc[layout.blend + 8 + 40 * target + 36] = 15;
        }
        put(&mut desc, raster - 4, u32::MAX);
        put(&mut desc, raster, 3); // solid
        put(&mut desc, raster + 4, 3); // cull back
        put(&mut desc, raster + 24, 1); // depth clip
        put(&mut desc, strip + 4, 3); // triangles
        put(&mut desc, strip + 48, 1); // one sample
        if self.0[16].is_some_and(|f| word(f, 0) != 0) {
            put(&mut desc, depth, 1);
            put(&mut desc, depth + 4, 1);
            put(&mut desc, depth + 8, 2); // less
        }
        self.copy(0, &mut desc, 0);
        for tag in VS..CS {
            self.copy(tag, &mut desc, (2 * tag - 1) * width);
        }
        for (tag, at) in [
            (7, 11 * width),
            (8, layout.blend),
            (9, raster - 4),
            (10, raster),
            (11, depth),
            (12, layout.layout),
            (13, strip),
            (14, strip + 4),
            (16, strip + 44),
            (17, strip + 48),
            (18, strip + 56),
            (19, layout.cache),
            (20, layout.cache + 2 * width),
        ] {
            self.copy(tag, &mut desc, at);
        }
        if let Some(formats) = self.0[15] {
            // D3D12_RT_FORMAT_ARRAY places the count after its fixed array.
            desc[strip + 12..strip + 44].copy_from_slice(&formats[..32]);
            put(&mut desc, strip + 8, word(formats, 32));
        }
        if let Some(state) = self.0[21] {
            if word(state, 52) != 0 {
                return Err(Error::UNSUPPORTED);
            }
            desc[depth..depth + 52].copy_from_slice(&state[..52]);
        }
        if let Some(state) = self.0[26] {
            // DESC2 puts each stencil mask pair after its face operations.
            // The current pipeline has one shared pair and no depth bounds.
            if word(state, 56) != 0 || word(state, 12) != 0 && state[32..34] != state[52..54] {
                return Err(Error::UNSUPPORTED);
            }
            let out = &mut desc[depth..depth + 52];
            out[..16].copy_from_slice(&state[..16]);
            out[16..18].copy_from_slice(&state[32..34]);
            out[20..36].copy_from_slice(&state[16..32]);
            out[36..52].copy_from_slice(&state[36..52]);
        }
        if let Some(state) = self.0[27].or(self.0[28]) {
            let bias = f32::from_bits(word(state, 12));
            if !bias.is_finite() {
                return Err(Error::INVALID_ARGUMENT);
            }
            if f64::from(bias as i32) != f64::from(bias) {
                return Err(Error::UNSUPPORTED);
            }
            let out = &mut desc[raster..raster + 44];
            if self.0[28].is_some() {
                // DESC2 replaces the two BOOLs with a single line mode.
                let line = word(state, 28);
                match line {
                    0..=2 => {}
                    3 => return Err(Error::UNSUPPORTED), // quadrilateral narrow
                    _ => return Err(Error::INVALID_ARGUMENT),
                }
                out[..28].copy_from_slice(&state[..28]);
                put(out, 28, (line == 2) as u32);
                put(out, 32, (line == 1) as u32);
                out[36..].copy_from_slice(&state[32..]);
            } else {
                out.copy_from_slice(state);
            }
            put(out, 12, bias as i32 as u32);
        }
        if self.0[22].is_some_and(|d| word(d, 0) != 0 || word(d, 2 * width) != 0) {
            return Err(Error::UNSUPPORTED);
        }
        Ok(desc)
    }
}

impl Process {
    pub(super) fn pipeline_stream12(
        &mut self,
        h: &mut impl Host,
        device: api::Device,
        a: Arguments<'_>,
    ) -> Result<u64> {
        device.check_live()?;
        let width = memory::pointer_bytes(h);
        let desc = memory::read_vec(h, a[0], 2 * width)?;
        let len = memory::at_pointer(h, &desc, 0);
        let base = memory::at_pointer(h, &desc, width);
        // One instance per tag, at most one guest word of padding at each end.
        if len == 0 || len > (TAGS * (328 + 2 * width)) as u64 || !base.is_multiple_of(width as u64)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let raw = memory::read_vec(h, base, len as usize)?;
        let stream = Stream::parse(&raw, width)?;
        let serialized = stream.0[SERIALIZED_ROOT];
        match stream.program(h)? {
            VS => self.graphics_descriptor12(h, device, a, &stream.graphics(width)?, serialized),
            CS => {
                let mut desc = [0; 7 * 8];
                for (tag, index) in [(0, 0), (CS, 1), (18, 3), (19, 4), (20, 6)] {
                    stream.copy(tag, &mut desc, index * width);
                }
                self.compute_descriptor12(h, device, a, &desc, serialized)
            }
            MS => {
                let output = graphics::Layout::new(width).output(h, &stream.graphics(width)?)?;
                let shader = |tag: usize| {
                    let Some(raw) = stream.0[tag] else {
                        return Ok(Vec::new());
                    };
                    let length = memory::at_pointer(h, raw, width);
                    if length == 0 {
                        return Ok(Vec::new());
                    }
                    pipeline::bytecode(h, memory::at_pointer(h, raw, 0), length)
                };
                let ms = shader(MS)?;
                let amplification = shader(AS)?;
                let pixel = shader(2)?;
                let ptr = stream.0[0].map_or(0, |data| memory::at_pointer(h, data, 0));
                let root = self.pipeline_root12(h, &device, ptr, serialized, &ms)?;
                let pipeline = self.explicit.cache.link(
                    h,
                    &device,
                    root,
                    cache::Source::Mesh {
                        stages: crate::shaders::dxbc::MeshInputs::Stream {
                            amplification: &amplification,
                            mesh: &ms,
                            pixel: &pixel,
                        },
                        output,
                    },
                    stream.0[19],
                )?;
                self.publish12(
                    h,
                    a[1],
                    a[2],
                    Object::Pipeline(Child::new(device, pipeline)),
                )
            }
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

#[test]
fn newer_subobjects_project_only_lossless_states() {
    let bytes = |words: &[u32]| {
        words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect::<Vec<_>>()
    };
    for width in [4, 8] {
        let layout = graphics::Layout::new(width);
        let mut ds = [1, 1, 2, 1, 2, 3, 4, 5, 0x12ab, 6, 7, 8, 1, 0x12ab, 0];
        let mut rs = [3, 3, 0, (-5f32).to_bits(), 0, 0, 1, 2, 4, 1];
        let project = |ds: &[u32], rs: &[u32]| {
            let (ds, rs) = (bytes(ds), bytes(rs));
            let mut stream = Stream::default();
            stream.0[26] = Some(&ds);
            stream.0[28] = Some(&rs);
            stream.graphics(width)
        };
        let desc = project(&ds, &rs).unwrap();
        assert_eq!(
            &desc[layout.depth..layout.depth + 52],
            bytes(&[1, 1, 2, 1, 0x12ab, 2, 3, 4, 5, 6, 7, 8, 1])
        );
        assert_eq!(
            &desc[layout.raster..layout.raster + 44],
            bytes(&[3, 3, 0, -5i32 as u32, 0, 0, 1, 1, 0, 4, 1])
        );
        for (bias, error) in [
            (f32::NAN, Error::INVALID_ARGUMENT),
            (0.5, Error::UNSUPPORTED),
            (2147483648., Error::UNSUPPORTED),
        ] {
            rs[3] = bias.to_bits();
            assert_eq!(project(&ds, &rs), Err(error));
        }
        rs[3] = 0;
        rs[7] = 3;
        assert_eq!(project(&ds, &rs), Err(Error::UNSUPPORTED));
        rs[7] = 1;
        ds[14] = 1;
        assert_eq!(project(&ds, &rs), Err(Error::UNSUPPORTED));
        ds[14] = 0;
        ds[13] = 0;
        assert_eq!(project(&ds, &rs), Err(Error::UNSUPPORTED));
    }
}
