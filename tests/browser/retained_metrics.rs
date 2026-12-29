use super::{JsValue, Renderer, VolumeWorkload, d3d, js, wasm_bindgen};
use d3d::retained as rm;

fn triangles(f: &rm::Factory, count: usize) -> rm::Result<rm::Mesh> {
    let m = f.create_mesh_builder()?;
    m.add_vertices(&[[-1., -1., 2.], [0., 1., 2.], [1., -1., 2.]].repeat(count))?;
    for i in 0..count {
        m.add_face(
            &[0, 1, 2].map(|v| rm::Corner::new(3 * i + v)),
            rm::Appearance::default(),
        )?;
    }
    Ok(m)
}

// One timestamp pair brackets CPU recording and flush. Completion is measured
// separately. No texture or geometry is mapped to compute the counters.
struct Batch<'a> {
    gpu: &'a mut Renderer,
    view: rm::Viewport,
    root: rm::Frame,
    clock: &'a js_sys::Function,
    rows: Vec<f64>,
}
impl Batch<'_> {
    fn now(&self) -> Result<f64, JsValue> {
        self.clock
            .call0(&JsValue::UNDEFINED)?
            .as_f64()
            .ok_or_else(|| js("clock"))
    }
    async fn measure(
        &mut self,
        series: u32,
        n: usize,
        change: impl Fn(usize) -> rm::Result<()>,
    ) -> Result<(), JsValue> {
        for i in 0..n {
            let before = self.gpu.statistics();
            let start = self.now()?;
            change(i).map_err(js)?;
            let stats = self.view.render(self.gpu, &self.root).map_err(js)?;
            self.gpu.flush().map_err(js)?;
            let submitted = self.now()?;
            self.gpu.wait().await.map_err(js)?;
            let done = self.now()?;
            let after = self.gpu.statistics();
            let uploaded = after.geometry_bytes_uploaded - before.geometry_bytes_uploaded;
            let textures = after.texture_bytes_uploaded - before.texture_bytes_uploaded;
            if after.readbacks != before.readbacks
                || stats.triangles == 0
                || ((series == 0 || series == 4)
                    && (uploaded != 0 || textures != 0 || stats.prepared_bytes != 0))
            {
                return Err(js(format!(
                    "retained series {series} frame {i}: {stats:?}, uploads {uploaded}/{textures}"
                )));
            }
            self.rows.extend([
                series as f64,
                submitted - start,
                done - start,
                stats.visited as f64,
                stats.transformed as f64,
                stats.draws as f64,
                stats.triangles as f64,
                stats.prepared_bytes as f64,
                stats.reused as f64,
                uploaded as f64,
                textures as f64,
                (after.draws - before.draws) as f64,
                (after.geometry_patch_bytes_staged - before.geometry_patch_bytes_staged) as f64,
            ]);
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl VolumeWorkload {
    pub async fn retained_metrics(
        &mut self,
        size: usize,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        let f = rm::Direct3DRMCreate()
            .map_err(js)?
            .query_interface(rm::Class::Factory.iids()[2])
            .map_err(js)?;
        // Keep overdraw cheap so that a 50,000-face detail change measures
        // command preparation and transfers instead of fullscreen fill rate.
        let device = f.create_device(8, 8).map_err(js)?;
        let camera = f.create_frame(None).map_err(js)?;
        let view = f
            .create_viewport(&device, &camera, d3d::Viewport::full(8, 8))
            .map_err(js)?;
        let root = f.create_frame(None).map_err(js)?;
        let mut batch = Batch {
            gpu: &mut self.renderer,
            view,
            root: root.clone(),
            clock,
            rows: Vec::new(),
        };
        match size {
            1000 | 10000 => {
                let mesh = triangles(&f, 1).map_err(js)?;
                for _ in 0..size {
                    f.create_frame(Some(&root))
                        .map_err(js)?
                        .add_visual(rm::Visual::Mesh(mesh.clone()))
                        .map_err(js)?;
                }
                let children = root.children();
                batch.measure(255, 1, |_| Ok(())).await?;
                for percent in [0, 1, 100] {
                    let changed = size * percent / 100;
                    batch
                        .measure(percent as u32, 30, |n| {
                            for child in &children[..changed] {
                                child.set_position([0., 0., 1. + (n % 2) as f32])?;
                            }
                            Ok(())
                        })
                        .await?;
                }
            }
            50000 => {
                let base = triangles(&f, 49999).map_err(js)?;
                let mesh = f.create_progressive_mesh().map_err(js)?;
                let header = rm::ProgressiveHeader {
                    base_bytes: (base.vertex_count() * 12) as u32,
                    total_bytes: (base.vertex_count() * 12 + 24) as u32,
                    vertices: (base.vertex_count() + 1) as u32,
                    faces: 50000,
                    bounds: rm::Bounds {
                        min: [-2.; 3],
                        max: [2.; 3],
                    },
                };
                let generation = mesh.begin_load(header, || {}).map_err(js)?;
                mesh.commit_base(generation, &base).map_err(js)?;
                mesh.complete(
                    generation,
                    vec![rm::VertexSplit {
                        from: 1,
                        position: [1., 1., 2.],
                        redirect: vec![0],
                        added: vec![(
                            [0, 1, base.vertex_count()].map(rm::Corner::new),
                            rm::Appearance::default(),
                        )],
                    }],
                )
                .map_err(js)?;
                root.add_visual(rm::Visual::Progressive(mesh.clone()))
                    .map_err(js)?;
                batch.measure(255, 1, |_| mesh.set_detail(0.)).await?;
                batch
                    .measure(2, 1000, |n| mesh.set_detail(((n + 1) % 2) as f32))
                    .await?;
                batch.measure(0, 30, |_| Ok(())).await?;
            }
            100000 => {
                let mesh = triangles(&f, 33333).map_err(js)?;
                mesh.add_vertices(&[[0., 0., 2.]]).map_err(js)?;
                let clip = f.create_clipped_visual(&mesh).map_err(js)?;
                for p in [[0., 1., 0., 2.], [1., 0., 0., 2.], [0., 0., 1., 0.]] {
                    clip.add_plane(p).map_err(js)?;
                }
                root.add_visual(rm::Visual::Clipped(clip)).map_err(js)?;
                let points = mesh.vertices()[..1000].to_vec();
                let material = f.create_material(Default::default()).map_err(js)?;
                root.set_appearance(
                    rm::Appearance {
                        material: Some(material.clone()),
                        texture: None,
                    },
                    true,
                )
                .map_err(js)?;
                batch.measure(255, 1, |_| Ok(())).await?;
                batch
                    .measure(3, 30, |n| {
                        let mut changed = points.clone();
                        for p in &mut changed {
                            p[2] = 3. - (n % 2) as f32;
                        }
                        mesh.set_vertices(0, &changed)
                    })
                    .await?;
                let a = f.create_animation(None).map_err(js)?;
                for i in 0..10000 {
                    a.add_key(i as f32, rm::KeyValue::Position([0.; 3]))
                        .map_err(js)?;
                }
                if a.keys().len() != 10000 {
                    return Err(js("retained key count"));
                }
                batch
                    .measure(4, 30, |n| {
                        let mut v = material.material();
                        v.diffuse[0] = (n % 2) as f32;
                        material.set_material(v)
                    })
                    .await?;
                batch.measure(0, 30, |_| Ok(())).await?;
            }
            _ => return Err(js("retained workload size")),
        }
        Ok(batch.rows)
    }
}
