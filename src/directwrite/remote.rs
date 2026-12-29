//! Explicitly authorized remote sources. Coverage belongs to a particular
//! validator. A download queue schedules work but never owns the file bytes.
use super::{Error, FontFile, MAX_FILE_BYTES, Result};
use std::{cell::RefCell, collections::VecDeque, ops::Range, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteMetadata {
    pub size: u64,
    pub validator: u64,
}

/// The host authorizes a source before returning it. Both calls must return
/// without waiting for network I/O. Complete on the owning process thread.
pub trait RemoteSource {
    fn metadata(&self) -> RemoteMetadata;
    fn fetch(&self, validator: u64, range: Range<u64>, complete: Box<dyn FnOnce(Result<Vec<u8>>)>);
}

/// Explicit face selection retained by a custom set. The reference owns its
/// loader key, instance and factory queue, never a URL inferred from a name.
pub(crate) trait RemoteFace: std::any::Any {
    fn source(&self) -> &Rc<RemoteFont>;
    fn face(&self) -> Result<super::FontFace>;
    fn downloads(&self) -> &FontDownloads;
}
impl std::fmt::Debug for dyn RemoteFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteFace")
    }
}

struct Coverage {
    metadata: RemoteMetadata,
    parts: Vec<(Range<u64>, FontFile)>,
}

pub struct RemoteFont {
    source: Rc<dyn RemoteSource>,
    coverage: RefCell<Coverage>,
    inflight: RefCell<Vec<std::rc::Weak<Fetch>>>,
}

fn checked(meta: RemoteMetadata) -> Result<RemoteMetadata> {
    if meta.size == 0 || meta.size > MAX_FILE_BYTES as u64 {
        return Err(Error::FILE_FORMAT);
    }
    Ok(meta)
}

impl RemoteFont {
    pub fn new(source: Rc<dyn RemoteSource>) -> Result<Rc<Self>> {
        let metadata = checked(source.metadata())?;
        Ok(Rc::new(Self {
            source,
            inflight: RefCell::default(),
            coverage: RefCell::new(Coverage {
                metadata,
                parts: vec![],
            }),
        }))
    }
    pub fn metadata(&self) -> Result<RemoteMetadata> {
        let metadata = self.source.metadata();
        let mut coverage = self.coverage.borrow_mut();
        if metadata != coverage.metadata {
            coverage.parts.clear();
            coverage.metadata = metadata;
        }
        checked(metadata)
    }
    pub fn local_size(&self) -> Result<u64> {
        self.metadata()?;
        Ok(self
            .coverage
            .borrow()
            .parts
            .iter()
            .map(|(r, _)| r.end - r.start)
            .sum())
    }
    pub fn locality(&self) -> Result<u32> {
        let local = self.local_size()?;
        Ok(if local == 0 {
            0
        } else if local == self.coverage.borrow().metadata.size {
            2
        } else {
            1
        })
    }
    fn range(&self, start: u64, size: u64) -> Result<Range<u64>> {
        let total = self.metadata()?.size;
        let end = start
            .checked_add(size)
            .filter(|&v| v <= total)
            .ok_or(Error::INVALID_ARGUMENT)?;
        Ok(start..end)
    }
    pub fn fragment_locality(&self, start: u64, size: u64) -> Result<(bool, u64)> {
        let range = self.range(start, size)?;
        for (part, _) in &self.coverage.borrow().parts {
            if part.start > start {
                return Ok((false, part.start.min(range.end) - start));
            }
            if part.contains(&start) {
                return Ok((true, part.end.min(range.end) - start));
            }
        }
        Ok((false, size))
    }
    pub fn fragment(&self, start: u64, size: u64) -> Result<super::FontFragment> {
        let range = self.range(start, size)?;
        for (part, bytes) in &self.coverage.borrow().parts {
            if part.start <= start && range.end <= part.end {
                return bytes.fragment(start - part.start, size);
            }
        }
        Err(Error::REMOTE_FONT)
    }
    pub fn file(&self) -> Result<FontFile> {
        if self.locality()? != 2 {
            return Err(Error::REMOTE_FONT);
        }
        Ok(self.coverage.borrow().parts[0].1.clone())
    }
    fn accept(
        &self,
        meta: RemoteMetadata,
        mut range: Range<u64>,
        mut bytes: Vec<u8>,
    ) -> Result<()> {
        if self.coverage.borrow().metadata != meta || bytes.len() as u64 != range.end - range.start
        {
            return Err(Error::DOWNLOAD_FAILED);
        }
        let mut coverage = self.coverage.borrow_mut();
        let parts = &mut coverage.parts;
        let first = parts.partition_point(|(r, _)| r.end < range.start);
        let last = parts.partition_point(|(r, _)| r.start <= range.end);
        if first < last {
            let start = parts[first].0.start.min(range.start);
            let end = parts[last - 1].0.end.max(range.end);
            let mut joined = vec![0; (end - start) as usize];
            joined[(range.start - start) as usize..(range.end - start) as usize]
                .copy_from_slice(&bytes);
            for (part, data) in &parts[first..last] {
                joined[(part.start - start) as usize..(part.end - start) as usize]
                    .copy_from_slice(data.bytes());
            }
            bytes = joined;
            range = start..end;
        }
        let file = FontFile::new(bytes, meta.validator);
        if range == (0..meta.size) {
            file.face(0)?;
        }
        parts.splice(first..last, [(range, file)]);
        Ok(())
    }
}

// Different factory queues and stream operations can wait on one transfer.
// Queue IDs make cancellation local to one consumer, including reentrant calls.
struct Consumer {
    queue: std::rc::Weak<RefCell<State>>,
    id: u64,
    slot: usize,
}
impl Consumer {
    fn live(&self) -> bool {
        self.queue.upgrade().is_some_and(|q| {
            q.borrow()
                .batches
                .front()
                .is_some_and(|b| b.id == self.id && b.active[self.slot].is_some())
        })
    }
    fn finish(self, result: Result<()>) {
        let Some(queue) = self.queue.upgrade() else {
            return;
        };
        let mut state = queue.borrow_mut();
        let Some(batch) = state.batches.front_mut().filter(|b| b.id == self.id) else {
            return;
        };
        let Some(request) = batch.active[self.slot].take() else {
            return;
        };
        match result {
            // Recheck coverage before completing. A shared transfer can be
            // smaller than a consumer's request.
            Ok(()) => batch.requests.push_front(request),
            Err(e) => {
                batch.result = if e == Error::FILE_FORMAT {
                    e.0
                } else {
                    Error::DOWNLOAD_FAILED.0
                }
            }
        }
        drop(state);
        FontDownloads(queue).drive();
    }
}

struct Fetch {
    meta: RemoteMetadata,
    range: Range<u64>,
    consumers: RefCell<Vec<Consumer>>,
}

impl RemoteFont {
    fn fetch(self: &Rc<Self>, meta: RemoteMetadata, mut range: Range<u64>, consumer: Consumer) {
        let mut inflight = self.inflight.borrow_mut();
        inflight.retain(|weak| weak.strong_count() != 0);
        for transfer in inflight.iter().filter_map(std::rc::Weak::upgrade) {
            if transfer.meta != meta || !transfer.consumers.borrow().iter().any(Consumer::live) {
                continue;
            }
            if transfer.range.contains(&range.start) {
                transfer.consumers.borrow_mut().push(consumer);
                return;
            }
            if transfer.range.start > range.start {
                range.end = range.end.min(transfer.range.start);
            }
        }
        let transfer = Rc::new(Fetch {
            meta,
            range: range.clone(),
            consumers: RefCell::new(vec![consumer]),
        });
        inflight.push(Rc::downgrade(&transfer));
        drop(inflight);
        let font = Rc::downgrade(self);
        self.source.fetch(
            meta.validator,
            range.clone(),
            Box::new(move |bytes| {
                let Some(font) = font.upgrade() else {
                    return;
                };
                let valid = font.metadata() == Ok(meta);
                let consumers = transfer.consumers.take();
                if !consumers.iter().any(Consumer::live) {
                    return;
                }
                let accepted = if valid {
                    bytes.and_then(|bytes| font.accept(meta, range, bytes))
                } else {
                    Err(Error::DOWNLOAD_FAILED)
                };
                for c in consumers {
                    c.finish(accepted);
                }
            }),
        );
    }
}

#[derive(Clone)]
struct Request {
    font: Rc<RemoteFont>,
    meta: RemoteMetadata,
    range: Range<u64>,
}
type Complete = Box<dyn FnOnce(u32)>;
struct Batch {
    id: u64,
    requests: VecDeque<Request>,
    active: [Option<Request>; MAX_ACTIVE],
    result: u32,
    complete: Complete,
}
#[derive(Default)]
struct State {
    pending: Vec<Request>,
    batches: VecDeque<Batch>,
    serial: u64,
    driving: bool,
}
#[derive(Default, Clone)]
pub struct FontDownloads(Rc<RefCell<State>>);

const MAX_REQUESTS: usize = 256;
const MAX_ACTIVE: usize = 16;
impl FontDownloads {
    pub fn is_empty(&self) -> bool {
        self.0.borrow().pending.is_empty()
    }
    pub fn enqueue(&self, font: &Rc<RemoteFont>, offset: u64, size: u64) -> Result<()> {
        let range = font.range(offset, size)?;
        let coverage = font.coverage.borrow();
        let mut state = self.0.borrow_mut();
        let mut next = state.pending.clone();
        let mut start = range.start;
        let mut insert = |mut r: Range<u64>| {
            if r.is_empty() {
                return;
            }
            next.retain(|p| {
                if !Rc::ptr_eq(&p.font, font)
                    || p.meta != coverage.metadata
                    || p.range.end < r.start
                    || p.range.start > r.end
                {
                    return true;
                }
                r.start = r.start.min(p.range.start);
                r.end = r.end.max(p.range.end);
                false
            });
            next.push(Request {
                font: font.clone(),
                meta: coverage.metadata,
                range: r,
            });
        };
        for (part, _) in &coverage.parts {
            if part.start >= range.end {
                break;
            }
            insert(start..part.start);
            start = start.max(part.end);
        }
        insert(start..range.end);
        let retained: usize = state
            .batches
            .iter()
            .map(|b| b.active.iter().flatten().count() + b.requests.len())
            .sum();
        if next.len() + retained > MAX_REQUESTS {
            return Err(Error::TOO_MANY_DOWNLOADS);
        }
        state.pending = next;
        Ok(())
    }
    pub fn begin(&self, complete: impl FnOnce(u32) + 'static) -> Result<bool> {
        let mut state = self.0.borrow_mut();
        if state.batches.len() >= MAX_REQUESTS {
            return Err(Error::TOO_MANY_DOWNLOADS);
        }
        state.serial = state.serial.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
        let id = state.serial;
        let requests = std::mem::take(&mut state.pending);
        let empty = requests.is_empty();
        state.batches.push_back(Batch {
            id,
            requests: requests.into(),
            active: Default::default(),
            result: u32::from(empty),
            complete: Box::new(complete),
        });
        drop(state);
        self.drive();
        Ok(!empty)
    }
    pub fn cancel(&self) {
        let mut state = self.0.borrow_mut();
        state.pending.clear();
        let batches = std::mem::take(&mut state.batches);
        drop(state);
        for batch in batches {
            (batch.complete)(Error::DOWNLOAD_CANCELLED.0);
        }
    }
    fn drive(&self) {
        // Providers are allowed to complete inline. Keep those completions
        // iterative and release the state borrow before each external call.
        if std::mem::replace(&mut self.0.borrow_mut().driving, true) {
            return;
        }
        loop {
            let mut state = self.0.borrow_mut();
            let Some(batch) = state.batches.front_mut() else {
                break;
            };
            let Some(slot) = batch.active.iter().position(Option::is_none) else {
                break;
            };
            let Some(request) = batch.requests.pop_front() else {
                if batch.active.iter().any(Option::is_some) {
                    break;
                }
                let batch = state.batches.pop_front().unwrap();
                drop(state);
                (batch.complete)(batch.result);
                continue;
            };
            let id = batch.id;
            let font = request.font.clone();
            let range = request.range.clone();
            let meta = request.meta;
            batch.active[slot] = Some(request);
            drop(state);
            let valid = font.metadata() == Ok(meta);
            if self.0.borrow().batches.front().is_none_or(|b| b.id != id) {
                continue;
            }
            let mut gap = range;
            for (part, _) in &font.coverage.borrow().parts {
                if part.start > gap.start {
                    gap.end = gap.end.min(part.start);
                    break;
                }
                gap.start = gap.start.max(part.end);
            }
            if !valid || gap.is_empty() {
                let mut state = self.0.borrow_mut();
                let batch = state.batches.front_mut().unwrap();
                batch.active[slot] = None;
                if !valid {
                    batch.result = Error::DOWNLOAD_FAILED.0;
                }
                continue;
            }
            font.fetch(
                meta,
                gap,
                Consumer {
                    queue: Rc::downgrade(&self.0),
                    id,
                    slot,
                },
            );
        }
        self.0.borrow_mut().driving = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    type Response = Box<dyn FnOnce(Result<Vec<u8>>)>;
    #[derive(Default)]
    struct Provider {
        validator: Cell<u64>,
        requests: RefCell<VecDeque<(Range<u64>, Response)>>,
    }
    const FILE: &[u8] = font_test_data::NOTOSERIF_AUTOHINT_SHAPING;
    impl Provider {
        fn finish(&self) {
            let (range, complete) = self.requests.borrow_mut().pop_front().unwrap();
            complete(Ok(FILE[range.start as usize..range.end as usize].to_vec()));
        }
    }
    impl RemoteSource for Provider {
        fn metadata(&self) -> RemoteMetadata {
            RemoteMetadata {
                size: FILE.len() as u64,
                validator: self.validator.get(),
            }
        }
        fn fetch(&self, _: u64, range: Range<u64>, complete: Response) {
            self.requests.borrow_mut().push_back((range, complete));
        }
    }

    #[test]
    fn inline_provider_and_reentrant_listener_never_hold_queue_borrows() {
        struct Inline;
        impl RemoteSource for Inline {
            fn metadata(&self) -> RemoteMetadata {
                RemoteMetadata {
                    size: FILE.len() as u64,
                    validator: 1,
                }
            }
            fn fetch(&self, _: u64, r: Range<u64>, done: Response) {
                done(Ok(FILE[r.start as usize..r.end as usize].to_vec()));
            }
        }
        let font = RemoteFont::new(Rc::new(Inline)).unwrap();
        let queue = FontDownloads::default();
        for i in 0..256 {
            queue.enqueue(&font, i * 2, 1).unwrap();
        }
        let nested = queue.clone();
        queue
            .begin(move |result| {
                assert_eq!(result, 0);
                assert!(!nested.begin(|hr| assert_eq!(hr, 1)).unwrap());
            })
            .unwrap();
        assert_eq!(font.local_size(), Ok(256));
    }

    #[test]
    fn sparse_coverage_coalesces_and_revalidates_without_changing_older_snapshots() {
        let source = Rc::new(Provider::default());
        let font = RemoteFont::new(source.clone()).unwrap();
        let q = FontDownloads::default();
        assert_eq!(font.file().err(), Some(Error::REMOTE_FONT));
        let events = Rc::new(RefCell::new(Vec::new()));
        let begin = || {
            let events = events.clone();
            q.begin(move |value| events.borrow_mut().push(value))
                .unwrap()
        };
        q.enqueue(&font, 8, 24).unwrap();
        q.enqueue(&font, 16, 32).unwrap();
        assert!(begin());
        assert_eq!(source.requests.borrow()[0].0, 8..48);
        assert!(!begin());
        assert!(events.borrow().is_empty());
        source.finish();
        assert_eq!(&*events.borrow(), &[0, 1]);
        assert_eq!(font.locality(), Ok(1));
        assert_eq!(font.fragment_locality(2, 60), Ok((false, 6)));
        assert_eq!(font.fragment_locality(9, 60), Ok((true, 39)));
        assert_eq!(font.fragment(9, 10).unwrap().as_ref(), &FILE[9..19]);
        q.enqueue(&font, 0, FILE.len() as u64).unwrap();
        assert!(begin());
        assert_eq!(source.requests.borrow()[0].0, 0..8);
        assert_eq!(source.requests.borrow()[1].0, 48..FILE.len() as u64);
        source.finish();
        source.finish();
        assert_eq!(font.locality(), Ok(2));
        let file = font.file().unwrap();
        source.validator.set(9);
        assert_eq!(font.locality(), Ok(0));
        assert_eq!(file.bytes(), FILE);
        q.enqueue(&font, 0, 16).unwrap();
        begin();
        source.validator.set(10);
        source.finish();
        assert_eq!(font.local_size(), Ok(0));
        assert_eq!(events.borrow().last(), Some(&Error::DOWNLOAD_FAILED.0));
    }

    #[test]
    fn later_ranges_use_only_the_missing_bytes_even_while_the_first_is_in_flight() {
        for (start, len) in [(0, 64), (0, 32), (32, 32), (16, 32)] {
            let source = Rc::new(Provider::default());
            let font = RemoteFont::new(source.clone()).unwrap();
            let a = FontDownloads::default();
            let b = FontDownloads::default();
            let completed = Rc::new(Cell::new(0));
            for (q, offset, size) in [(&a, 16, 32), (&b, start, len)] {
                q.enqueue(&font, offset, size).unwrap();
                let completed = completed.clone();
                assert!(
                    q.begin(move |hr| {
                        assert_eq!(hr, 0);
                        completed.set(completed.get() + 1);
                    })
                    .unwrap()
                );
            }
            let mut hits = [0; 64];
            while completed.get() != 2 {
                let range = source.requests.borrow().front().unwrap().0.clone();
                for n in range {
                    hits[n as usize] += 1;
                }
                source.finish();
            }
            let union = start.min(16)..(start + len).max(48);
            for (i, &count) in hits.iter().enumerate() {
                assert_eq!(count, usize::from(union.contains(&(i as u64))));
            }
            assert_eq!(font.local_size(), Ok(union.end - union.start));
            b.enqueue(&font, start, len).unwrap();
            assert!(b.is_empty() && source.requests.borrow().is_empty());
            println!(
                "ranges=16..48 + {start}..{} transferred={} duplicate=0",
                start + len,
                hits.iter().sum::<usize>()
            );
        }
    }

    #[test]
    fn independent_consumers_share_overlap_and_cancel_only_their_interest() {
        let source = Rc::new(Provider::default());
        let font = RemoteFont::new(source.clone()).unwrap();
        let a = FontDownloads::default();
        let b = FontDownloads::default();
        a.enqueue(&font, 0, 32).unwrap();
        b.enqueue(&font, 16, 32).unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        for q in [&a, &b] {
            let events = events.clone();
            q.begin(move |hr| events.borrow_mut().push(hr)).unwrap();
        }
        assert_eq!(source.requests.borrow().len(), 1);
        a.cancel();
        a.cancel();
        source.finish();
        assert_eq!(source.requests.borrow()[0].0, 32..48);
        let (_, done) = source.requests.borrow_mut().pop_front().unwrap();
        done(Err(Error::FILE_NOT_FOUND));
        assert_eq!(
            &*events.borrow(),
            &[Error::DOWNLOAD_CANCELLED.0, Error::DOWNLOAD_FAILED.0]
        );
        assert_eq!(font.local_size(), Ok(32));
    }
    #[test]
    fn admission_limits_coalesce_first_and_cancel_detaches_late_completions() {
        let source = Rc::new(Provider::default());
        let font = RemoteFont::new(source.clone()).unwrap();
        let q = FontDownloads::default();
        for i in 0..256 {
            q.enqueue(&font, i * 4, 2).unwrap();
        }
        q.enqueue(&font, 0, 2).unwrap();
        assert_eq!(q.enqueue(&font, 1024, 2), Err(Error::TOO_MANY_DOWNLOADS));
        let cancelled = Rc::new(Cell::new(0));
        let event = cancelled.clone();
        q.begin(move |hr| {
            assert_eq!(hr, Error::DOWNLOAD_CANCELLED.0);
            event.set(event.get() + 1)
        })
        .unwrap();
        assert_eq!(source.requests.borrow().len(), 16);
        source.finish();
        assert_eq!(source.requests.borrow().len(), 16);
        q.cancel();
        q.cancel();
        for _ in 0..16 {
            source.finish();
        }
        assert_eq!(cancelled.get(), 1);
        assert_eq!(font.local_size(), Ok(2));
    }
}
