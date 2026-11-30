use ringdx::graphics::{
    Arena, Clear, Command, Graphics, PixelData, PixelFormat, Rect, TextureDesc,
};

#[test]
fn handles_cannot_alias_another_arena_or_reused_slot() {
    let mut first = Arena::default();
    let mut second = Arena::default();
    let id = first.insert(10);
    let second_id = second.insert(20);
    assert_ne!(id, second_id);
    assert_eq!(second.get(id), None);
    assert_eq!(first.remove(id), Some(10));
    let replacement = first.insert(30);
    assert_ne!(id, replacement);
    assert_eq!(first.get(id), None);
    assert_eq!(first.get(replacement), Some(&30));
}

#[test]
fn exact_partial_writes_preserve_unwritten_pixels_and_share_the_backing() {
    let mut graphics = Graphics::new();
    let image = graphics
        .create_texture(TextureDesc {
            width: 3,
            height: 2,
            format: PixelFormat::Rgb565,
        })
        .unwrap();
    let alias = image.clone();
    let data = PixelData {
        bytes: vec![0x00, 0xf8, 0xaa, 0xaa, 0x1f, 0x00],
        pitch: 4,
    };
    graphics
        .upload(&image, Rect::new(1, 0, 2, 2), data)
        .unwrap();
    let shadow = graphics.pixels(&alias).unwrap();
    assert_eq!(shadow.pitch, 8);
    assert_eq!(
        shadow.bytes,
        [0, 0, 0, 0xf8, 0, 0, 0, 0, 0, 0, 0x1f, 0, 0, 0, 0, 0]
    );
    let commands = graphics.take_commands();
    let [Command::Upload { texture, .. }] = commands.as_slice() else {
        panic!("expected a single upload");
    };
    assert_eq!(alias.id(), texture.id());
}

#[test]
fn failed_transfer_leaves_image_and_queue_unchanged() {
    let mut graphics = Graphics::new();
    let image = graphics
        .create_texture(TextureDesc {
            width: 2,
            height: 2,
            format: PixelFormat::Xrgb8888,
        })
        .unwrap();
    assert!(
        graphics
            .upload(
                &image,
                Rect::new(0, 0, 2, 2),
                PixelData {
                    bytes: vec![42; 15],
                    pitch: 8,
                }
            )
            .is_err()
    );
    assert_eq!(graphics.pixels(&image).unwrap().bytes, [0; 16]);
    assert!(graphics.take_commands().is_empty());
}

#[test]
fn queued_writes_order_readbacks_and_keep_released_backings_charged() {
    let mut graphics = Graphics::with_limits(2, 16);
    let desc = TextureDesc {
        width: 2,
        height: 2,
        format: PixelFormat::Rgba8888,
    };
    let texture = graphics.create_texture(desc).unwrap();
    let stale_revision = graphics.texture_revision(&texture);
    graphics.record(Command::Clear(Clear {
        target: Some(texture.clone()),
        depth: None,
        rects: Vec::new(),
        color: Some(0xffffffff),
        depth_value: None,
        stencil_value: None,
    }));
    assert!(graphics.texture_busy(&texture));
    assert!(graphics.pixels(&texture).is_none());
    assert!(
        !graphics
            .install_readback(&texture, stale_revision, PixelData::zeroed(desc).unwrap())
            .unwrap()
    );
    drop(texture);
    drop(graphics.take_commands());
    assert_eq!(graphics.allocated_bytes(), 16);
    assert!(graphics.create_texture(desc).is_err());
    graphics.complete_through(graphics.sequence());
    assert_eq!(graphics.allocated_bytes(), 0);
    assert!(graphics.create_texture(desc).is_ok());
}

#[test]
fn buffer_writes_are_aligned_ordered_and_own_their_storage_until_completion() {
    let mut graphics = Graphics::with_limits(8, 16);
    let buffer = graphics.create_buffer(13).unwrap();
    assert_eq!(buffer.size(), 13);
    assert_eq!(buffer.allocated_size(), 16);
    assert!(graphics.upload_buffer(&buffer, 1, vec![1; 4]).is_err());
    assert!(graphics.upload_buffer(&buffer, 12, vec![1; 8]).is_err());
    assert!(!graphics.has_commands());
    graphics
        .upload_buffer(&buffer, 12, vec![7, 0, 0, 0])
        .unwrap();
    graphics.record(Command::Fence);
    let serial = graphics.sequence();
    assert!(graphics.buffer_busy(&buffer));
    let commands = graphics.take_commands();
    let [
        Command::UploadBuffer {
            buffer: recorded,
            offset,
            bytes,
        },
        Command::Fence,
    ] = commands.as_slice()
    else {
        panic!("expected upload then fence");
    };
    assert_eq!(recorded.id(), buffer.id());
    assert_eq!(*offset, 12);
    assert_eq!(bytes, &[7, 0, 0, 0]);
    drop(commands);
    drop(buffer);
    assert!(graphics.create_buffer(4).is_err());
    graphics.complete_through(serial);
    assert_eq!(graphics.completed_sequence(), serial);
    assert!(graphics.create_buffer(4).is_ok());
}

#[test]
fn buffers_cannot_be_uploaded_in_a_foreign_renderer() {
    let buffer = Graphics::new().create_buffer(4).unwrap();
    let mut foreign = Graphics::new();
    assert!(foreign.upload_buffer(&buffer, 0, vec![9; 4]).is_err());
    assert_eq!(foreign.sequence(), 0);
}

#[test]
fn packed_monochrome_subrect_preserves_neighbor_bits_and_pitch() {
    let mut graphics = Graphics::new();
    let desc = TextureDesc {
        width: 13,
        height: 2,
        format: PixelFormat::A1,
    };
    assert_eq!(desc.pitch().unwrap(), 4);
    let image = graphics.create_texture(desc).unwrap();
    graphics
        .upload(
            &image,
            desc.rect(),
            PixelData {
                pitch: 4,
                bytes: vec![0xf0, 0x78, 0, 0, 0xaa, 0xa8, 0, 0],
            },
        )
        .unwrap();
    graphics
        .upload(
            &image,
            Rect::new(5, 0, 11, 2),
            PixelData {
                pitch: 1,
                bytes: vec![0xb4, 0x0c],
            },
        )
        .unwrap();
    assert_eq!(
        graphics.pixels(&image).unwrap().bytes,
        [0xf5, 0xb8, 0, 0, 0xa8, 0x68, 0, 0]
    );
}
