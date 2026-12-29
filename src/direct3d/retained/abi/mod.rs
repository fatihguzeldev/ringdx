//! Decoded d3drm.dll calls. The host maps each interface to a guest vtable,
//! widens arguments (float arguments carry their low 32 bits), and converts
//! errors to HRESULTs. Scene ownership stays in the retained session.
use super::*;
use crate::graphics::{PointerWidth, Renderer};
mod callbacks;
pub use callbacks::{Destruction, Movement};
mod drawing;
mod frames;
mod geometry;
mod illumination;
mod load;
mod picks;
mod progressive;
pub use progressive::ProgressiveLoad;
mod slots;
mod textures;
pub use slots::Signature;
pub use textures::ResourceName;

const IUNKNOWN: u128 = 0x0000000000000000c000000000000046;
const NOT_IMPL: Error = Error(0x80004001);
const POINTER: Error = Error(0x80004003);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Interface {
    pub object: ObjectId,
    pub class: Class,
    pub version: Version,
}

impl Interface {
    pub fn iid(self) -> [u8; 16] {
        let mut b = self.class.iids()[self.version as usize].to_be_bytes();
        guid(&mut b);
        b
    }
}

fn guid(bytes: &mut [u8; 16]) {
    bytes[..4].reverse();
    bytes[4..6].reverse();
    bytes[6..8].reverse();
}

pub enum Write<'a> {
    Bytes(u64, &'a [u8]),
    Interface(u64, Interface),
}

pub type VisualCallback = Rc<dyn Fn(ObjectId, VisualReason, &Device, &Viewport) -> Result<bool>>;

pub trait Host: xfile::Files {
    fn user_visual(&mut self, _entry: u64, _cookie: u64) -> Result<VisualCallback> {
        Err(NOT_IMPL)
    }

    /// The host captures the originating guest thread, callback and cookie.
    /// A bound callback may reenter after the originating invocation returns.
    fn movement(&mut self, _entry: u64, _cookie: u64, _version: Version) -> Result<Movement> {
        Err(NOT_IMPL)
    }
    fn destruction(&mut self, _entry: u64, _cookie: u64) -> Result<Destruction> {
        Err(NOT_IMPL)
    }
    /// Validate the DirectDraw identity and return the same logical surface.
    fn surface(&self, _driver: u64, _draw: u64, _surface: u64) -> Result<Surface> {
        Err(Error::BAD_DEVICE)
    }
    /// Publish an AddRef'd DirectDraw surface of the original object.
    fn publish_surface(&mut self, _out: u64, _surface: Surface) -> Result<()> {
        Err(Error::NO_INTERFACE)
    }
    /// Select the device used for an image's first materialization.
    fn texture_draw(&self) -> Result<crate::directdraw::DirectDraw> {
        Err(Error::BAD_DEVICE)
    }
    fn texture_resource(
        &mut self,
        _module: u64,
        _name: ResourceName,
        _kind: ResourceName,
    ) -> Result<Pixels> {
        Err(Error::FILE_NOT_FOUND)
    }
    /// Keep a stable guest D3DRMIMAGE for the object until retirement.
    fn texture_image(&mut self, _object: ObjectId, _pixels: Pixels) -> Result<u64> {
        Err(NOT_IMPL)
    }
    /// Snapshot an edited guest image. DirectDraw-backed textures share their
    /// storage and don't need an extra guest image.
    fn edited_texture(&mut self, _object: ObjectId) -> Result<Option<Pixels>> {
        Ok(None)
    }
    fn texture_downsample(
        &mut self,
        _object: ObjectId,
        _callback: u64,
        _context: u64,
    ) -> Result<TextureDownsample> {
        Err(NOT_IMPL)
    }
    fn texture_validation(
        &mut self,
        _object: ObjectId,
        _callback: u64,
        _context: u64,
    ) -> Result<TextureValidation> {
        Err(NOT_IMPL)
    }
    fn immediate(&self, _d3d: u64, _device: u64, _v2: bool) -> Result<ImmediateDevice> {
        Err(Error::BAD_DEVICE)
    }
    fn publish_immediate(&mut self, _out: u64, _device: ImmediateDevice, _v2: bool) -> Result<()> {
        Err(Error::NO_INTERFACE)
    }
    fn stream(&mut self, _address: u64) -> Result<Box<dyn std::io::Read>> {
        Err(Error::BAD_FILE)
    }
    /// Transfers one live guest texture reference on success.
    fn load_texture_callback(
        &mut self,
        _callback: u64,
        _context: u64,
        _name: &str,
        _version: Version,
    ) -> Result<u64> {
        Err(NOT_IMPL)
    }
    /// The returned signal owns a stable event registration, even if its
    /// numeric handle is closed and reused before completion.
    fn progressive_event(&mut self, _event: EventHandle) -> Result<Rc<dyn Fn(EventHandle)>> {
        Err(NOT_IMPL)
    }
    /// Enqueue a single-use continuation for a later host turn.
    fn schedule_progressive(&mut self, _load: ProgressiveLoad) -> Result<()> {
        Err(NOT_IMPL)
    }
    fn pointer_width(&self) -> PointerWidth;
    fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()>;
    fn interface(&self, address: u64) -> Result<Interface>;
    /// Resolve live views canonically. Allocate and validate all writes before
    /// publishing any bytes or bindings. Memory operations must not reenter.
    fn publish(&mut self, writes: &[Write<'_>]) -> Result<()>;
    /// Invalidate all addresses for this generation before dropping its lease.
    fn retire(&mut self, object: ObjectId);
}

fn read<const N: usize>(h: &impl Host, p: u64) -> Result<[u8; N]> {
    if p == 0 {
        return Err(POINTER);
    }
    let mut data = [0; N];
    h.read(p, &mut data)?;
    Ok(data)
}
fn read_iid(h: &impl Host, p: u64) -> Result<u128> {
    let mut bytes = read(h, p)?;
    guid(&mut bytes);
    Ok(u128::from_be_bytes(bytes))
}
fn write(h: &mut impl Host, p: u64, bytes: &[u8]) -> Result<u64> {
    if p == 0 {
        return Err(POINTER);
    }
    h.publish(&[Write::Bytes(p, bytes)])?;
    Ok(0)
}
fn write_ptr(h: &mut impl Host, p: u64, value: u64) -> Result<u64> {
    let width = match h.pointer_width() {
        PointerWidth::Bits32 => 4,
        PointerWidth::Bits64 => 8,
    };
    write(h, p, &value.to_le_bytes()[..width])
}
fn string(h: &impl Host, p: u64) -> Result<String> {
    let mut s = String::new();
    for i in 0..65536 {
        let [c] = read(h, p.checked_add(i).ok_or(POINTER)?)?;
        if c == 0 {
            return Ok(s);
        }
        s.push(char::from(c));
    }
    Err(Error::BAD_VALUE)
}
fn return_string(h: &mut impl Host, size: u64, out: u64, name: &str) -> Result<u64> {
    let available = u32::from_le_bytes(read(h, size)?);
    let mut bytes = name
        .chars()
        .map(|v| u8::try_from(v as u32).map_err(|_| Error::BAD_VALUE))
        .collect::<Result<Vec<_>>>()?;
    bytes.push(0);
    let count = (bytes.len() as u32).to_le_bytes();
    if out == 0 {
        return write(h, size, &count);
    }
    if (available as usize) < bytes.len() {
        return Err(Error::BAD_VALUE);
    }
    h.publish(&[Write::Bytes(size, &count), Write::Bytes(out, &bytes)])?;
    Ok(0)
}
fn float(v: u64) -> f32 {
    f32::from_bits(v as u32)
}

// One strong lease per externally reachable identity, shared by every view.
// The graph may keep an object alive after its last guest reference is gone.
#[derive(Clone)]
struct Lease {
    factory: Factory,
    object: Option<(Rc<Meta>, Rc<dyn Any>)>,
}
impl Lease {
    fn id(&self) -> ObjectId {
        self.object.as_ref().map_or(self.factory.id(), |x| x.0.id)
    }
    fn class(&self) -> Class {
        self.object.as_ref().map_or(Class::Factory, |x| x.0.class)
    }
    fn view(&self, iid: u128) -> Result<Interface> {
        let mut class = self.class();
        if self.object.is_some() && !is_array(class) {
            if Class::Object.iids().contains(&iid) {
                class = Class::Object
            }
            if Class::Visual.iids().contains(&iid)
                && matches!(
                    class,
                    Class::Frame
                        | Class::Mesh
                        | Class::MeshBuilder
                        | Class::ProgressiveMesh
                        | Class::Shadow
                        | Class::UserVisual
                        | Class::ClippedVisual
                )
            {
                class = Class::Visual
            }
        }
        let version = if iid == IUNKNOWN {
            Version::V1
        } else {
            Version::from_iid(class, iid)?
        };
        Ok(Interface {
            object: self.id(),
            class,
            version,
        })
    }
    fn typed<T: 'static>(&self) -> Result<Object<T>> {
        // Resolve the actual view. Factory::resolve selects a revision for
        // new objects and would map an existing Viewport2 back to Viewport1.
        let (_, entry) = self.object.as_ref().ok_or(Error::BAD_OBJECT)?;
        let value = entry
            .clone()
            .downcast::<Entry<T>>()
            .map_err(|_| Error::BAD_TYPE)?;
        Ok(Object(value, self.factory.version))
    }
}

impl<T: 'static> From<&Object<T>> for Lease {
    fn from(obj: &Object<T>) -> Self {
        Self {
            factory: obj.factory(),
            object: Some((obj.0.meta.clone(), obj.0.clone())),
        }
    }
}

fn is_array(c: Class) -> bool {
    matches!(
        c,
        Class::ObjectArray
            | Class::DeviceArray
            | Class::ViewportArray
            | Class::FrameArray
            | Class::VisualArray
            | Class::LightArray
            | Class::PickedArray
            | Class::FaceArray
            | Class::AnimationArray
            | Class::Picked2Array
    )
}
#[derive(Default)]
pub struct Process {
    callbacks: RefCell<Vec<callbacks::Registration>>,
    live: RefCell<BTreeMap<ObjectId, (Lease, u32)>>,
}
impl Process {
    /// d3drm.dll!Direct3DRMCreate
    pub fn direct3drm_create(&self, h: &mut impl Host, out: u64) -> Result<u64> {
        self.publish(
            h,
            out,
            Lease {
                factory: direct3drm_create()?,
                object: None,
            },
            IUNKNOWN,
        )
    }
    fn publish(&self, h: &mut impl Host, out: u64, lease: Lease, iid: u128) -> Result<u64> {
        if out == 0 {
            return Err(POINTER);
        }
        let view = lease.view(iid)?;
        let mut live = self.live.borrow_mut();
        let count = live
            .get(&view.object)
            .map_or(0, |e| e.1)
            .checked_add(1)
            .ok_or(Error::BAD_ALLOC)?;
        h.publish(&[Write::Interface(out, view)])?;
        live.insert(view.object, (lease, count));
        Ok(0)
    }
    fn give<T: 'static>(&self, h: &mut impl Host, out: u64, obj: &Object<T>) -> Result<u64> {
        self.publish(
            h,
            out,
            obj.into(),
            obj.class().iids()[obj.version() as usize],
        )
    }
    fn lookup(&self, h: &impl Host, p: u64) -> Result<(Interface, Lease)> {
        let view = h.interface(p)?;
        let mut lease = self
            .live
            .borrow()
            .get(&view.object)
            .ok_or(Error::BAD_OBJECT)?
            .0
            .clone();
        let iid = *view
            .class
            .iids()
            .get(view.version as usize)
            .ok_or(Error::BAD_OBJECT)?;
        if lease.view(iid)? != view {
            return Err(Error::BAD_OBJECT);
        }
        lease.factory.version = if view.class == lease.class() {
            view.version
        } else {
            Version::V1
        };
        Ok((view, lease))
    }
    fn get<T: 'static>(&self, h: &impl Host, p: u64) -> Result<Object<T>> {
        self.lookup(h, p)?.1.typed()
    }
    fn release(&self, h: &mut impl Host, id: ObjectId) -> Result<u64> {
        let old = {
            let mut live = self.live.borrow_mut();
            let (_, count) = live.get_mut(&id).ok_or(Error::BAD_OBJECT)?;
            *count -= 1;
            if *count != 0 {
                return Ok((*count).into());
            }
            live.remove(&id)
        };
        h.retire(id);
        drop(old);
        Ok(0)
    }
    /// Arguments exclude 'this'. Return raw integral/float bits on success.
    pub fn invoke(
        &self,
        h: &mut impl Host,
        renderer: &mut impl Renderer,
        this: u64,
        slot: usize,
        args: &[u64],
    ) -> Result<u64> {
        let (view, lease) = self.lookup(h, this)?;
        if view
            .signature(slot)
            .is_none_or(|sig| sig.arguments as usize != args.len())
        {
            return Err(Error::BAD_VALUE);
        }
        match (slot, args) {
            (0, &[iid, out]) => {
                let iid = read_iid(h, iid)?;
                return self.publish(h, out, lease, iid);
            }
            (1, _) => {
                let mut live = self.live.borrow_mut();
                let (_, count) = live.get_mut(&view.object).ok_or(Error::BAD_OBJECT)?;
                *count = count.checked_add(1).ok_or(Error::BAD_ALLOC)?;
                return Ok((*count).into());
            }
            (2, _) => return self.release(h, view.object),
            _ => {}
        }
        let f = &lease.factory;
        if view.class == Class::Factory {
            return self.factory(h, f, slot, args);
        }
        if matches!(view.class, Class::PickedArray | Class::Picked2Array) {
            return self.pick_result(h, &lease, slot, args);
        }
        if is_array(view.class) {
            let array = lease.typed::<Vec<Lease>>()?;
            let data = array.data();
            return match (slot, args) {
                (3, _) => Ok(data.len() as u64),
                (4, &[i, out]) => self.publish(
                    h,
                    out,
                    data.get(i as usize).ok_or(Error::BAD_VALUE)?.clone(),
                    if view.class == Class::VisualArray {
                        Class::Visual.iids()[0]
                    } else {
                        IUNKNOWN
                    },
                ),
                _ => Err(NOT_IMPL),
            };
        }
        if slot < 11 || view.class == Class::Object {
            return self.object(h, &lease, view, slot, args);
        }
        match view.class {
            Class::Animation => self.animation(h, &lease.typed()?, slot, args),
            Class::AnimationSet => self.animation_set(h, &lease.typed()?, slot, args),
            Class::MeshBuilder => self.builder(h, &lease.typed()?, slot, args),
            Class::Face => self.face(h, &lease.typed()?, slot, args),
            Class::Light => illumination::light(&lease.typed()?, slot, args),
            Class::Shadow => self.shadow(h, &lease.typed()?, slot, args),
            Class::ClippedVisual => self.clipped(h, &lease.typed()?, slot, args),
            Class::Material => self.material(h, &lease.typed()?, slot, args),
            Class::Frame => self.frame(h, &lease.typed()?, slot, args),
            Class::ProgressiveMesh => self.progressive(h, &lease.typed()?, slot, args),
            Class::Texture => self.texture(h, renderer, &lease.typed()?, slot, args),
            Class::Device => self.device(h, &lease.typed()?, slot, args),
            Class::Viewport => self.viewport(h, renderer, &lease.typed()?, slot, args),
            _ => Err(NOT_IMPL),
        }
    }

    fn factory(&self, h: &mut impl Host, f: &Factory, slot: usize, a: &[u64]) -> Result<u64> {
        match (slot, a) {
            (4, &[parent, out]) => {
                let parent: Option<Frame> =
                    (parent != 0).then(|| self.get(h, parent)).transpose()?;
                if let Some(p) = &parent {
                    f.owns(p)?;
                    p.reserve_children(1)?;
                }
                let child = f.create_frame(None)?;
                self.give(h, out, &child)?;
                // Newly allocated, detached, from this session and pre-reserved.
                if let Some(p) = parent {
                    p.attach_new(&child)
                }
            }
            (5, &[out]) => return self.give(h, out, &f.create_mesh()?),
            (6, &[out]) => return self.give(h, out, &f.create_mesh_builder()?),
            (8, &[out]) => return self.give(h, out, &f.create_animation(None)?),
            (9, &[out]) => return self.give(h, out, &f.create_animation_set()?),
            (11 | 12, _) => return self.new_light(h, f, a),
            (19, &[mesh, light, x, y, z, a, b, c, out]) => {
                let anchor = [x, y, z].map(float);
                let eq = illumination::equation(anchor, [a, b, c].map(float))?;
                let obj = f.create_shadow(&self.get(h, mesh)?, &self.get(h, light)?, eq)?;
                obj.edit().local_anchor = Some(anchor);
                if f.version() != Version::V3 {
                    return self.publish(h, out, (&obj).into(), Class::Visual.iids()[0]);
                }
                return self.give(h, out, &obj);
            }
            (38, &[mesh, out]) => {
                return self.give(h, out, &f.create_clipped_visual(&self.get(h, mesh)?)?);
            }
            (13, &[power, out]) => {
                return self.give(
                    h,
                    out,
                    &f.create_material(crate::direct3d::Material {
                        power: float(power),
                        ..Default::default()
                    })?,
                );
            }
            (10 | 23 | 24, _) => return self.new_texture(h, f, slot, a),
            (14, &[w, height, out]) => {
                return self.give(h, out, &f.create_device(w as u32, height as u32)?);
            }
            (15, &[guid, draw, surface, out]) | (15, &[guid, draw, surface, 0, out]) => {
                let surface = h.surface(guid, draw, surface)?;
                return self.give(h, out, &f.device_from_surface(&surface)?);
            }
            (16, &[d3d, immediate, out]) => {
                let immediate = h.immediate(d3d, immediate, f.version() != Version::V1)?;
                return self.give(h, out, &f.device_from_immediate(immediate)?);
            }
            (18, &[surface, out]) => {
                let surface = h.surface(0, 0, surface)?;
                return self.give(h, out, &f.texture_from_surface(&surface)?);
            }
            (20, &[device, camera, x, y, w, height, out]) => {
                let rect = crate::direct3d::Viewport {
                    x: x as u32,
                    y: y as u32,
                    ..crate::direct3d::Viewport::full(w as u32, height as u32)
                };
                let view = f.create_viewport(&self.get(h, device)?, &self.get(h, camera)?, rect)?;
                return self.give(h, out, &view);
            }
            (22, &[entry, cookie, out]) => {
                if entry == 0 {
                    return Err(Error::BAD_VALUE);
                }
                let invoke = h.user_visual(entry, cookie)?;
                let obj = f.object_with_id(Class::UserVisual, |id| {
                    Rc::new(move |reason, _frame: &Frame, v: &Viewport| {
                        let device = v.device().query_interface(Class::Device.iids()[0])?;
                        let view = v.query_interface(Class::Viewport.iids()[0])?;
                        invoke(id, reason, &device, &view)
                    }) as UserCallback
                })?;
                return self.give(h, out, &obj);
            }
            (30, &[out]) => {
                let list = f
                    .objects::<DeviceData>()
                    .iter()
                    .map(Lease::from)
                    .collect::<Vec<_>>();
                return self.give(h, out, &f.object(Class::DeviceArray, list)?);
            }
            (31, &[name, out]) => {
                let id = f.named(&string(h, name)?)?;
                let (m, e) = f
                    .session
                    .objects
                    .borrow()
                    .get(&id)
                    .cloned()
                    .ok_or(Error::NOT_FOUND)?;
                let lease = Lease {
                    factory: f.clone(),
                    object: Some((
                        m.upgrade().ok_or(Error::NOT_FOUND)?,
                        e.upgrade().ok_or(Error::NOT_FOUND)?,
                    )),
                };
                return self.publish(h, out, lease, Class::Object.iids()[0]);
            }
            (33, &[source, object, _, 0, flags, 0, _, callback, context, parent])
                if parent != 0 =>
            {
                let parent: Frame = self.get(h, parent)?;
                f.owns(&parent)?;
                self.load_frame(
                    h,
                    &parent,
                    source,
                    object,
                    flags as u32,
                    load::Callback::new(callback, context, f.version()),
                )?
            }
            (34, &[delta]) => f.tick(float(delta))?,
            (35, &[out]) => return self.give(h, out, &f.create_progressive_mesh()?),
            (36, &[guid, out]) => {
                let client = f.register_client(read_iid(h, guid)?)?;
                if let Err(e) = write(h, out, &client.0.to_le_bytes()) {
                    f.unregister_client(client)?;
                    return Err(e);
                }
            }
            (37, &[client]) => f.unregister_client(Client(client as u32))?,
            (39, &[v]) => f.set_options(v as u32)?,
            (40, &[out]) => return write(h, out, &f.options().to_le_bytes()),
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }

    fn object(
        &self,
        h: &mut impl Host,
        l: &Lease,
        v: Interface,
        slot: usize,
        args: &[u64],
    ) -> Result<u64> {
        let m = &l.object.as_ref().ok_or(Error::BAD_OBJECT)?.0;
        let object2 = v.class == Class::Object && v.version == Version::V2;
        match (object2, slot, args) {
            (false, 3, &[0, iid, out]) | (true, 4, &[0, iid, out]) => {
                let iid = read_iid(h, iid)?;
                let clone = match m.class {
                    Class::Frame => Lease::from(&l.typed::<FrameData>()?.clone_frame()?),
                    Class::ProgressiveMesh => {
                        Lease::from(&l.typed::<ProgressiveData>()?.duplicate()?)
                    }
                    _ => return Err(NOT_IMPL),
                };
                return self.publish(h, out, clone, iid);
            }
            (false, 4, &[cb, cookie]) | (true, 3, &[cb, cookie]) => {
                if cb == 0 {
                    return Err(Error::BAD_VALUE);
                }
                let target = h.destruction(cb, cookie)?;
                let id = m.on_destroy(target)?;
                self.register(m, callbacks::Event::Destroy, cb, cookie, id)
            }
            (_, 5, &[cb, cookie]) => {
                let id = self.unregister(m, callbacks::Event::Destroy, cb, cookie)?;
                m.remove_destroy_callback(id)?
            }
            (false, 6, &[v]) => {
                m.app.set(v as u32);
                m.touch()
            }
            (false, 7, _) => return Ok(m.app.get().into()),
            (false, 8, &[p]) | (true, 10, &[p]) => {
                *m.name.borrow_mut() = if p == 0 { String::new() } else { string(h, p)? };
                m.touch()
            }
            (false, 9, &[size, p]) | (true, 8, &[size, p]) => {
                return return_string(h, size, p, &m.name.borrow());
            }
            (false, 10, &[size, p]) => return return_string(h, size, p, &format!("{:?}", m.class)),
            (true, 6, &[client, p]) => {
                let client = Client(client as u32);
                l.factory.client_guid(client)?;
                return write_ptr(h, p, m.data.borrow().get(&client).copied().unwrap_or(0));
            }
            (true, 7, &[out]) => {
                return self.publish(
                    h,
                    out,
                    Lease {
                        factory: l.factory.clone(),
                        object: None,
                    },
                    IUNKNOWN,
                );
            }
            (true, 9, &[client, cookie, 0]) => {
                let client = Client(client as u32);
                l.factory.client_guid(client)?;
                m.data.borrow_mut().insert(client, cookie);
                m.touch()
            }
            (true, 11, &[0, p]) => return write(h, p, &m.age.get().to_le_bytes()),
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }
}
