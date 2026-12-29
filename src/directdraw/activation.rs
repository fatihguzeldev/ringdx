use super::*;
use std::cell::OnceCell;

const fn guid(value: u128) -> [u8; 16] {
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = value.to_be_bytes();
    [d, c, b, a, f, e, h, g, i, j, k, l, m, n, o, p]
}
pub const CLSID_DIRECTDRAW: [u8; 16] = guid(0xd7b70ee0_4340_11cf_b063_0020afc2cd35);
pub const CLSID_DIRECTDRAW7: [u8; 16] = guid(0x3c305196_50db_11d3_9cfe_00c04fd930c5);
pub const CLSID_CLIPPER: [u8; 16] = guid(0x593817a0_7db3_11cf_a2de_00aa00b93356);
pub const IID_IUNKNOWN: [u8; 16] = guid(0x00000000_0000_0000_c000_000000000046);
pub const IID_PALETTE: [u8; 16] = guid(0x6c14db84_a733_11ce_a521_0020af0be560);
pub const IID_CLIPPER: [u8; 16] = guid(0x6c14db85_a733_11ce_a521_0020af0be560);
impl Version {
    pub const fn draw_iid(self) -> [u8; 16] {
        match self {
            Self::V1 => guid(0x6c14db80_a733_11ce_a521_0020af0be560),
            Self::V2 => guid(0xb3a6f3e0_2b43_11cf_a2de_00aa00b93356),
            Self::V3 => guid(0x618f8ad4_8b7a_11d0_8fcc_00c04fd9189d),
            Self::V4 => guid(0x9c59509a_39bd_11d1_8c4a_00c04fd930c5),
            Self::V7 => IID_DIRECTDRAW7,
        }
    }
    pub const fn surface_iid(self) -> [u8; 16] {
        match self {
            Self::V1 => guid(0x6c14db81_a733_11ce_a521_0020af0be560),
            Self::V2 => guid(0x57805885_6eec_11cf_9441_a82303c10e27),
            Self::V3 => guid(0xda044e00_69b2_11d0_a1d5_00aa00b8dfbb),
            Self::V4 => guid(0x0b2b8630_ad35_11d0_8ea6_00609797ea5b),
            Self::V7 => guid(0x06675a80_3b9b_11d2_b92f_00609797ea5b),
        }
    }
    fn from_iid(iid: [u8; 16]) -> Result<Self, Error> {
        if iid == IID_IUNKNOWN {
            return Ok(Self::V1);
        }
        [Self::V1, Self::V2, Self::V3, Self::V4, Self::V7]
            .into_iter()
            .find(|v| v.draw_iid() == iid)
            .ok_or(Error::NoInterface)
    }
}
#[derive(Clone)]
pub struct ClassFactory {
    session: DisplaySession,
    clipper: bool,
}
#[derive(Clone)]
pub struct ClassInstance {
    inner: Rc<Instance>,
    view: Version,
}
enum State {
    Draw {
        session: DisplaySession,
        creation: Version,
        object: OnceCell<DirectDraw>,
    },
    Clipper(OnceCell<Clipper>),
}
struct Instance {
    id: u64,
    state: State,
}

impl DisplaySession {
    pub fn class_factory(&self, clsid: [u8; 16]) -> Result<ClassFactory, Error> {
        let clipper = match clsid {
            CLSID_DIRECTDRAW | CLSID_DIRECTDRAW7 => false,
            CLSID_CLIPPER => true,
            _ => return Err(Error::ClassNotAvailable),
        };
        Ok(ClassFactory {
            session: self.clone(),
            clipper,
        })
    }
    /// Decoded DirectDrawCreateClipper.
    pub fn create_clipper(&self, flags: u32, outer: u64) -> Result<Clipper, Error> {
        create_clipper(None, flags, outer)
    }
}
fn create_clipper(owner: Option<&DirectDraw>, flags: u32, outer: u64) -> Result<Clipper, Error> {
    if outer != 0 {
        return Err(Error::NoAggregation);
    }
    if flags != 0 {
        return Err(Error::InvalidParams);
    }
    Ok(Clipper::with_id(next_id(), owner))
}
impl ClassFactory {
    pub fn create_instance(&self, iid: [u8; 16], outer: u64) -> Result<ClassInstance, Error> {
        if outer != 0 {
            return Err(Error::NoAggregation);
        }
        let (view, state) = if self.clipper {
            if !matches!(iid, IID_CLIPPER | IID_IUNKNOWN) {
                return Err(Error::NoInterface);
            }
            (Version::V1, State::Clipper(OnceCell::new()))
        } else {
            let creation = Version::from_iid(iid)?;
            (
                creation,
                State::Draw {
                    session: self.session.clone(),
                    creation,
                    object: OnceCell::new(),
                },
            )
        };
        Ok(ClassInstance {
            inner: Rc::new(Instance {
                id: next_id(),
                state,
            }),
            view,
        })
    }
}
impl ClassInstance {
    pub fn id(&self) -> u64 {
        self.inner.id
    }
    pub fn query_interface(&self, iid: [u8; 16]) -> Result<Self, Error> {
        let view = match self.inner.state {
            State::Draw { .. } => Version::from_iid(iid)?,
            State::Clipper(_) if matches!(iid, IID_CLIPPER | IID_IUNKNOWN) => Version::V1,
            _ => return Err(Error::NoInterface),
        };
        Ok(Self {
            inner: self.inner.clone(),
            view,
        })
    }
    pub fn initialize_draw(&self, selector: AdapterSelector) -> Result<(), Error> {
        let State::Draw {
            session,
            creation,
            object,
        } = &self.inner.state
        else {
            return Err(Error::NoInterface);
        };
        if object.get().is_some() {
            return Err(Error::AlreadyInitialized);
        }
        let dd = DirectDraw::on_adapter_with_id(
            *creation,
            session.select(selector)?,
            self.id(),
            session.debug7,
        );
        object.set(dd).map_err(|_| Error::AlreadyInitialized)
    }
    pub fn initialize_clipper(&self, owner: Option<&DirectDraw>, flags: u32) -> Result<(), Error> {
        let State::Clipper(object) = &self.inner.state else {
            return Err(Error::NoInterface);
        };
        if object.get().is_some() {
            return Err(Error::AlreadyInitialized);
        }
        if flags != 0 {
            return Err(Error::InvalidParams);
        }
        object
            .set(Clipper::with_id(self.id(), owner))
            .map_err(|_| Error::AlreadyInitialized)
    }
    pub fn draw(&self) -> Result<DirectDraw, Error> {
        let State::Draw { object, .. } = &self.inner.state else {
            return Err(Error::NoInterface);
        };
        object
            .get()
            .map(|d| d.query_interface(self.view))
            .ok_or(Error::NotInitialized)
    }
    pub fn clipper(&self) -> Result<Clipper, Error> {
        let State::Clipper(object) = &self.inner.state else {
            return Err(Error::NoInterface);
        };
        object.get().cloned().ok_or(Error::NotInitialized)
    }
}
impl DirectDraw {
    pub fn initialize(&self, _selector: AdapterSelector) -> Result<(), Error> {
        Err(Error::AlreadyInitialized)
    }
    pub fn query_draw_interface(&self, iid: [u8; 16]) -> Result<Self, Error> {
        Ok(self.query_interface(Version::from_iid(iid)?))
    }
    pub fn create_clipper(&self, flags: u32, outer: u64) -> Result<Clipper, Error> {
        create_clipper(Some(self), flags, outer)
    }
    pub fn compact(&self, renderer: &mut impl crate::graphics::Renderer) -> Result<(), Error> {
        renderer.compact().map_err(Error::from)
    }
}
impl Surface {
    pub fn query_surface_interface(&self, iid: [u8; 16]) -> Result<Self, Error> {
        let version = if iid == IID_IUNKNOWN {
            Version::V1
        } else {
            [
                Version::V1,
                Version::V2,
                Version::V3,
                Version::V4,
                Version::V7,
            ]
            .into_iter()
            .find(|v| v.surface_iid() == iid)
            .ok_or(Error::NoInterface)?
        };
        Ok(self.query_interface(version))
    }
}
impl Palette {
    pub fn query_interface(&self, iid: [u8; 16]) -> Result<Self, Error> {
        matches!(iid, IID_PALETTE | IID_IUNKNOWN)
            .then(|| self.clone())
            .ok_or(Error::NoInterface)
    }
}
impl Clipper {
    pub fn query_interface(&self, iid: [u8; 16]) -> Result<Self, Error> {
        matches!(iid, IID_CLIPPER | IID_IUNKNOWN)
            .then(|| self.clone())
            .ok_or(Error::NoInterface)
    }
    pub fn initialize(&self, _owner: Option<&DirectDraw>, _flags: u32) -> Result<(), Error> {
        Err(Error::AlreadyInitialized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_forwards_cache_pressure_and_preserves_live_video_resources() {
        use crate::graphics::{Clear, Draw, RenderError, Renderer};
        #[derive(Default)]
        struct Cache {
            calls: u8,
        }
        impl Renderer for Cache {
            fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
                unreachable!()
            }
            fn clear(&mut self, _: Clear<'_>) -> Result<(), RenderError> {
                unreachable!()
            }
            fn compact(&mut self) -> Result<(), RenderError> {
                self.calls += 1;
                if self.calls == 1 {
                    Err(RenderError::WouldBlock)
                } else {
                    Ok(())
                }
            }
        }
        let dd = DirectDraw::new(Version::V1);
        dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
            .unwrap();
        let s = dd
            .create_surface(SurfaceDesc::offscreen(2, 2, PixelFormat::Argb8888))
            .unwrap();
        let image = s.backing_image().unwrap();
        image.try_write(|b| b[0] = 31).unwrap();
        let budget = dd.available_video_memory();
        let mut cache = Cache::default();
        assert_eq!(dd.compact(&mut cache), Err(Error::WasStillDrawing));
        dd.compact(&mut cache).unwrap();
        assert_eq!(cache.calls, 2);
        assert_eq!(dd.available_video_memory(), budget);
        assert_eq!(s.backing_image().unwrap().try_read(|b| b[0]).unwrap(), 31);
    }
    #[test]
    fn class_initialization_preserves_identity_and_retries_adapter_selection() {
        let mut session = DisplaySession::default();
        let factory = session.class_factory(CLSID_DIRECTDRAW).unwrap();
        assert!(matches!(
            factory.create_instance(IID_DIRECTDRAW7, 1),
            Err(Error::NoAggregation)
        ));
        let object = factory.create_instance(IID_DIRECTDRAW7, 0).unwrap();
        let alias = object.query_interface(Version::V2.draw_iid()).unwrap();
        assert_eq!(
            object.id(),
            alias.query_interface(IID_IUNKNOWN).unwrap().id()
        );
        assert!(matches!(alias.draw(), Err(Error::NotInitialized)));
        let guid = [23; 16];
        let selector = AdapterSelector::Guid(guid);
        assert_eq!(object.initialize_draw(selector), Err(Error::InvalidAdapter));
        let mode = DisplayMode::new(3, 2, 32, 75);
        session
            .add_attached_display(guid, 33, mode, vec![mode], 128)
            .unwrap();
        alias.initialize_draw(selector).unwrap();
        let dd = alias.draw().unwrap();
        assert_eq!(
            (dd.id(), dd.version(), dd.display_mode()),
            (object.id(), Version::V2, mode)
        );
        assert_eq!(
            object.initialize_draw(selector),
            Err(Error::AlreadyInitialized)
        );
        assert_eq!(dd.initialize(selector), Err(Error::AlreadyInitialized));
        assert!(matches!(
            dd.query_draw_interface(IID_CLIPPER),
            Err(Error::NoInterface)
        ));
        let clip = session
            .class_factory(CLSID_CLIPPER)
            .unwrap()
            .create_instance(IID_IUNKNOWN, 0)
            .unwrap();
        assert!(matches!(clip.clipper(), Err(Error::NotInitialized)));
        clip.initialize_clipper(Some(&dd), 0).unwrap();
        assert_eq!(clip.clipper().unwrap().id(), clip.id());
        assert_eq!(clip.clipper().unwrap().creator_id(), Some(dd.id()));
        assert_eq!(dd.create_clipper(0, 0).unwrap().creator_id(), Some(dd.id()));
        assert_eq!(session.create_clipper(0, 0).unwrap().creator_id(), None);
        assert_eq!(
            clip.initialize_clipper(None, 0),
            Err(Error::AlreadyInitialized)
        );
        assert_eq!(
            session.create_clipper(0, 0).unwrap().initialize(None, 0),
            Err(Error::AlreadyInitialized)
        );
    }
}
