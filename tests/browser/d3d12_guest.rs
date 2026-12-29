// One mapped upload and one readback allocation shared by the guest fixtures.
mod mapped_guest {
    use super::d3d12;
    use ringdx::{
        direct3d11::{
            Result as GuestResult,
            abi::{BufferMapping12, Host, InterfaceRef, Write},
        },
        graphics::PointerWidth,
    };
    use std::{cell::RefCell, rc::Rc};
    const BYTECODE: u64 = 4096;
    struct Data(RefCell<Vec<u8>>);
    impl d3d12::BufferLease for Data {
        fn read(&self, start: u32, dst: &mut [u8]) -> d3d12::Result<()> {
            dst.copy_from_slice(&self.0.borrow()[start as usize..][..dst.len()]);
            Ok(())
        }
        fn write(&self, start: u32, src: &[u8]) -> d3d12::Result<()> {
            self.0.borrow_mut()[start as usize..][..src.len()].copy_from_slice(src);
            Ok(())
        }
    }
    pub(super) struct Guest {
        pub(super) host: super::super::FeatureLevelGuest,
        bytecode: Vec<u8>,
        src: Rc<Data>,
        result: Rc<Data>,
    }
    impl Host for Guest {
        fn pointer_width(&self) -> PointerWidth {
            self.host.width
        }
        fn validate_read(&self, ptr: u64, n: usize) -> GuestResult<()> {
            if self.shader_bytes(ptr, n).is_some() {
                return Ok(());
            }
            self.host.validate_read(ptr, n)
        }
        fn validate_write(&self, ptr: u64, n: usize) -> GuestResult<()> {
            self.host.validate_write(ptr, n)
        }
        fn read(&self, ptr: u64, dst: &mut [u8]) -> GuestResult<()> {
            if let Some(bytes) = self.shader_bytes(ptr, dst.len()) {
                dst.copy_from_slice(bytes);
                return Ok(());
            }
            self.host.read(ptr, dst)
        }
        fn interface(&self, ptr: u64) -> GuestResult<InterfaceRef> {
            self.host.interface(ptr)
        }
        fn publish(&mut self, writes: &[Write<'_>]) -> GuestResult<()> {
            self.host.publish(writes)
        }
        fn d3d12_buffer_mapping(&mut self, _: u32, writable: bool) -> GuestResult<BufferMapping12> {
            Ok(BufferMapping12 {
                address: 1536,
                lease: if writable {
                    self.src.clone()
                } else {
                    self.result.clone()
                },
            })
        }
    }

    impl Guest {
        pub(super) fn new(source: &[u8], result_bytes: usize) -> Self {
            Self {
                host: super::super::FeatureLevelGuest {
                    width: PointerWidth::Bits64,
                    memory: [0; 2048],
                    interfaces: vec![],
                    window: None,
                },
                bytecode: vec![],
                src: Rc::new(Data(RefCell::new(source.to_vec()))),
                result: Rc::new(Data(RefCell::new(vec![0; result_bytes]))),
            }
        }

        // Keep large DXIL containers outside the guest's 2 KiB scratch page.
        pub(super) fn map_shader(&mut self, bytes: &[u8]) -> u64 {
            let offset = self.bytecode.len().next_multiple_of(8);
            self.bytecode.resize(offset, 0);
            self.bytecode.extend_from_slice(bytes);
            BYTECODE + offset as u64
        }

        fn shader_bytes(&self, ptr: u64, len: usize) -> Option<&[u8]> {
            let offset = usize::try_from(ptr.checked_sub(BYTECODE)?).ok()?;
            self.bytecode.get(offset..)?.get(..len)
        }

        pub(super) fn upload(&self, bytes: &[u8]) {
            self.src.0.borrow_mut().copy_from_slice(bytes);
        }

        pub(super) fn bytes(&self) -> std::cell::Ref<'_, [u8]> {
            std::cell::Ref::map(self.result.0.borrow(), Vec::as_slice)
        }
    }
}
