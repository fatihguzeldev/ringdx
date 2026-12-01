use super::{Error, PointerWidth, PrivateData, Surface, Version};
use std::{any::Any, rc::Rc};

impl Surface {
    pub fn set_private_data_native(
        &self,
        key: [u8; 16],
        pointers: PointerWidth,
        flags: u32,
        size: u32,
        data: PrivateData,
    ) -> Result<(), Error> {
        if self.version() < Version::V4 {
            return Err(Error::Unsupported);
        }
        let expected = match &data {
            PrivateData::Object(_) if flags & 1 != 0 => {
                if pointers == PointerWidth::Bits32 {
                    4
                } else {
                    8
                }
            }
            PrivateData::Bytes(bytes) if flags & 1 == 0 => bytes.len(),
            _ => return Err(Error::InvalidParams),
        };
        if flags & !3 != 0 || expected != size as usize {
            return Err(Error::InvalidParams);
        }
        self.set_private_data(key, data, flags & 2 != 0);
        Ok(())
    }
    /// A successful pointer result transfers one reference for the host to
    /// publish in the caller's interface table. Pure address lookup borrows it.
    pub fn get_private_data(
        &self,
        key: &[u8; 16],
        pointers: PointerWidth,
        size: &mut u32,
        out: Option<&mut [u8]>,
        address: impl FnOnce(&Rc<dyn Any>) -> Result<u64, Error>,
    ) -> Result<Option<Rc<dyn Any>>, Error> {
        if self.version() < Version::V4 {
            return Err(Error::Unsupported);
        }
        let data = self.private_data(key)?;
        let width = if pointers == PointerWidth::Bits32 {
            4
        } else {
            8
        };
        let required = match &data {
            PrivateData::Bytes(bytes) => bytes.len(),
            PrivateData::Object(_) => width,
        };
        let count = u32::try_from(required).map_err(|_| Error::OutOfVideoMemory)?;
        if *size < count {
            *size = count;
            return Err(Error::MoreData(required));
        }
        let out = out
            .and_then(|slice| slice.get_mut(..required))
            .ok_or(Error::InvalidParams)?;
        let retained = match data {
            PrivateData::Bytes(bytes) => {
                out.copy_from_slice(&bytes);
                None
            }
            PrivateData::Object(obj) => {
                let raw = address(&obj)?;
                if raw == 0 || width == 4 && raw > u64::from(u32::MAX) {
                    return Err(Error::InvalidParams);
                }
                out.copy_from_slice(&raw.to_le_bytes()[..width]);
                Some(obj)
            }
        };
        *size = count;
        Ok(retained)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::{CooperativeLevel, DirectDraw, SurfaceDesc};
    use crate::graphics::PixelFormat;
    #[test]
    fn insufficient_guest_buffer_never_receives_a_pointer_or_reference() {
        let dd = DirectDraw::new(Version::V4);
        dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
            .unwrap();
        let s = dd
            .create_surface(SurfaceDesc::offscreen(1, 1, PixelFormat::Xrgb8888))
            .unwrap();
        let object: Rc<dyn Any> = Rc::new(2u8);
        let key = [7; 16];
        let width = PointerWidth::Bits32;
        s.set_private_data_native(key, width, 1, 4, PrivateData::Object(object.clone()))
            .unwrap();
        let mut count = 0;
        assert!(matches!(
            s.get_private_data(&key, width, &mut count, None, |_| panic!()),
            Err(Error::MoreData(4))
        ));
        assert_eq!(count, 4);
        assert_eq!(Rc::strong_count(&object), 2);
        let mut guard = [0xa5; 8];
        assert!(matches!(
            s.get_private_data(
                &key,
                width,
                &mut count,
                Some(&mut guard),
                |_| Ok(1u64 << 32)
            ),
            Err(Error::InvalidParams)
        ));
        assert_eq!(guard, [0xa5; 8]);
        let got = s
            .get_private_data(&key, width, &mut count, Some(&mut guard), |borrowed| {
                assert!(Rc::ptr_eq(borrowed, &object));
                s.free_private_data(&key).unwrap();
                Ok(0x1234)
            })
            .unwrap()
            .unwrap();
        assert_eq!(guard, [0x34, 0x12, 0, 0, 0xa5, 0xa5, 0xa5, 0xa5]);
        assert!(Rc::ptr_eq(&got, &object));
        assert_eq!(Rc::strong_count(&object), 2);
    }
}
