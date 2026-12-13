use super::*;
use crate::{
    direct3d::d3d12::{GraphicsTable, HeapType, ShaderSet},
    graphics::{
        TypedFormat,
        modern::{InputTopology, VertexAttribute, VertexFormat},
        programmable::Assembly,
    },
    test_dxbc as dxbc,
};

fn table(d: &Device, tessellated: bool, typed: bool) -> GraphicsTable {
    let (vs, gs, (hs, ds)) = if typed {
        (
            dxbc::typed_uav_vertex_shader(),
            dxbc::typed_uav_geometry_shader(),
            dxbc::typed_uav_tessellation_shaders(),
        )
    } else {
        (
            dxbc::counted_vertex_shader(),
            dxbc::counted_geometry_shader(),
            dxbc::counted_tessellation_shaders(),
        )
    };
    let (shaders, topology) = if tessellated {
        (
            ShaderSet {
                vertex: &vs,
                hull: &hs,
                domain: &ds,
                ..Default::default()
            },
            InputTopology::Patch(3),
        )
    } else {
        (
            ShaderSet {
                vertex: &vs,
                geometry: &gs,
                ..Default::default()
            },
            InputTopology::Regular(Assembly::Triangles),
        )
    };
    d.create_graphics_pipeline_stages(
        shaders,
        topology,
        &[VertexAttribute {
            location: 0,
            offset: 0,
            format: VertexFormat::Float4,
        }],
    )
    .unwrap()
    .create_table()
    .unwrap()
}

#[test]
fn producer_writes_survive_empty_raster_and_share_one_counter_snapshot() {
    for tessellated in [false, true] {
        let (mut gpu, d, mut list) = setup();
        let table = table(&d, tessellated, false);
        let vb = d
            .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
            .unwrap();
        let storage = d
            .create_buffer(HeapType::Default, 4100, S::UNORDERED_ACCESS)
            .unwrap();
        let bind = |stage: &crate::direct3d::d3d12::ShaderTable| {
            stage.write_uav_with_counter(1, (&storage, 0..16), (&storage, 4096))
        };
        assert_eq!(bind(table.pixel()), Err(Error::INVALID_ARGUMENT));
        assert_eq!(
            table.vertex().write_uav(1, Some((&storage, 0..16))),
            Err(Error::INVALID_ARGUMENT)
        );
        bind(table.vertex()).unwrap();
        if tessellated {
            bind(table.hull().unwrap()).unwrap();
            bind(table.domain().unwrap()).unwrap();
        } else {
            bind(table.geometry().unwrap()).unwrap();
        }
        list.set_vertex_buffer(&vb, 0, 16);
        list.set_graphics_table(&table);
        list.draw_instanced(0..3, 0..1);
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        table.vertex().write_uav(1, None).unwrap();
        drop((storage, table, list));
        group.execute(&mut gpu).unwrap();
        assert_eq!(gpu.events, ["counter"]);
    }
}

#[test]
fn producer_uav_state_and_counter_aliasing_are_checked_before_any_draw() {
    for (wrong_state, overlap) in [(true, false), (false, true), (false, false)] {
        let (mut gpu, d, mut list) = setup();
        let textures = table(&d, true, true);
        let counted = table(&d, false, false);
        let vb = d
            .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
            .unwrap();
        let storage = d
            .create_buffer(HeapType::Default, 4100, S::UNORDERED_ACCESS)
            .unwrap();
        let view = d
            .create_texture_2d(
                [2, 1],
                PixelFormat::Typed(TypedFormat::R32Uint),
                1,
                4,
                S::UNORDERED_ACCESS,
            )
            .unwrap();
        textures
            .hull()
            .unwrap()
            .write_texture_uav(1, Some(&view))
            .unwrap();
        assert_eq!(
            textures.pixel().write_texture_uav(1, Some(&view)),
            Err(Error::INVALID_ARGUMENT)
        );
        let counter = d
            .create_buffer(
                HeapType::Default,
                4,
                if wrong_state {
                    S::COPY_SOURCE
                } else {
                    S::UNORDERED_ACCESS
                },
            )
            .unwrap();
        let word = if overlap { &storage } else { &counter };
        counted
            .geometry()
            .unwrap()
            .write_uav_with_counter(1, (&storage, 0..16), (word, 0))
            .unwrap();
        list.set_vertex_buffer(&vb, 0, 16);
        list.set_graphics_table(&textures);
        list.draw_instanced(0..3, 0..1);
        list.set_graphics_table(&counted);
        list.draw_instanced(0..3, 0..1);
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        let result = group.execute(&mut gpu);
        if wrong_state || overlap {
            assert_eq!(
                result,
                Err(if overlap {
                    Error::UNSUPPORTED
                } else {
                    Error::INVALID_ARGUMENT
                })
            );
            assert!(gpu.events.is_empty());
        } else {
            result.unwrap();
            assert_eq!(gpu.events, ["typed", "counter"]);
        }
    }
}

#[test]
fn render_pass_permits_uav_loads_but_requires_opt_in_for_shader_writes() {
    use crate::direct3d::d3d12::pass::{Access, Begin, End};
    for (write, flags) in [(false, 0), (true, 0), (true, 1)] {
        let (mut gpu, d, mut list) = setup();
        let ps = if write {
            dxbc::pixel_raw_uav_shader()
        } else {
            dxbc::pixel_raw_uav_read_shader()
        };
        let table = d
            .create_graphics_pipeline(
                &dxbc::vertex_shader(),
                &ps,
                Assembly::Triangles,
                &[0, 1].map(|location| VertexAttribute {
                    location,
                    offset: location * 16,
                    format: VertexFormat::Float4,
                }),
            )
            .unwrap()
            .create_table()
            .unwrap();
        let vb = d
            .create_buffer(HeapType::Upload, 96, S::GENERIC_READ)
            .unwrap();
        let storage = d
            .create_buffer(HeapType::Default, 16, S::UNORDERED_ACCESS)
            .unwrap();
        table.pixel().write_uav(1, Some((&storage, 0..16))).unwrap();
        let color = d
            .create_texture_2d([4, 4], PixelFormat::Abgr8888, 1, 1, S::RENDER_TARGET)
            .unwrap();
        let view = color
            .attachment(color.attachment_range(0, 0, 1, 0).unwrap())
            .unwrap();
        list.begin_pass(
            flags,
            vec![(
                view,
                Access {
                    begin: Begin::Preserve,
                    end: End::Preserve,
                },
            )],
            None,
        )
        .unwrap();
        list.set_vertex_buffer(&vb, 0, 32);
        list.set_graphics_table(&table);
        list.draw_instanced(0..3, 0..1);
        list.end_pass().unwrap();
        list.close().unwrap();
        let group = Group::accept(&d, QueueType::Direct, 1, &[&list]).unwrap();
        if write && flags == 0 {
            assert_eq!(group.execute(&mut gpu), Err(Error::INVALID_ARGUMENT));
            assert!(gpu.events.is_empty());
        } else {
            group.execute(&mut gpu).unwrap();
            assert_eq!(gpu.events, ["pixel-uav"]);
        }
    }
}
