//! Versioned sprite columns. Reproject only affected pages, then snapshot the
//! packed spans into the current draw transaction in submission order.
use super::{
    Bitmap, Color, Device, Error, Interpolation, Matrix, Rect, RenderTarget, Result,
    brush::{Ink, premultiply},
    target::Projection,
};
use crate::graphics::overlay::Quad;
use std::{cell::RefCell, rc::Rc};

const PAGE: usize = 256;
// A broadcast source can describe billions of rows in 16 bytes. Even the
// packed draw alone must fit one addressable Wasm allocation.
pub(crate) const MAX_SPRITES: usize = i32::MAX as usize / size_of::<Quad>();
const UNCLAMPED: u32 = 8;
pub const FULL_SOURCE: [u32; 4] = [0, 0, u32::MAX, u32::MAX];

/// Strides are byte distances. Zero broadcasts the first value.
#[derive(Clone, Copy)]
pub enum Column<'a, T> {
    Values(&'a [T]),
    Strided { bytes: &'a [u8], stride: u32 },
}

#[derive(Default, Clone, Copy)]
pub struct SpriteColumns<'a> {
    pub destinations: Option<Column<'a, Rect>>,
    pub sources: Option<Column<'a, [u32; 4]>>,
    pub colors: Option<Column<'a, Color>>,
    pub transforms: Option<Column<'a, Matrix>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sprite {
    pub destination: Rect,
    pub source: [u32; 4],
    pub color: Color,
    pub transform: Matrix,
}

trait Property: Copy {
    fn decode(bytes: &[u8]) -> Self;
    fn valid(self) -> bool;
}
fn words<const N: usize>(bytes: &[u8]) -> [u32; N] {
    std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..][..4].try_into().unwrap()))
}
impl Property for [f32; 4] {
    fn decode(bytes: &[u8]) -> Self {
        words(bytes).map(f32::from_bits)
    }
    fn valid(self) -> bool {
        self.into_iter().all(f32::is_finite)
    }
}
impl Property for [u32; 4] {
    fn decode(bytes: &[u8]) -> Self {
        words(bytes)
    }
    fn valid(self) -> bool {
        self[0] <= self[2] && self[1] <= self[3]
    }
}
impl Property for Matrix {
    fn decode(bytes: &[u8]) -> Self {
        Self(words(bytes).map(f32::from_bits))
    }
    fn valid(self) -> bool {
        self.0.into_iter().all(f32::is_finite)
    }
}

fn read<T: Property>(column: Option<Column<'_, T>>, n: usize) -> Result<Option<Vec<T>>> {
    let Some(column) = column else {
        return Ok(None);
    };
    let mut values = Vec::new();
    let size = size_of::<T>();
    match column {
        Column::Values(slice) => {
            let data = slice.get(..n).ok_or(Error::INVALID_ARGUMENT)?;
            values
                .try_reserve_exact(n)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            values.extend_from_slice(data);
        }
        Column::Strided { bytes, stride } => {
            let step = stride as usize;
            if n > 0
                && (n - 1)
                    .checked_mul(step)
                    .and_then(|offset| offset.checked_add(size))
                    .is_none_or(|end| end > bytes.len())
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            values
                .try_reserve_exact(n)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            values.extend((0..n).map(|i| T::decode(&bytes[i * step..][..size])));
        }
    }
    if values.iter().any(|v| !v.valid()) {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(Some(values))
}

#[derive(Clone, Copy, PartialEq)]
struct View {
    projection: Projection,
    world: Matrix,
    size: [u32; 2],
    paint: u32,
}

struct Page {
    view: View,
    offsets: Vec<u16>,
    quads: Vec<Quad>,
}

#[derive(Default, Clone)]
struct Storage {
    destinations: Rc<Vec<Rect>>,
    sources: Rc<Vec<[u32; 4]>>,
    colors: Rc<Vec<Color>>,
    transforms: Rc<Vec<Matrix>>,
    pages: Vec<Option<Rc<Page>>>,
    packed: u64,
}

fn reserve<T>(column: &mut Vec<T>, needed: usize) -> Result<()> {
    column
        .try_reserve(needed.saturating_sub(column.len()))
        .map_err(|_| Error::OUT_OF_MEMORY)
}

// A command-list snapshot shares untouched columns and projected pages.
// Detach only a column actually changed by this edit, before committing any row.
fn prepare<T: Copy>(
    column: &mut Rc<Vec<T>>,
    end: usize,
    changed: bool,
) -> Result<Option<&mut Vec<T>>> {
    if !changed && end <= column.len() {
        return Ok(None);
    }
    if Rc::get_mut(column).is_none() {
        let mut owned = Vec::new();
        reserve(&mut owned, end.max(column.len()))?;
        owned.extend_from_slice(column);
        *column = Rc::new(owned);
    }
    let data = Rc::get_mut(column).unwrap();
    reserve(data, end)?;
    Ok(Some(data))
}

fn update<T: Copy>(
    column: Option<&mut Vec<T>>,
    start: usize,
    end: usize,
    data: Option<Vec<T>>,
    default: T,
) {
    let Some(column) = column else { return };
    if column.len() < end {
        column.resize(end, default);
    }
    if let Some(data) = data {
        column[start..end].copy_from_slice(&data);
    }
}

impl Storage {
    fn change(
        &mut self,
        start: usize,
        count: u32,
        columns: SpriteColumns<'_>,
        append: bool,
    ) -> Result<()> {
        let n = count as usize;
        let end = start
            .checked_add(n)
            .filter(|&e| e <= u32::MAX as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if !append && end > self.destinations.len()
            || append && n != 0 && columns.destinations.is_none()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if n == 0 {
            return Ok(());
        }
        if end > MAX_SPRITES {
            return Err(Error::OUT_OF_MEMORY);
        }
        let dest = read(columns.destinations, n)?;
        let src = read(columns.sources, n)?;
        let colors = read(columns.colors, n)?;
        let transforms = read(columns.transforms, n)?;
        let pages = end.div_ceil(PAGE);
        let d = prepare(&mut self.destinations, end, dest.is_some())?;
        let s = prepare(&mut self.sources, end, src.is_some())?;
        let c = prepare(&mut self.colors, end, colors.is_some())?;
        let t = prepare(&mut self.transforms, end, transforms.is_some())?;
        reserve(&mut self.pages, pages)?;
        update(d, start, end, dest, [0.; 4]);
        update(s, start, end, src, FULL_SOURCE);
        update(c, start, end, colors, [1.; 4]);
        update(t, start, end, transforms, Matrix::IDENTITY);
        if append {
            self.pages.resize_with(pages, || None);
        }
        self.pages[start / PAGE..pages].fill_with(|| None);
        Ok(())
    }

    fn project(&mut self, index: usize, view: View) -> Result<&Page> {
        if self.pages[index].as_ref().is_none_or(|p| p.view != view) {
            let first = index * PAGE;
            let end = (first + PAGE).min(self.destinations.len());
            let mut page = Page {
                view,
                quads: Vec::new(),
                offsets: Vec::new(),
            };
            reserve(&mut page.quads, end - first)?;
            reserve(&mut page.offsets, end - first + 1)?;
            page.offsets.push(0);
            let [w, h] = view.size;
            for i in first..end {
                let [x, y, r, b] = self.sources[i];
                let [r, b] = [r.min(w), b.min(h)];
                if x < r && y < b {
                    let ink = Ink {
                        color: premultiply(self.colors[i], 1.),
                        source: None,
                        mode: view.paint,
                        coords: [x, y, r, b].map(|v| v as f32),
                    };
                    if let Some(quad) = view.projection.pack(
                        self.destinations[i],
                        [0.; 2],
                        self.transforms[i].then(view.world),
                        &ink,
                    ) {
                        page.quads.push(quad);
                    }
                }
                page.offsets.push(page.quads.len() as u16);
            }
            self.packed = self.packed.saturating_add((end - first) as u64);
            self.pages[index] = Some(Rc::new(page));
        }
        Ok(self.pages[index].as_ref().unwrap())
    }
}

#[derive(Clone)]
pub struct SpriteBatch(Device, Rc<RefCell<Storage>>);
impl Device {
    pub fn create_sprite_batch(&self) -> SpriteBatch {
        SpriteBatch(self.clone(), Rc::default())
    }
}
impl SpriteBatch {
    pub fn device(&self) -> &Device {
        &self.0
    }
    pub(super) fn snapshot(&self, start: u32, count: u32) -> Result<Self> {
        if start
            .checked_add(count)
            .is_none_or(|end| end > self.sprite_count())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self(
            self.0.clone(),
            Rc::new(RefCell::new(self.1.borrow().clone())),
        ))
    }
    pub fn sprite_count(&self) -> u32 {
        self.1.borrow().destinations.len() as u32
    }
    pub fn packed_sprites(&self) -> u64 {
        self.1.borrow().packed
    }
    pub fn add_sprites(&self, count: u32, columns: SpriteColumns<'_>) -> Result<()> {
        let mut storage = self.1.borrow_mut();
        let start = storage.destinations.len();
        storage.change(start, count, columns, true)
    }
    pub fn set_sprites(&self, start: u32, count: u32, columns: SpriteColumns<'_>) -> Result<()> {
        self.1
            .borrow_mut()
            .change(start as usize, count, columns, false)
    }
    pub fn get_sprites(&self, start: u32, count: u32) -> Result<Vec<Sprite>> {
        let storage = self.1.borrow();
        let end = start
            .checked_add(count)
            .filter(|&i| i as usize <= storage.destinations.len())
            .ok_or(Error::INVALID_ARGUMENT)?;
        let mut result = Vec::new();
        reserve(&mut result, count as usize)?;
        result.extend((start as usize..end as usize).map(|i| Sprite {
            destination: storage.destinations[i],
            source: storage.sources[i],
            color: storage.colors[i],
            transform: storage.transforms[i],
        }));
        Ok(result)
    }
    pub fn clear(&self) {
        *self.1.borrow_mut() = Storage::default();
    }
}

impl RenderTarget {
    pub fn draw_sprite_batch(
        &mut self,
        batch: &SpriteBatch,
        start: u32,
        count: u32,
        bitmap: &Bitmap,
        filter: Interpolation,
        clamp_source: bool,
    ) {
        if self.capture(|| {
            super::Command::Sprites(
                batch.clone(),
                start,
                count,
                bitmap.clone(),
                filter,
                clamp_source,
            )
        }) || !self.active()
        {
            return;
        }
        let Some(end) = start
            .checked_add(count)
            .filter(|&i| i <= batch.sprite_count())
        else {
            return self.fail(Error::INVALID_ARGUMENT);
        };
        if let Err(e) = self
            .device()
            .validate(batch.device())
            .and_then(|()| self.device().validate(bitmap.device()))
            .and_then(|()| self.validate_source(bitmap))
        {
            return self.fail(e);
        }
        if count == 0 {
            return;
        }
        if let Err(e) = self.retain_bitmap(bitmap) {
            return self.fail(e);
        }
        let view = View {
            projection: self.projection(),
            world: self.transform(),
            size: bitmap.pixel_size(),
            paint: filter.paint(bitmap.alpha_mode()) | if clamp_source { 0 } else { UNCLAMPED },
        };
        let mut storage = batch.1.borrow_mut();
        let first = start as usize / PAGE;
        let last = (end as usize).div_ceil(PAGE);
        for i in first..last {
            if let Err(e) = storage.project(i, view) {
                return self.fail(e);
            }
        }
        for i in first..last {
            let page = storage.pages[i].as_ref().unwrap();
            let begin = page.offsets[(start as usize).saturating_sub(i * PAGE)] as usize;
            let finish = page.offsets[(end as usize - i * PAGE).min(PAGE)] as usize;
            self.append_instances(
                &page.quads[begin..finish],
                Some(bitmap.image().clone()),
                None,
                self.state.blend,
            );
        }
    }
}
