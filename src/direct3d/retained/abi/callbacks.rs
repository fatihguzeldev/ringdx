use super::*;

pub type Movement = Rc<dyn Fn(&Frame, f32) -> Result<()>>;
pub type Destruction = Box<dyn FnOnce(ObjectId, u32)>;

#[derive(PartialEq)]
pub(super) enum Event {
    Move,
    Destroy,
}
pub(super) struct Registration {
    owner: Weak<Meta>,
    event: Event,
    entry: u64,
    cookie: u64,
    token: u32,
}

fn decode(bytes: [u8; 32]) -> Result<Key> {
    let [size, kind, time, id, a, b, c, d] =
        std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..][..4].try_into().unwrap()));
    if size != 32 {
        return Err(Error::BAD_VALUE);
    }
    let value = match kind {
        1 => KeyValue::Rotation(Quaternion {
            s: f32::from_bits(a),
            v: [b, c, d].map(f32::from_bits),
        }),
        2 => KeyValue::Scale([a, b, c].map(f32::from_bits)),
        3 => KeyValue::Position([a, b, c].map(f32::from_bits)),
        _ => return Err(Error::INCOMPATIBLE_KEY),
    };
    Ok(Key {
        id,
        time: f32::from_bits(time),
        value,
    })
}
fn encode(key: Key) -> [[u8; 4]; 8] {
    let (kind, a) = match key.value {
        KeyValue::Rotation(Quaternion { s, v: [x, y, z] }) => (1, [s, x, y, z]),
        KeyValue::Scale([x, y, z]) => (2, [x, y, z, 0.]),
        KeyValue::Position([x, y, z]) => (3, [x, y, z, 0.]),
    };
    let [x, y, z, w] = a.map(f32::to_bits);
    [32, kind, key.time.to_bits(), key.id, x, y, z, w].map(u32::to_le_bytes)
}

impl Process {
    pub(super) fn register(&self, m: &Rc<Meta>, event: Event, entry: u64, cookie: u64, token: u32) {
        let mut list = self.callbacks.borrow_mut();
        list.retain(|v| v.owner.strong_count() != 0);
        list.push(Registration {
            owner: Rc::downgrade(m),
            event,
            entry,
            cookie,
            token,
        });
    }
    pub(super) fn unregister(
        &self,
        m: &Rc<Meta>,
        event: Event,
        entry: u64,
        cookie: u64,
    ) -> Result<u32> {
        let mut list = self.callbacks.borrow_mut();
        let index = list
            .iter()
            .position(|v| {
                v.event == event
                    && v.entry == entry
                    && v.cookie == cookie
                    && v.owner.as_ptr() == Rc::as_ptr(m)
            })
            .ok_or(Error::NOT_FOUND)?;
        Ok(list.remove(index).token)
    }
    pub(super) fn animation(
        &self,
        h: &mut impl Host,
        anim: &Animation,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        match (slot, a) {
            (11, &[flags]) => anim.set_options(flags as u32)?,
            (12, &[time, p]) => {
                let [s, x, y, z] = frames::floats(h, p)?;
                anim.add_key(
                    float(time),
                    KeyValue::Rotation(Quaternion { s, v: [x, y, z] }),
                )?;
            }
            (13 | 14, &[time, x, y, z]) => {
                let v = [x, y, z].map(float);
                anim.add_key(
                    float(time),
                    if slot == 13 {
                        KeyValue::Position(v)
                    } else {
                        KeyValue::Scale(v)
                    },
                )?;
            }
            (15, &[time]) => anim.delete_time(float(time))?,
            (16, &[p]) => anim.set_frame((p != 0).then(|| self.get(h, p)).transpose()?.as_ref())?,
            (17, &[time]) => anim.set_time(float(time))?,
            (18, _) => return Ok(anim.options().into()),
            (19, &[out]) => {
                return match anim.frame() {
                    Some(f) => self.publish(h, out, Lease::from(&f), Class::Frame.iids()[2]),
                    None => write_ptr(h, out, 0),
                };
            }
            (20, &[id]) => anim.delete_key(id as u32)?,
            (21 | 22, &[p]) => {
                let key = decode(read(h, p)?)?;
                if slot == 22 {
                    anim.modify_key(key)?
                } else {
                    anim.add_key(key.time, key.value)?;
                }
            }
            (23, &[lo, hi, count, out]) => {
                let (lo, hi) = (float(lo), float(hi));
                if !lo.is_finite() || !hi.is_finite() || lo > hi {
                    return Err(Error::BAD_VALUE);
                }
                let mut keys = anim.keys();
                keys.retain(|k| (lo..=hi).contains(&k.time));
                let n = keys.len() as u32;
                if out == 0 {
                    return write(h, count, &n.to_le_bytes());
                }
                if u32::from_le_bytes(read(h, count)?) < n {
                    return Err(Error::BAD_VALUE);
                }
                let values = keys.into_iter().map(encode).collect::<Vec<_>>();
                h.publish(&[
                    Write::Bytes(count, &n.to_le_bytes()),
                    Write::Bytes(out, values.as_flattened().as_flattened()),
                ])?;
            }
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }
    pub(super) fn animation_set(
        &self,
        h: &mut impl Host,
        set: &AnimationSet,
        slot: usize,
        a: &[u64],
    ) -> Result<u64> {
        match (slot, a) {
            (11, &[p]) => set.add(&self.get(h, p)?)?,
            (13, &[p]) => set.remove(&self.get(h, p)?)?,
            (14, &[t]) => set.set_time(float(t))?,
            (15, &[out]) => {
                let list = set.animations().iter().map(Lease::from).collect::<Vec<_>>();
                return self.give(h, out, &set.factory().object(Class::AnimationArray, list)?);
            }
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }
}
