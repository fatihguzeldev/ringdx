//! CPU microbenchmarks. Prepared packet bytes do not measure WebGPU transfers.
use ringdx::direct3d::{Viewport as Rect, retained::*};
use ringdx::graphics::{Clear, Draw, RenderError, Renderer};
use std::time::Instant;
struct Sink;
impl Renderer for Sink {
    fn draw(&mut self, d: Draw<'_>) -> std::result::Result<(), RenderError> {
        std::hint::black_box(d);
        Ok(())
    }
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
}
fn batch(
    name: &str,
    iterations: usize,
    mut sample: impl FnMut(usize) -> Result<RenderStats>,
) -> Result<()> {
    let mut times = vec![];
    let mut samples = vec![];
    const WARM: usize = 120;
    for n in 0..iterations + WARM {
        let start = Instant::now();
        let s = sample(n)?;
        let ns = start.elapsed().as_nanos();
        if n >= WARM {
            times.push(ns);
            samples.push(s)
        }
    }
    for (i, (elapsed, s)) in times.iter().zip(samples.iter()).enumerate() {
        println!(
            "RM,{name},{i},{elapsed},{},{},{},{},{}",
            s.visited, s.transformed, s.prepared_bytes, s.draws, s.triangles
        );
    }
    times.sort_unstable();
    let percentile = |n: usize| times[(iterations * n).div_ceil(100) - 1];
    println!(
        "RMsummary,{name},{},{},{}",
        percentile(50),
        percentile(95),
        percentile(99)
    );
    Ok(())
}
const TRI: [Vec3; 3] = [[-1., -1., 2.], [0., 1., 2.], [1., -1., 2.]];
fn triangles(f: &Factory, count: usize) -> Result<Mesh> {
    let m = f.create_mesh_builder()?;
    m.add_vertices(&TRI.repeat(count))?;
    for i in 0..count {
        m.add_face(
            &[0, 1, 2].map(|v| Corner::new(i * 3 + v)),
            Appearance::default(),
        )?;
    }
    Ok(m)
}
#[test]
#[ignore = "explicit CPU measurement, run with --ignored --nocapture"]
fn retained_cpu() -> Result<()> {
    println!("RM,name,sample,ns,visited,transformed,prepared_bytes,draws,triangles");
    let f = Direct3DRMCreate()?.query_interface(Class::Factory.iids()[2])?;
    let d = f.create_device(256, 256)?;
    let camera = f.create_frame(None)?;
    let viewport = f.create_viewport(&d, &camera, Rect::full(256, 256))?;
    let visual = Visual::Mesh(triangles(&f, 1)?);
    for count in [1000, 10000] {
        let root = f.create_frame(None)?;
        for _ in 0..count {
            f.create_frame(Some(&root))?.add_visual(visual.clone())?
        }
        let children = root.children();
        viewport.render(&mut Sink, &root)?;
        for percent in [0, 1, 100] {
            let changed = count * percent / 100;
            batch(&format!("frames_{count}_{percent}pct"), 30, |n| {
                for frame in &children[..changed] {
                    frame.set_position([0., 0., (n % 2 + 1) as f32])?;
                }
                let s = viewport.render(&mut Sink, &root)?;
                assert_eq!(s.triangles, count);
                if n > 0 {
                    assert_eq!(s.transformed, changed);
                }
                if changed == 0 {
                    assert_eq!(s.prepared_bytes, 0);
                }
                Ok(s)
            })?;
        }
    }
    {
        let root = f.create_frame(None)?;
        let base = triangles(&f, 49_999)?;
        let mesh = f.create_progressive_mesh()?;
        let header = ProgressiveHeader {
            base_bytes: (base.vertex_count() * 12) as u32,
            total_bytes: (base.vertex_count() * 12 + 24) as u32,
            vertices: (base.vertex_count() + 1) as u32,
            faces: 50_000,
            bounds: Bounds {
                min: [-2.; 3],
                max: [2.; 3],
            },
        };
        // Retain a real large base across cancellation. A late completion
        // for the old generation must leave the reload untouched.
        let aborted = mesh.begin_load(header, || {})?;
        mesh.commit_base(aborted, &base)?;
        mesh.abort(0)?;
        root.add_visual(Visual::Progressive(mesh.clone()))?;
        assert_eq!(viewport.render(&mut Sink, &root)?.triangles, 49_999);
        let generation = mesh.begin_load(header, || {})?;
        assert_eq!(mesh.complete(aborted, Vec::new()), Err(Error::LOAD_ABORTED));
        let start = Instant::now();
        mesh.commit_base(generation, &base)?;
        mesh.complete(
            generation,
            vec![VertexSplit {
                from: 1,
                position: [1., 1., 2.],
                redirect: vec![0],
                added: vec![(
                    [0, 1, base.vertex_count()].map(Corner::new),
                    Appearance::default(),
                )],
            }],
        )?;
        println!("RMload,50000,{}", start.elapsed().as_nanos());
        batch("pm_50000", 1000, |n| {
            mesh.set_detail((n % 2) as f32)?;
            let s = viewport.render(&mut Sink, &root)?;
            assert_eq!(s.triangles, 49_999 + n % 2);
            if n > 0 {
                assert!(s.prepared_bytes < 128 * 1024)
            }
            Ok(s)
        })?;
    }
    let root = f.create_frame(None)?;
    let m = triangles(&f, 33333)?;
    m.add_vertices(&[[0., 0., 2.]])?;
    let clip = f.create_clipped_visual(&m)?;
    for p in [[0., 1., 0., 2.], [1., 0., 0., 2.], [0., 0., 1., 0.]] {
        clip.add_plane(p)?;
    }
    root.add_visual(Visual::Clipped(clip))?;
    let mut points = m.vertices()[..1000].to_vec();
    m.take_changes();
    batch("mesh_100000_1pct", 30, |n| {
        for v in &mut points {
            v[2] = 2. + (n % 2) as f32
        }
        m.set_vertices(0, &points)?;
        assert_eq!(m.take_changes().vertices, Some(0..1000));
        let s = viewport.render(&mut Sink, &root)?;
        assert_eq!(s.triangles, 33333);
        if n > 0 {
            assert!(s.prepared_bytes < 256 * 1024)
        }
        Ok(s)
    })?;
    let a = f.create_animation(None)?;
    batch("keys_10000", 30, |n| {
        for i in 0..10000 {
            a.add_key(i as f32, KeyValue::Position([n as f32; 3]))?;
        }
        Ok(Default::default())
    })?;
    assert_eq!(a.keys().len(), 10000);
    let material = f.create_material(Default::default())?;
    root.set_appearance(
        Appearance {
            material: Some(material.clone()),
            texture: None,
        },
        true,
    )?;
    for change in [true, false] {
        let name = if change {
            "mesh_100000_material"
        } else {
            "mesh_100000_static"
        };
        batch(name, 30, |n| {
            if change {
                let mut v = material.material();
                v.diffuse[0] = (n % 2) as f32;
                material.set_material(v)?;
            }
            let s = viewport.render(&mut Sink, &root)?;
            assert_eq!(s.triangles, 33333);
            assert_eq!(s.prepared_bytes, 0);
            assert_eq!(s.reused, s.draws);
            Ok(s)
        })?;
    }
    Ok(())
}
