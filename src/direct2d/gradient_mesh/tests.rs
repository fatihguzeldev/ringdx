use super::*;
use crate::direct2d::{Antialias, Command, CommandSink, UnitMode, tests::setup};

fn flat(x: f32) -> Patch {
    Patch {
        points: std::array::from_fn(|j| {
            std::array::from_fn(|i| [x + i as f32 * 4., j as f32 * 3.])
        }),
        colors: [[1., 0., 0., 0.5]; 4],
        edges: [Edge::Aliased; 4],
    }
}

#[test]
fn clockwise_coons_perimeter_and_tensor_patch_ranges() {
    let (_, device, _) = setup();
    let mut patch = flat(0.);
    let [a, b, c, d] = patch.points;
    let mut perimeter = [
        a[0], a[1], a[2], a[3], b[3], c[3], d[3], d[2], d[1], d[0], c[0], b[0],
    ];
    assert_eq!(coons_interior(perimeter), [b[1], b[2], c[1], c[2]]);
    perimeter[1][1] -= 3.;
    assert_eq!(coons_interior(perimeter), [[4., 1.], b[2], [4., 5.], c[2]]);
    assert!(device.create_gradient_mesh(&[]).is_err());
    let mesh = device.create_gradient_mesh(&[patch]).unwrap();
    assert_eq!(mesh.patches(0, 1).unwrap(), &[patch]);
    assert_eq!(mesh.patches(1, 0).unwrap(), &[]);
    assert_eq!(mesh.patches(u32::MAX, 2), Err(Error::INVALID_ARGUMENT));
    patch.points[1][1][0] = f32::NAN;
    assert!(device.create_gradient_mesh(&[patch]).is_err());
}

#[test]
fn reversed_edges_share_geometry_and_color_steps_and_unconnected_patches_stay_flat() {
    let (_, device, _) = setup();
    let mut a = flat(0.);
    a.points[1][3][0] -= 0.2;
    a.points[2][3][0] += 0.3;
    let mut b = flat(12.);
    b.points.reverse();
    for i in 0..4 {
        b.points[i][0] = a.points[3 - i][3];
    }
    b.colors[3] = [0., 0., 1., 1.];
    let mesh = device.create_gradient_mesh(&[a, b, flat(30.)]).unwrap();
    let grids = mesh.grids(Matrix::IDENTITY).unwrap();
    let n = grids[0].side;
    assert_eq!(n, grids[1].side);
    assert!(n >= 9);
    assert_eq!(grids[2].side, 2);
    for i in 0..n {
        assert_eq!(
            grids[0].vertices[i * n + n - 1].point,
            grids[1].vertices[(n - 1 - i) * n].point
        );
    }
    assert_eq!(grids[1].vertices[n * n / 2].color, [0.75, 0., 0.25, 0.625]);
    let pan = mesh.grids(Matrix::translation([100., 5.])).unwrap();
    assert!(Rc::ptr_eq(&pan, &grids));
    let zoom = mesh.grids(Matrix::scale([256.; 2])).unwrap();
    assert!(zoom[0].side > n);
    assert_eq!(
        mesh.grids(Matrix::scale([1e30; 2])).err(),
        Some(Error::OUT_OF_MEMORY)
    );
    assert!(Rc::ptr_eq(
        &zoom,
        &mesh.grids(Matrix::scale([256.; 2])).unwrap()
    ));
}

#[test]
fn reflected_mesh_bounds_ignore_clip_and_follow_pixel_units_and_dpi() {
    let (mut gpu, device, mut target) = setup();
    let mut patch = flat(0.);
    patch.edges = [
        Edge::Antialiased,
        Edge::AliasedInflated,
        Edge::Aliased,
        Edge::Aliased,
    ];
    let mesh = device.create_gradient_mesh(&[patch]).unwrap();
    target.set_dpi([192., 96.]);
    target.set_unit_mode(UnitMode::Pixels);
    target.begin_draw();
    target.push_axis_aligned_clip([3., 1., 13., 7.], Antialias::Aliased);
    target.set_transform(Matrix([-1., 0., 0., 1., 14., 0.]));
    assert_eq!(
        target.gradient_mesh_world_bounds(&mesh),
        Ok([1., -0.5, 7.25, 9.])
    );
    target.draw_gradient_mesh(&mesh);
    target.pop_axis_aligned_clip();
    target.end_draw(&mut gpu).unwrap();
    let quads = &gpu.frames[0].quads;
    assert_eq!(quads.len(), 2);
    assert_eq!(quads[0].bounds, [3., 1., 13., 7.]);
    assert_eq!(quads[0].params, [32., 32., -1., 18.]);
    assert_eq!(quads[0].rect, [14., 0., 14., 9.]);
    target.set_transform(Matrix([0., 1., -1., 0., 0., 0.]));
    target.set_unit_mode(UnitMode::Dips);
    assert_eq!(
        target.gradient_mesh_world_bounds(&mesh),
        Ok([-9., -0.5, 0.25, 12.])
    );
}

#[test]
fn command_list_retains_mesh_and_requires_sink_two() {
    struct Sink(u32);
    impl CommandSink for Sink {
        fn revision(&self) -> u32 {
            self.0
        }
        fn command(&mut self, cmd: &Command) -> Result<()> {
            if let Command::GradientMesh(mesh) = cmd {
                assert_eq!(mesh.patch_count(), 1);
                return Err(Error::WRONG_STATE);
            }
            Ok(())
        }
    }
    let (mut gpu, device, mut target) = setup();
    let list = Rc::new(device.create_command_list());
    let dest = target.target().unwrap();
    target.set_command_target(&list).unwrap();
    target.begin_draw();
    target.draw_gradient_mesh(&device.create_gradient_mesh(&[flat(0.)]).unwrap());
    target.end_draw(&mut gpu).unwrap();
    list.close().unwrap();
    assert_eq!(
        list.stream(&mut Sink(1)).unwrap_err().error,
        Error::UNSUPPORTED
    );
    assert_eq!(
        list.stream(&mut Sink(2)).unwrap_err().error,
        Error::WRONG_STATE
    );
    target.set_target(Some(&dest));
    target.begin_draw();
    target.draw_command_list(&list);
    target.end_draw(&mut gpu).unwrap();
    assert_eq!(gpu.frames[0].quads.len(), 2);
    let (_, other, _) = setup();
    target.begin_draw();
    target.draw_gradient_mesh(&other.create_gradient_mesh(&[flat(0.)]).unwrap());
    assert_eq!(
        target.end_draw(&mut gpu).unwrap_err().error,
        Error::WRONG_RESOURCE_DOMAIN
    );
}

#[test]
fn transformed_curved_patch_matches_dense_boundary_and_world_bounds() {
    let (_, d, mut target) = setup();
    // This tensor is a vertical extrusion of a cubic. All transformed extrema
    // lie on the two curved sides, independently of the chosen grid.
    let mut patch = flat(0.);
    for row in &mut patch.points {
        row[1][1] += 10.;
        row[2][1] -= 8.;
    }
    let mesh = d.create_gradient_mesh(&[patch]).unwrap();
    for world in [
        Matrix::rotate(33., [8.; 2]),
        Matrix::scale([-2., 0.75]).then(Matrix::rotate(-53., [0.; 2])),
    ] {
        target.set_transform(world);
        let bounds = target.gradient_mesh_world_bounds(&mesh).unwrap();
        let grids = mesh.grids(world).unwrap();
        let grid = &grids[0];
        let n = grid.side;
        let mut expected = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        let mut error = 0f32;
        for (row, dy) in [(0, 0.), (n - 1, 9.)] {
            for i in 0..=4096 {
                let u = i as f32 / 4096.;
                let v = 1. - u;
                let p = world.point([12. * u, dy + 3. * v * u * (10. * v - 8. * u)]);
                for k in 0..2 {
                    expected[k] = expected[k].min(p[k]);
                    expected[k + 2] = expected[k + 2].max(p[k]);
                }
                let x = u * (n - 1) as f32;
                let j = (x as usize).min(n - 2);
                let a = world.point(grid.vertices[row * n + j].point);
                let b = world.point(grid.vertices[row * n + j + 1].point);
                let [dx, dy] =
                    std::array::from_fn(|k| a[k] + (x - j as f32) * (b[k] - a[k]) - p[k]);
                error = error.max(dx.hypot(dy));
            }
        }
        println!("mesh {world:?} side={n} error={error} expected={expected:?} actual={bounds:?}");
        assert!(error <= 0.25);
        for (a, b) in bounds.into_iter().zip(expected) {
            assert!((a - b).abs() <= 0.25);
        }
    }
}
