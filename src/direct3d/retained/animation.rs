use super::*;
use std::collections::BTreeSet;
pub type Animation = Object<AnimationData>;
pub type AnimationSet = Object<AnimationList>;
pub struct AnimationList(Vec<Animation>);
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyValue {
    Rotation(Quaternion),
    Scale(Vec3),
    Position(Vec3),
}
impl KeyValue {
    fn kind(self) -> usize {
        match self {
            Self::Rotation(_) => 0,
            Self::Scale(_) => 1,
            Self::Position(_) => 2,
        }
    }
    fn checked(self) -> Result<Self> {
        match self {
            Self::Rotation(q) => Ok(Self::Rotation(q.unit()?)),
            Self::Scale(v) | Self::Position(v) if v.into_iter().all(f32::is_finite) => Ok(self),
            _ => Err(Error::BAD_VALUE),
        }
    }
    fn vector(self) -> Vec3 {
        match self {
            Self::Rotation(q) => q.v,
            Self::Position(v) | Self::Scale(v) => v,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    pub id: u32,
    pub time: f32,
    pub value: KeyValue,
}
type Track = BTreeMap<u32, Key>;
pub struct AnimationData {
    frame: Option<Frame>,
    tracks: [Track; 3],
    ids: BTreeMap<u32, (usize, u32)>,
    options: u32,
    time: f32,
}
type MoveCallback = dyn Fn(&Frame, f32) -> Result<()>;

#[derive(Clone)]
pub(super) struct Move {
    id: u32,
    post: bool,
    callback: Rc<MoveCallback>,
}

impl Quaternion {
    pub fn slerp(self, to: Self, k: f32) -> Result<Self> {
        let a = self.unit()?;
        let mut b = to.unit()?;
        let mut cosine = a.s * b.s + dot(a.v, b.v);
        if cosine < 0. {
            b.s = -b.s;
            b.v = b.v.map(|x| -x);
            cosine = -cosine
        }
        let (x, y) = if cosine > 0.9995 {
            (1. - k, k)
        } else {
            let t = cosine.acos();
            (((1. - k) * t).sin() / t.sin(), (k * t).sin() / t.sin())
        };
        Self {
            s: a.s * x + b.s * y,
            v: std::array::from_fn(|i| a.v[i] * x + b.v[i] * y),
        }
        .unit()
    }
}
fn time_bits(t: f32) -> Result<u32> {
    if !t.is_finite() || t < 0. {
        return Err(Error::BAD_VALUE);
    }
    Ok(if t == 0. { 0 } else { t.to_bits() })
}
fn evaluate(track: &Track, t: f32, spline: bool) -> Result<Option<KeyValue>> {
    let bits = time_bits(t)?;
    let mut left = track.range(..=bits).rev();
    let mut right = track.range((std::ops::Bound::Excluded(bits), std::ops::Bound::Unbounded));
    let Some((_, a)) = left.next() else {
        return Ok(right.next().map(|(_, key)| key.value));
    };
    let Some((_, b)) = right.next() else {
        return Ok(Some(a.value));
    };
    let k = (t - a.time) / (b.time - a.time);
    if let (KeyValue::Rotation(a), KeyValue::Rotation(b)) = (a.value, b.value) {
        return Ok(Some(KeyValue::Rotation(a.slerp(b, k)?)));
    }
    let p = a.value.vector();
    let q = b.value.vector();
    let out = if spline {
        let l = left.next().map_or(p, |(_, key)| key.value.vector());
        let r = right.next().map_or(q, |(_, key)| key.value.vector());
        std::array::from_fn(|i| {
            let (l, p, q, r) = (l[i], p[i], q[i], r[i]);
            0.5 * (2. * p
                + k * (q - l + k * (2. * l - 5. * p + 4. * q - r + k * (-l + 3. * p - 3. * q + r))))
        })
    } else {
        std::array::from_fn(|i| p[i] * (1. - k) + q[i] * k)
    };
    Ok(Some(if a.value.kind() == 1 {
        KeyValue::Scale(out)
    } else {
        KeyValue::Position(out)
    }))
}
impl Factory {
    pub fn create_animation(&self, frame: Option<&Frame>) -> Result<Animation> {
        if let Some(f) = frame {
            self.owns(f)?
        }
        self.object(
            Class::Animation,
            AnimationData {
                frame: frame.cloned(),
                tracks: Default::default(),
                ids: Default::default(),
                options: 5,
                time: 0.,
            },
        )
    }
    pub fn create_animation_set(&self) -> Result<AnimationSet> {
        self.object(Class::AnimationSet, AnimationList(vec![]))
    }
    pub fn tick(&self, delta: f32) -> Result<()> {
        time_bits(delta)?;
        let mut seen = BTreeSet::new();
        let mut animations = vec![];
        for set in self.objects::<AnimationList>() {
            animations.extend(set.animations())
        }
        animations.extend(self.objects::<AnimationData>());
        for animation in animations {
            if seen.insert(animation.id()) {
                let time = animation.data().time + delta;
                animation.set_time(time)?
            }
        }
        let roots = self
            .objects::<FrameData>()
            .into_iter()
            .filter(|f| f.parent().is_none())
            .collect();
        move_frames(roots, delta)
    }
}
impl Animation {
    pub fn options(&self) -> u32 {
        self.data().options
    }
    pub fn delete_time(&self, time: f32) -> Result<()> {
        let bits = time_bits(time)?;
        let mut d = self.edit();
        let mut found = false;
        for i in 0..d.tracks.len() {
            if let Some(key) = d.tracks[i].remove(&bits) {
                d.ids.remove(&key.id);
                found = true;
            }
        }
        if !found {
            return Err(Error::NO_SUCH_KEY);
        }
        self.touch();
        Ok(())
    }
    pub fn frame(&self) -> Option<Frame> {
        self.data().frame.clone()
    }
    pub fn set_frame(&self, frame: Option<&Frame>) -> Result<()> {
        if let Some(f) = frame {
            self.factory().owns(f)?
        }
        let old = std::mem::replace(&mut self.edit().frame, frame.cloned());
        self.touch();
        drop(old);
        Ok(())
    }
    pub fn set_options(&self, options: u32) -> Result<()> {
        if options & !63 != 0 || options & 3 == 3 || options & 12 == 12 {
            return Err(Error::BAD_VALUE);
        }
        self.edit().options = options;
        self.touch();
        Ok(())
    }
    pub fn add_key(&self, time: f32, value: KeyValue) -> Result<u32> {
        let bits = time_bits(time)?;
        let value = value.checked()?;
        let kind = value.kind();
        let mut d = self.edit();
        let id = match d.tracks[kind].get(&bits) {
            Some(old) => old.id,
            None => token()?,
        };
        d.tracks[kind].insert(bits, Key { id, time, value });
        d.ids.insert(id, (kind, bits));
        self.touch();
        Ok(id)
    }
    pub fn key(&self, id: u32) -> Result<Key> {
        let d = self.data();
        let &(kind, bits) = d.ids.get(&id).ok_or(Error::NO_SUCH_KEY)?;
        Ok(d.tracks[kind][&bits])
    }
    pub fn keys(&self) -> Vec<Key> {
        let mut keys: Vec<_> = self
            .data()
            .tracks
            .iter()
            .flat_map(|t| t.values().copied())
            .collect();
        keys.sort_by_key(|k| (k.time.to_bits(), k.id));
        keys
    }
    pub fn delete_key(&self, id: u32) -> Result<()> {
        let mut d = self.edit();
        let (kind, bits) = d.ids.remove(&id).ok_or(Error::NO_SUCH_KEY)?;
        d.tracks[kind].remove(&bits);
        self.touch();
        Ok(())
    }
    pub fn modify_key(&self, key: Key) -> Result<()> {
        let old = self.key(key.id)?;
        if old.value.kind() != key.value.kind() {
            return Err(Error::INCOMPATIBLE_KEY);
        }
        let bits = time_bits(key.time)?;
        let value = key.value.checked()?;
        let kind = value.kind();
        let mut d = self.edit();
        d.tracks[kind].remove(&time_bits(old.time)?);
        if let Some(displaced) = d.tracks[kind].insert(bits, Key { value, ..key }) {
            d.ids.remove(&displaced.id);
        }
        d.ids.insert(key.id, (kind, bits));
        self.touch();
        Ok(())
    }
    pub fn set_time(&self, time: f32) -> Result<()> {
        time_bits(time)?;
        let mut d = self.edit();
        if let Some(frame) = &d.frame {
            let end = d
                .tracks
                .iter()
                .filter_map(|t| t.last_key_value().map(|(_, k)| k.time))
                .fold(0., f32::max);
            let t = if d.options & 2 != 0 && end > 0. {
                time % end
            } else {
                time
            };
            let mut m = frame.local_matrix();
            if d.options & 48 != 32 {
                let q = evaluate(&d.tracks[0], t, false)?;
                let scale = evaluate(&d.tracks[1], t, false)?;
                if q.is_some() || scale.is_some() {
                    let rot = if let Some(KeyValue::Rotation(q)) = q {
                        Some(q.matrix()?)
                    } else {
                        None
                    };
                    for i in 0..3 {
                        let v = [m[i][0], m[i][1], m[i][2]];
                        let len = scale.map_or_else(|| dot(v, v).sqrt(), |v| v.vector()[i]);
                        let unit =
                            rot.map_or_else(|| normalize(v), |r| [r[i][0], r[i][1], r[i][2]]);
                        m[i][..3].copy_from_slice(&unit.map(|v| v * len));
                    }
                }
            }
            if d.options & 48 != 16
                && let Some(p) = evaluate(&d.tracks[2], t, d.options & 8 != 0)?
            {
                m[3][..3].copy_from_slice(&p.vector())
            }
            frame.set_transform(m, Combine::Replace)?;
        }
        d.time = time;
        self.touch();
        Ok(())
    }
}
impl AnimationSet {
    pub fn add(&self, animation: &Animation) -> Result<()> {
        self.factory().owns(animation)?;
        let mut set = self.edit();
        if set.0.contains(animation) {
            return Err(Error::ELEMENT_IN_USE);
        }
        set.0.try_reserve(1)?;
        set.0.push(animation.clone());
        self.touch();
        Ok(())
    }
    pub fn animations(&self) -> Vec<Animation> {
        self.data().0.clone()
    }
    pub fn remove(&self, a: &Animation) -> Result<()> {
        let mut set = self.edit();
        let i = set.0.iter().position(|b| b == a).ok_or(Error::NOT_FOUND)?;
        set.0.remove(i);
        self.touch();
        Ok(())
    }
    pub fn set_time(&self, time: f32) -> Result<()> {
        for a in self.animations() {
            a.set_time(time)?
        }
        Ok(())
    }
}
impl Frame {
    pub fn on_move(
        &self,
        post: bool,
        callback: impl Fn(&Frame, f32) -> Result<()> + 'static,
    ) -> Result<u32> {
        let id = token()?;
        self.edit().moves.push(Move {
            id,
            post,
            callback: Rc::new(callback),
        });
        Ok(id)
    }
    pub fn remove_move(&self, id: u32) -> Result<()> {
        let i = self
            .data()
            .moves
            .iter()
            .position(|m| m.id == id)
            .ok_or(Error::NOT_FOUND)?;
        let old = self.edit().moves.remove(i);
        drop(old);
        Ok(())
    }
    pub fn move_by(&self, delta: f32) -> Result<()> {
        time_bits(delta)?;
        move_frames(vec![self.clone()], delta)
    }
}
fn move_frames(roots: Vec<Frame>, delta: f32) -> Result<()> {
    let mut stack: Vec<_> = roots.into_iter().rev().map(|f| (f, false)).collect();
    let mut calls = vec![];
    while let Some((frame, post)) = stack.pop() {
        for m in &frame.data().moves {
            if m.post == post {
                calls.push((frame.clone(), m.callback.clone()))
            }
        }
        if !post {
            stack.push((frame.clone(), true));
            stack.extend(frame.children().into_iter().rev().map(|f| (f, false)))
        }
    }
    for (frame, cb) in calls {
        cb(&frame, delta)?
    }
    Ok(())
}
