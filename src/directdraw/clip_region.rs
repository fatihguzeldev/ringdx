use super::{
    Clipper, Error, Rect,
    descriptor::{put, word},
};

const HEADER: usize = 32;
const RECT: usize = 16;

fn read_rect(data: &[u8]) -> Rect {
    Rect::new(
        word(data, 0) as i32,
        word(data, 4) as i32,
        word(data, 8) as i32,
        word(data, 12) as i32,
    )
}
fn write_rect(data: &mut [u8], rect: Rect) {
    for (n, v) in [rect.left, rect.top, rect.right, rect.bottom]
        .into_iter()
        .enumerate()
    {
        put(data, n * 4, v as u32);
    }
}

// GetRegionData emits non-overlapping horizontal runs in top-to-bottom bands.
fn bands(rects: &[Rect]) -> Vec<Rect> {
    if rects.len() < 2 {
        return rects.to_vec();
    }
    let mut edges: Vec<_> = rects.iter().flat_map(|r| [r.top, r.bottom]).collect();
    edges.sort_unstable();
    edges.dedup();
    let mut result: Vec<Rect> = Vec::new();
    let mut intervals = Vec::new();
    let mut prior = 0;
    for y in edges.windows(2) {
        let (top, bottom) = (y[0], y[1]);
        intervals.clear();
        intervals.extend(
            rects
                .iter()
                .filter(|r| r.top <= top && top < r.bottom)
                .map(|r| (r.left, r.right)),
        );
        intervals.sort_unstable();
        let start = result.len();
        for &(left, right) in &intervals {
            if let Some(last) = result.last_mut()
                && last.top == top
                && left <= last.right
            {
                last.right = last.right.max(right);
            } else {
                result.push(Rect::new(left, top, right, bottom));
            }
        }
        let (before, after) = result.split_at_mut(start);
        if after.len() == before.len() - prior
            && before[prior..]
                .iter()
                .zip(after.iter())
                .all(|(a, b)| a.bottom == b.top && a.left == b.left && a.right == b.right)
        {
            for rect in &mut before[prior..] {
                rect.bottom = bottom;
            }
            result.truncate(start);
        } else {
            prior = start;
        }
    }
    result
}

impl Clipper {
    pub fn set_clip_list_bytes(&self, data: Option<&[u8]>, flags: u32) -> Result<(), Error> {
        if flags != 0 {
            return Err(Error::InvalidParams);
        }
        if self.window().is_some() {
            return Err(Error::ClipperUsingWindow);
        }
        let Some(data) = data else {
            return self.set_clip_list(None);
        };
        if data.len() < HEADER || word(data, 0) != HEADER as u32 || word(data, 4) != 1 {
            return Err(Error::InvalidClipList);
        }
        let bytes = word(data, 8)
            .checked_mul(RECT as u32)
            .ok_or(Error::InvalidClipList)?;
        // nRgnSize may be zero when unknown, as allowed by RGNDATAHEADER.
        if word(data, 12) != 0 && word(data, 12) < bytes {
            return Err(Error::InvalidClipList);
        }
        let body = data[HEADER..]
            .get(..bytes as usize)
            .ok_or(Error::InvalidClipList)?;
        let rects: Vec<_> = body.chunks_exact(RECT).map(read_rect).collect();
        if rects.iter().any(|r| !r.valid()) {
            return Err(Error::InvalidClipList);
        }
        self.set_clip_list(Some(&rects))
    }
    pub fn get_clip_list_bytes(
        &self,
        bounds: Option<Rect>,
        dest: Option<&mut [u8]>,
        size: &mut u32,
    ) -> Result<(), Error> {
        let region = bands(&self.clip_list(bounds)?);
        let required = region
            .len()
            .checked_mul(RECT)
            .and_then(|n| n.checked_add(HEADER))
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(Error::InvalidClipList)?;
        let capacity = *size;
        *size = required;
        let Some(dest) = dest else {
            return Ok(());
        };
        if capacity < required || dest.len() < required as usize {
            return Err(Error::RegionTooSmall);
        }
        let out = &mut dest[..required as usize];
        put(out, 0, HEADER as u32);
        put(out, 4, 1);
        put(out, 8, region.len() as u32);
        put(out, 12, required - HEADER as u32);
        let bounds = region
            .iter()
            .copied()
            .reduce(|a, b| {
                Rect::new(
                    a.left.min(b.left),
                    a.top.min(b.top),
                    a.right.max(b.right),
                    a.bottom.max(b.bottom),
                )
            })
            .unwrap_or(Rect::new(0, 0, 0, 0));
        write_rect(&mut out[16..HEADER], bounds);
        for (bytes, rect) in out[HEADER..].chunks_exact_mut(RECT).zip(region) {
            write_rect(bytes, rect);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_native_clip_region_round_trips_and_failed_inputs_preserve_the_list() {
        let clip = Clipper::new();
        let mut native = [0; HEADER + 3 * RECT];
        put(&mut native, 0, 32);
        put(&mut native, 4, 1);
        put(&mut native, 8, 3);
        for (dest, rect) in native[HEADER..].chunks_exact_mut(16).zip([
            Rect::new(-2, 0, 3, 3),
            Rect::new(1, 0, 5, 3),
            Rect::new(0, 3, 4, 8),
        ]) {
            write_rect(dest, rect);
        }
        clip.set_clip_list_bytes(Some(&native), 0).unwrap();
        let bounds = Some(Rect::new(0, -5, 4, 7));
        let mut size = 0;
        clip.get_clip_list_bytes(bounds, None, &mut size).unwrap();
        assert_eq!(size, 48);
        let mut out = [0xcd; 52];
        size -= 1;
        assert_eq!(
            clip.get_clip_list_bytes(bounds, Some(&mut out), &mut size),
            Err(Error::RegionTooSmall)
        );
        assert_eq!(out, [0xcd; 52]);
        assert_eq!(size, 48);
        put(&mut native, 8, u32::MAX);
        assert_eq!(
            clip.set_clip_list_bytes(Some(&native), 0),
            Err(Error::InvalidClipList)
        );
        clip.get_clip_list_bytes(bounds, Some(&mut out), &mut size)
            .unwrap();
        assert_eq!((word(&out, 8), word(&out, 12)), (1, 16));
        assert_eq!(read_rect(&out[16..]), Rect::new(0, 0, 4, 7));
        assert_eq!(read_rect(&out[32..]), Rect::new(0, 0, 4, 7));
        assert_eq!(out[48..], [0xcd; 4]);
        clip.set_clip_list_bytes(None, 0).unwrap();
        assert_eq!(
            clip.get_clip_list_bytes(None, None, &mut size),
            Err(Error::NoClipList)
        );
    }
}
