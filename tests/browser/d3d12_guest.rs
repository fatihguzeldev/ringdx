// One mapped upload and one readback allocation shared by the guest fixtures.
mod mapped_guest {
    use super::d3d12;
    use js_sys::{Function, JSON, Reflect};
    use ringdx::{
        direct3d11::{
            Error, Result as GuestResult,
            abi::{BufferMapping12, Host, InterfaceRef, ShaderCache, ShaderCacheRecord, Write},
        },
        graphics::PointerWidth,
    };
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    use wasm_bindgen::{JsCast, JsValue};

    // A single setItem publishes an entire batch. Only the fresh fixture key
    // is touched and Drop also removes it if setup or a GPU check fails.
    pub(super) struct Origin {
        storage: JsValue,
        key: JsValue,
        writes: Cell<usize>,
        hits: Cell<usize>,
    }

    impl Origin {
        pub(super) fn open() -> Result<Rc<Self>, JsValue> {
            let storage = Reflect::get(&js_sys::global(), &"localStorage".into())?;
            let key = format!(
                "ringdx-fixture-pso-{}-{}",
                js_sys::Date::now(),
                js_sys::Math::random()
            )
            .into();
            let origin = Rc::new(Self {
                storage,
                key,
                writes: Cell::new(0),
                hits: Cell::new(0),
            });
            if !origin
                .method("getItem")?
                .call1(&origin.storage, &origin.key)?
                .is_null()
            {
                return Err("PSO fixture storage collision".into());
            }
            Ok(origin)
        }
        fn method(&self, name: &str) -> Result<Function, JsValue> {
            Reflect::get(&self.storage, &name.into())?.dyn_into()
        }
        fn snapshot(&self) -> Result<JsValue, JsValue> {
            let item = self.method("getItem")?.call1(&self.storage, &self.key)?;
            if item.is_null() {
                return Ok(js_sys::Object::new().into());
            }
            JSON::parse(&item.as_string().ok_or(JsValue::UNDEFINED)?)
        }
        pub(super) fn counts(&self) -> (usize, usize) {
            (self.writes.get(), self.hits.get())
        }
        pub(super) fn cleanup(&self) -> Result<(), JsValue> {
            if self.writes.get() != 0 {
                self.method("removeItem")?.call1(&self.storage, &self.key)?;
                self.writes.set(0);
            }
            Ok(())
        }
    }

    impl Drop for Origin {
        fn drop(&mut self) {
            let _ = self.cleanup();
        }
    }
    impl ShaderCache for Origin {
        fn backend(&self) -> [u8; 16] {
            *b"ringdx-webgpu-v1"
        }
        fn read(&self, key: u64, size: usize) -> GuestResult<Option<Vec<u8>>> {
            let map = self.snapshot().map_err(|_| Error::UNSUPPORTED)?;
            let item =
                Reflect::get(&map, &key.to_string().into()).map_err(|_| Error::UNSUPPORTED)?;
            let Some(text) = item.as_string() else {
                return Ok(None);
            };
            if text.encode_utf16().count() != size {
                return Ok(None);
            }
            let bytes = text
                .chars()
                .map(|ch| u8::try_from(ch).ok())
                .collect::<Option<Vec<_>>>();
            if bytes.is_some() {
                self.hits.set(self.hits.get() + 1);
            }
            Ok(bytes)
        }
        fn commit(&self, records: &[ShaderCacheRecord]) -> GuestResult<()> {
            let map = self.snapshot().map_err(|_| Error::UNSUPPORTED)?;
            for record in records {
                let text = record
                    .bytes()
                    .iter()
                    .copied()
                    .map(char::from)
                    .collect::<String>();
                if !Reflect::set(&map, &record.key().to_string().into(), &text.into())
                    .map_err(|_| Error::UNSUPPORTED)?
                {
                    return Err(Error::UNSUPPORTED);
                }
            }
            let encoded = JSON::stringify(&map).map_err(|_| Error::UNSUPPORTED)?;
            self.method("setItem")
                .and_then(|f| f.call2(&self.storage, &self.key, &encoded))
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            self.writes.set(self.writes.get() + 1);
            Ok(())
        }
    }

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
        pub(super) cache: Option<Rc<Origin>>,
        bytecode: Vec<u8>,
        src: Rc<Data>,
        result: Rc<Data>,
    }
    impl Host for Guest {
        fn d3d12_shader_cache(&self) -> Option<&dyn ShaderCache> {
            self.cache.as_deref().map(|store| store as &dyn ShaderCache)
        }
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
                cache: None,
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
