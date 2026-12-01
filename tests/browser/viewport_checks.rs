#[wasm_bindgen]
impl Probe {
    pub async fn verify_background_depth(&mut self) -> Result<(), JsValue> {
        let dd = self.target.creator();
        let color = dd
            .create_surface(dd::SurfaceDesc::render_target(4, 3, PixelFormat::Argb8888))
            .map_err(js)?;
        let depth = dd
            .create_surface(dd::SurfaceDesc::depth(4, 3, PixelFormat::Z24S8))
            .map_err(js)?;
        let field = dd
            .create_surface(dd::SurfaceDesc::depth(4, 3, PixelFormat::Z24S8))
            .map_err(js)?;
        color.attach_depth(&depth).map_err(js)?;
        let dst = depth.backing_image().map_err(js)?;
        let src = field.backing_image().map_err(js)?;
        dst.try_write(|b| {
            for p in b.chunks_exact_mut(4) {
                p.copy_from_slice(&0x11_11_11_7au32.to_le_bytes());
            }
        })
        .map_err(js)?;
        src.try_write(|b| {
            for (i, p) in b.chunks_exact_mut(4).enumerate() {
                p.copy_from_slice(&(0x42_00_00_eeu32 + ((i as u32) << 8)).to_le_bytes());
            }
        })
        .map_err(js)?;
        let mut d = d3d::Device::new(d3d::Version::V3, color).map_err(js)?;
        let vp = d3d::ViewportObject::new(d3d::Viewport::full(4, 3)).map_err(js)?;
        d.add_viewport(&vp).map_err(js)?;
        d.set_background_depth2(&vp, Some(&field)).map_err(js)?;
        d.clear_viewport(
            &mut self.renderer,
            &vp,
            &[Rect {
                left: 1,
                top: 1,
                right: 3,
                bottom: 2,
            }],
            false,
            true,
        )
        .map_err(js)?;
        self.renderer.readback(&dst).await.map_err(js)?;
        let matches = dst
            .try_read(|b| {
                b.chunks_exact(4).enumerate().all(|(i, p)| {
                    let expected = if i == 5 || i == 6 {
                        0x42_00_00_7au32 + ((i as u32) << 8)
                    } else {
                        0x11_11_11_7a
                    };
                    p == expected.to_le_bytes()
                })
            })
            .map_err(js)?;
        if !matches {
            return Err(js(
                "viewport depth field changed exterior pixels, stencil, or source coordinates",
            ));
        }
        Ok(())
    }
}
