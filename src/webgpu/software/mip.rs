use super::{kernel, uniform};
use crate::{
    graphics::{Image, modern::Predicate},
    webgpu::{Renderer, Result},
};

impl Renderer {
    pub(in crate::webgpu) fn generate_software_mip(
        &mut self,
        source: &Image,
        adjacent: Option<(&Image, f32)>,
        dest: &Image,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let (other, weight) = adjacent.unwrap_or((source, 0.0));
        let source = self.gpu(source)?;
        let other = self.gpu(other)?;
        let target = self.software_native_color(dest)?;
        self.flush()?;
        let pipeline = self
            .software
            .mip
            .get_or_insert_with(|| {
                let shader = concat!(include_str!("../mip/filter.wgsl"), include_str!("mip.wgsl"),)
                    .replace("SCALAR", "f32");
                kernel(
                    &self.device,
                    "Direct3D packed mip generation",
                    &shader,
                    "generate",
                )
            })
            .clone();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if predicate.is_some() {
            target.read(&mut self.software.native, &self.device, &mut encoder);
        }
        for slab in target.packed.slabs() {
            let groups = [dest.width().div_ceil(8), slab.rows.div_ceil(8)];
            let guarded = self.guard_software_dispatch(predicate, groups)?;
            let constants = uniform(
                &self.device,
                &[
                    dest.width(),
                    dest.height(),
                    weight.to_bits(),
                    0,
                    slab.first_row,
                    slab.rows,
                    0,
                    0,
                ],
            );
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Direct3D packed mip generation resources"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&source.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&other.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: constants.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: slab.words.as_entire_binding(),
                    },
                ],
            });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            if let Some(arguments) = &guarded {
                pass.dispatch_workgroups_indirect(arguments, 0);
            } else {
                pass.dispatch_workgroups(groups[0], groups[1], 1);
            }
        }
        target.write(&mut self.software.native, &self.device, &mut encoder);
        self.queue.submit([encoder.finish()]);
        self.mark(dest);
        Ok(())
    }
}
