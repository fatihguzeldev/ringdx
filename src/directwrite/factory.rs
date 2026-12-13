//! Factory identity and loader registrations are independent of font snapshots.
use super::{Error, Font, FontCollection, FontFile, Result, TextAnalyzer};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

/// A manual-reset event allocated by the host. The host releases the handle
/// when the last reference to its owning font snapshot or download is dropped.
pub trait FontEvent {
    fn handle(&self) -> u64;
    fn signal(&self);
}

#[derive(Default)]
pub(crate) struct Generation {
    expired: Cell<bool>,
    event: OnceCell<Rc<dyn FontEvent>>,
}

impl std::fmt::Debug for Generation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Generation")
            .field("expired", &self.expired.get())
            .finish_non_exhaustive()
    }
}

impl Generation {
    pub(crate) fn event<E>(
        &self,
        create: impl FnOnce() -> std::result::Result<Rc<dyn FontEvent>, E>,
    ) -> std::result::Result<u64, E> {
        if let Some(event) = self.event.get() {
            return Ok(event.handle());
        }
        let event = create()?;
        if self.event.set(event.clone()).is_ok() && self.expired.get() {
            event.signal();
        }
        Ok(self.event.get().unwrap().handle())
    }
    fn expire(&self) {
        if !self.expired.replace(true)
            && let Some(event) = self.event.get()
        {
            event.signal();
        }
    }
}

pub const FACTORY_IID: [u8; 16] = [
    0x5a, 0xee, 0x59, 0xb8, 0x38, 0xd8, 0x5b, 0x4b, 0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48,
];
const IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FactoryType {
    Shared,
    Isolated,
}

/// The host fragment releases its callback lease on Drop.
pub trait FontStream {
    fn file_size(&self) -> Result<u64>;
    fn revision(&self) -> Result<u64>;
    fn read_fragment(&self, offset: u64, len: usize) -> Result<Box<dyn AsRef<[u8]> + '_>>;
}
pub trait FileLoader: std::any::Any {
    fn open(&self, key: &[u8]) -> Result<Rc<dyn FontStream>>;
}
pub trait CollectionLoader {
    fn enumerate(
        &self,
        factory: &Factory,
        key: &[u8],
        emit: &mut dyn FnMut(Font) -> Result<()>,
    ) -> Result<()>;
}
type Registrations<T> = RefCell<Vec<Rc<T>>>;
fn register<T: ?Sized>(list: &Registrations<T>, loader: Rc<T>) -> Result<()> {
    let mut entries = list.borrow_mut();
    if entries.iter().any(|e| Rc::ptr_eq(e, &loader)) {
        return Err(Error::ALREADY_REGISTERED);
    }
    entries.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
    entries.push(loader);
    Ok(())
}
fn unregister<T: ?Sized>(list: &Registrations<T>, loader: &Rc<T>) -> Result<()> {
    let mut entries = list.borrow_mut();
    let i = entries
        .iter()
        .position(|e| Rc::ptr_eq(e, loader))
        .ok_or(Error::INVALID_ARGUMENT)?;
    let retired = entries.swap_remove(i);
    drop(entries);
    drop(retired);
    Ok(())
}

#[derive(Default)]
struct Domain {
    system: Rc<RefCell<FontCollection>>,
    files: Registrations<dyn FileLoader>,
    collections: Registrations<dyn CollectionLoader>,
    analyzer: TextAnalyzer,
}

#[derive(Clone)]
pub struct Factory(Rc<Domain>);
pub struct Factories {
    shared: Rc<Domain>,
}
impl Default for Factories {
    fn default() -> Self {
        let shared = Rc::new(Domain::default());
        shared.system.borrow_mut().1 = Some(Rc::default());
        Self { shared }
    }
}
impl Factories {
    pub fn refresh(&self, mut collection: FontCollection) {
        if self.shared.system.borrow().same_object(&collection) {
            return;
        }
        collection.1 = Some(Rc::default());
        let old = self.shared.system.replace(collection);
        if let Some(generation) = old.1 {
            generation.expire();
        }
    }
    pub fn create_factory(&self, kind: FactoryType, iid: &[u8; 16]) -> Result<Factory> {
        if *iid != FACTORY_IID && *iid != IUNKNOWN {
            return Err(Error::NO_INTERFACE);
        }
        Ok(Factory(match kind {
            FactoryType::Shared => self.shared.clone(),
            FactoryType::Isolated => Rc::new(Domain {
                system: self.shared.system.clone(),
                ..Default::default()
            }),
        }))
    }
}

impl Factory {
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn system_collection(&self) -> FontCollection {
        self.0.system.borrow().clone()
    }
    pub fn text_analyzer(&self) -> TextAnalyzer {
        self.0.analyzer.clone()
    }
    pub fn register_file_loader(&self, loader: Rc<dyn FileLoader>) -> Result<()> {
        register(&self.0.files, loader)
    }
    pub fn unregister_file_loader(&self, loader: &Rc<dyn FileLoader>) -> Result<()> {
        unregister(&self.0.files, loader)
    }
    pub fn register_collection_loader(&self, loader: Rc<dyn CollectionLoader>) -> Result<()> {
        register(&self.0.collections, loader)
    }
    pub fn unregister_collection_loader(&self, loader: &Rc<dyn CollectionLoader>) -> Result<()> {
        unregister(&self.0.collections, loader)
    }

    pub(crate) fn check_file_loader(&self, loader: &Rc<dyn FileLoader>) -> Result<()> {
        self.0
            .files
            .borrow()
            .iter()
            .any(|e| Rc::ptr_eq(e, loader))
            .then_some(())
            .ok_or(Error::INVALID_ARGUMENT)
    }
    pub fn custom_font_file(&self, loader: &Rc<dyn FileLoader>, key: &[u8]) -> Result<FontFile> {
        self.check_file_loader(loader)?;
        let mut owned_key = Vec::new();
        owned_key
            .try_reserve_exact(key.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        owned_key.extend_from_slice(key);
        // Application code runs after the registry borrow has ended.
        let stream = loader.open(&owned_key)?;
        let size = stream.file_size()?;
        if size > super::MAX_FILE_BYTES as u64 {
            return Err(Error::FILE_FORMAT);
        }
        let size = size as usize;
        let revision = stream.revision()?;
        let mut snapshot = Vec::new();
        snapshot
            .try_reserve_exact(size)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let fragment = stream.read_fragment(0, size)?;
        let bytes = fragment.as_ref().as_ref();
        if bytes.len() != size {
            return Err(Error::FILE_FORMAT);
        }
        snapshot.extend_from_slice(bytes);
        Ok(FontFile::custom(
            snapshot,
            revision,
            loader.clone(),
            owned_key,
        ))
    }
    pub fn custom_collection(
        &self,
        loader: &Rc<dyn CollectionLoader>,
        key: &[u8],
    ) -> Result<FontCollection> {
        if !self
            .0
            .collections
            .borrow()
            .iter()
            .any(|e| Rc::ptr_eq(e, loader))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut records = Vec::new();
        loader.enumerate(self, key, &mut |record| {
            records.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
            records.push(record);
            Ok(())
        })?;
        FontCollection::new(records)
    }
}

#[test]
fn a_custom_loader_survives_refresh_and_drops_every_borrow_exactly_once() {
    use super::FontFace;
    use font_test_data::VAZIRMATN_VAR;
    use std::cell::Cell;
    struct Pin(Rc<Cell<usize>>);
    impl AsRef<[u8]> for Pin {
        fn as_ref(&self) -> &[u8] {
            VAZIRMATN_VAR
        }
    }
    impl Drop for Pin {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    struct Loader(Rc<Cell<usize>>);
    impl FileLoader for Loader {
        fn open(&self, key: &[u8]) -> Result<Rc<dyn FontStream>> {
            if key != [1, 0, 2] {
                return Err(Error::FILE_NOT_FOUND);
            }
            Ok(Rc::new(Self(self.0.clone())))
        }
    }
    impl FontStream for Loader {
        fn revision(&self) -> Result<u64> {
            Ok(4)
        }
        fn file_size(&self) -> Result<u64> {
            Ok(VAZIRMATN_VAR.len() as u64)
        }
        fn read_fragment(&self, offset: u64, len: usize) -> Result<Box<dyn AsRef<[u8]> + '_>> {
            assert_eq!((offset, len), (0, VAZIRMATN_VAR.len()));
            Ok(Box::new(Pin(self.0.clone())))
        }
    }
    let factories = Factories::default();
    let shared = || {
        factories
            .create_factory(FactoryType::Shared, &FACTORY_IID)
            .unwrap()
    };
    let a = shared();
    let releases = Rc::new(Cell::new(0));
    let loader: Rc<dyn FileLoader> = Rc::new(Loader(releases.clone()));
    a.register_file_loader(loader.clone()).unwrap();
    let old = a.system_collection();
    let font = Font::new("Example", FontFace::from_bytes(VAZIRMATN_VAR, 0).unwrap()).unwrap();
    factories.refresh(FontCollection::new(vec![font]).unwrap());
    assert!(old.families().is_empty());
    let b = shared();
    assert!(a.same_object(&b));
    let new = b.system_collection();
    assert_eq!(new.find_family_name("example"), Some(0));
    assert_eq!(new.find_family_name("missing"), None);
    let names = new.families()[0].names();
    let mut short = [99; 7];
    assert_eq!(
        names.write(0, false, &mut short),
        Err(Error::INSUFFICIENT_BUFFER)
    );
    assert_eq!(short, [99; 7]);
    assert_eq!(
        b.register_file_loader(loader.clone()),
        Err(Error::ALREADY_REGISTERED)
    );
    let isolated = factories
        .create_factory(FactoryType::Isolated, &FACTORY_IID)
        .unwrap();
    assert_eq!(
        isolated.custom_font_file(&loader, &[1, 0, 2]).err(),
        Some(Error::INVALID_ARGUMENT)
    );
    let custom = b.custom_font_file(&loader, &[1, 0, 2]).unwrap();
    assert_eq!(releases.get(), 1);
    a.unregister_file_loader(&loader).unwrap();
    assert_eq!(custom.reference_key(), [1, 0, 2]);
    assert!(Rc::ptr_eq(custom.loader().unwrap(), &loader));
    drop(loader);
    let face = custom.face(0).unwrap();
    assert_eq!(face.file().revision(), 4);
    assert!(face.same_object(&custom.face(0).unwrap()));
    assert_ne!(face.glyph_index('A'), 0);
}
