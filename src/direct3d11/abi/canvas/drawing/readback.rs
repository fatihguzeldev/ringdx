use super::*;

impl Process {
    pub(in super::super) async fn map_bitmap(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        id: u64,
        bitmap: &Bitmap,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if a.u32(0) != 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let source = bitmap.readback()?;
        let pointer = memory::pointer_bytes(host);
        memory::validate_output(host, a[1], pointer * 2)?;
        self.canvas
            .bitmap_maps
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.borrowed_mappings
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;

        // Only publish a guest address after the renderer has resolved this
        // revision. Dropping an interrupted call releases the native grant.
        let grant = source.map_read(renderer).await?;
        let (address, size) = grant.read(|bytes| {
            host.allocate_mapping(bytes, false)
                .map(|address| (address, bytes.len()))
        })??;
        let mut rect = [0; 16];
        rect[..4].copy_from_slice(&grant.pitch().to_le_bytes());
        rect[pointer..2 * pointer].copy_from_slice(&address.to_le_bytes()[..pointer]);
        if let Err(error) = memory::span(host, address, size)
            .and_then(|()| memory::bytes(host, a[1], &rect[..pointer * 2]))
        {
            host.release_mapping(address);
            return Err(error);
        }
        self.canvas.bitmap_maps.insert(id, grant);
        self.borrowed_mappings.insert(id, address);
        Ok(0)
    }

    pub(in super::super) fn unmap_bitmap(&mut self, host: &mut impl Host, id: u64) -> Result<u64> {
        let grant = self
            .canvas
            .bitmap_maps
            .remove(&id)
            .ok_or(d2::Error::WRONG_STATE)?;
        let address = self
            .borrowed_mappings
            .remove(&id)
            .ok_or(d2::Error::WRONG_STATE)?;
        host.release_mapping(address);
        grant.unmap();
        Ok(0)
    }
}
