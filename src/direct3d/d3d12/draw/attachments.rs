use super::*;

impl CommandList {
    pub fn set_render_targets(&mut self, colors: &[Texture], depth: Option<&Texture>) {
        self.record((|| {
            if self.kind() != QueueType::Direct || colors.len() > modern::COLOR_TARGET_SLOTS {
                return Err(Error::INVALID_ARGUMENT);
            }
            let mut shape = None;
            for (slot, image) in colors.iter().chain(depth).enumerate() {
                let required = if slot == colors.len() { 2 } else { 1 };
                let dims = (image.extent(), image.sample_count());
                if image.flags() & required == 0
                    || !self.device().same_device(image.dxgi_device())
                    || shape.replace(dims).is_some_and(|prev| prev != dims)
                    || colors[..slot]
                        .iter()
                        .any(|c| c.color.image.id() == image.color.image.id())
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            Ok(Command::Graphics(Binding::Attachments(
                colors.iter().map(|v| v.color.clone()).collect(),
                depth.map(|v| v.color.clone()),
            )))
        })());
    }

    pub fn set_blend_factor(&mut self, factor: [f32; 4]) {
        self.record(if self.graphics() {
            Ok(Command::Graphics(Binding::Blend(factor)))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }

    pub fn set_stencil_reference(&mut self, reference: u32) {
        self.record(if self.graphics() {
            Ok(Command::Graphics(Binding::Stencil(reference as u8)))
        } else {
            Err(Error::INVALID_ARGUMENT)
        });
    }
}
