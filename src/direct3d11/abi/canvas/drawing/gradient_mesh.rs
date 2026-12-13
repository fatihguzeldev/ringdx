//! Guest gradient mesh records contain 32 coordinates, 16 color components
//! and 4 edge enums, all 32-bit even when guest pointers are 64-bit.
use super::*;
use d2::gradient_mesh::{Edge, GradientMesh, MAX_PATCHES, Patch};

const BYTES: usize = 52 * 4;

fn read(host: &impl Host, address: u64, count: u32) -> Result<Vec<Patch>> {
    let count = count as usize;
    if count == 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    if count > MAX_PATCHES {
        return Err(Error::OUT_OF_MEMORY);
    }
    let data = memory::read_vec(host, address, count * BYTES)?;
    let mut patches = Vec::new();
    patches
        .try_reserve_exact(count)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for bytes in data.chunks_exact(BYTES) {
        let f = |i| f32::from_bits(memory::at_u32(bytes, 4 * i));
        let mut edges = [Edge::Aliased; 4];
        for (i, edge) in edges.iter_mut().enumerate() {
            *edge = match memory::at_u32(bytes, 192 + 4 * i) {
                0 => Edge::Aliased,
                1 => Edge::Antialiased,
                2 => Edge::AliasedInflated,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
        }
        patches.push(Patch {
            points: std::array::from_fn(|y| {
                std::array::from_fn(|x| {
                    let i = 8 * y + 2 * x;
                    [f(i), f(i + 1)]
                })
            }),
            colors: std::array::from_fn(|i| std::array::from_fn(|k| f(32 + 4 * i + k))),
            edges,
        });
    }
    Ok(patches)
}

pub(super) fn call(
    host: &mut impl Host,
    mesh: &GradientMesh,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    match slot {
        4 => Ok(mesh.patch_count().into()),
        5 => {
            let patches = mesh.patches(a.u32(0), a.u32(2))?;
            if patches.is_empty() {
                return Ok(0);
            }
            let len = patches.len() * BYTES;
            memory::validate_output(host, a[1], len)?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(len)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for p in patches {
                for value in p
                    .points
                    .iter()
                    .flatten()
                    .flatten()
                    .chain(p.colors.iter().flatten())
                {
                    bytes.extend(value.to_le_bytes());
                }
                for edge in p.edges {
                    bytes.extend((edge as u32).to_le_bytes());
                }
            }
            memory::bytes(host, a[1], &bytes)
        }
        _ => Err(NOT_IMPLEMENTED),
    }
}

impl Process {
    pub(super) fn context_gradient_mesh(
        &mut self,
        host: &mut impl Host,
        target: &mut Target,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if slot == 97 {
            memory::validate_output(host, a[2], memory::pointer_bytes(host))?;
            let patches = read(host, a[0], a.u32(1))?;
            let mesh = target.context.device().create_gradient_mesh(&patches)?;
            return self.canvas_output(
                host,
                a[2],
                Canvas::GradientMesh {
                    factory: target.device.factory()?.clone(),
                    mesh,
                },
            );
        }
        let object = self.canvas_value(host, a[0], I::D2dGradientMesh)?;
        let Canvas::GradientMesh { mesh, .. } = object.as_ref() else {
            return Err(NO_INTERFACE);
        };
        match slot {
            101 => {
                let bounds = target.context.gradient_mesh_world_bounds(mesh)?;
                memory::bytes(host, a[1], bounds.map(f32::to_le_bytes).as_flattened())
            }
            103 => {
                target.context.draw_gradient_mesh(mesh);
                Ok(0)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
