use super::{
    ComputeInput, Modifier, Op, Program, Register, Source, Step, Storage, StorageAccess,
    StorageKind,
};

#[derive(Clone, Copy, Debug, Default)]
struct Word {
    bias: u32,
    thread_x: bool,
}

impl Word {
    fn add(self, other: Self) -> Option<Self> {
        if self.thread_x && other.thread_x {
            return None;
        }
        Some(Self {
            bias: self.bias.wrapping_add(other.bias),
            thread_x: self.thread_x || other.thread_x,
        })
    }

    fn at(self, thread: u32) -> u32 {
        self.bias
            .wrapping_add(if self.thread_x { thread } else { 0 })
    }
}

#[derive(Debug)]
pub(in crate::shaders::dxbc) struct IndirectWrite {
    pub(in crate::shaders::dxbc) slot: u32,
    kind: StorageKind,
    address: Word,
    offset: u32,
    words: [Word; 4],
    count: usize,
}

impl IndirectWrite {
    pub(in crate::shaders::dxbc) fn analyze(program: &Program) -> Option<Self> {
        if !program.subroutines.is_empty()
            || !program
                .storage
                .iter()
                .any(|storage| storage.access == StorageAccess::ReadWrite)
        {
            return None;
        }
        let mut registers = vec![[None; 4]; program.temporaries];
        let mut result = None;
        for step in &program.instructions {
            match step {
                Step::Write(write) => {
                    if write.feedback.is_some() || write.min_lod.is_some() {
                        return None;
                    }
                    let Register::Temp(temp) = write.destination else {
                        return None;
                    };
                    let mut next = registers[temp as usize];
                    for (lane, value) in next.iter_mut().enumerate() {
                        if write.mask & (1 << lane) == 0 {
                            continue;
                        }
                        *value = match write.operation {
                            Op::Mov if !write.saturate => read(write.sources[0], lane, &registers),
                            Op::IAdd if !write.saturate => read(write.sources[0], lane, &registers)
                                .and_then(|left| {
                                    left.add(read(write.sources[1], lane, &registers)?)
                                }),
                            _ => None,
                        };
                    }
                    registers[temp as usize] = next;
                }
                Step::Store {
                    storage: Storage::External(storage),
                    address,
                    offset,
                    value,
                    mask,
                } if result.is_none() => {
                    let address = read(*address, 0, &registers)?;
                    let count = mask.count_ones() as usize;
                    let offset = match (storage.kind, offset) {
                        (StorageKind::Raw, None)
                            if !address.thread_x && address.bias.is_multiple_of(4) =>
                        {
                            0
                        }
                        (StorageKind::Structured { stride }, Some(offset)) => {
                            let offset = read(*offset, 0, &registers)?;
                            if offset.thread_x
                                || !offset.bias.is_multiple_of(4)
                                || offset.bias >= stride
                            {
                                return None;
                            }
                            offset.bias
                        }
                        _ => return None,
                    };
                    let mut words = [Word::default(); 4];
                    for (lane, word) in words.iter_mut().enumerate().take(count) {
                        *word = read(*value, lane, &registers)?;
                    }
                    result = Some(Self {
                        slot: storage.slot,
                        kind: storage.kind,
                        address,
                        offset,
                        words,
                        count,
                    });
                }
                _ => return None,
            }
        }
        result
    }

    pub(in crate::shaders::dxbc) fn words(
        &self,
        [threads, y, z]: [u32; 3],
        view_offset: u32,
        size: u32,
    ) -> Option<impl Iterator<Item = (u32, u32)> + '_> {
        // With one row of threads, the affine address is injective. A constant
        // address is only exact with one writer, even when all values agree.
        if y != 1 || z != 1 || (threads != 1 && !self.address.thread_x) {
            return None;
        }
        let (first, wrapped, stride, count) = match self.kind {
            StorageKind::Raw => {
                let count = self
                    .count
                    .min(size.saturating_sub(self.address.bias) as usize / 4);
                (0..u32::from(count != 0), 0..0, self.address.bias, count)
            }
            StorageKind::Structured { stride } => {
                let rows = size / stride;
                let first = threads.min(rows.saturating_sub(self.address.bias));
                // A bias near u32::MAX can wrap back into the view. Retain the
                // original dispatch IDs to evaluate the words after that wrap.
                let before_wrap = (u64::from(u32::MAX) + 1 - u64::from(self.address.bias))
                    .min(u64::from(threads)) as u32;
                let after_wrap = (threads - before_wrap).min(rows);
                let count = self.count.min(((stride - self.offset) / 4) as usize);
                (
                    0..first,
                    before_wrap..before_wrap + after_wrap,
                    stride,
                    count,
                )
            }
            _ => unreachable!(),
        };
        Some(first.chain(wrapped).flat_map(move |thread| {
            let row = if matches!(self.kind, StorageKind::Raw) {
                view_offset + stride
            } else {
                view_offset + self.address.at(thread) * stride + self.offset
            };
            self.words[..count]
                .iter()
                .enumerate()
                .map(move |(lane, word)| (row + lane as u32 * 4, word.at(thread)))
        }))
    }
}

fn read(source: Source, lane: usize, registers: &[[Option<Word>; 4]]) -> Option<Word> {
    if !matches!(source.modifier, Modifier::Identity) {
        return None;
    }
    let lane = source.swizzle[lane] as usize;
    match source.register {
        Register::Immediate(value) => Some(Word {
            bias: value[lane],
            thread_x: false,
        }),
        Register::ComputeInput(ComputeInput::Dispatch) if lane == 0 => Some(Word {
            bias: 0,
            thread_x: true,
        }),
        Register::Temp(index) => registers[index as usize][lane],
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_dispatch_addresses_prove_only_rows_in_the_uav_view() {
        let store = IndirectWrite {
            slot: 0,
            kind: StorageKind::Structured { stride: 8 },
            address: Word {
                bias: u32::MAX - 1,
                thread_x: true,
            },
            offset: 4,
            words: [Word {
                bias: u32::MAX,
                thread_x: true,
            }; 4],
            count: 2,
        };
        let words = store.words([5, 1, 1], 24, 16).unwrap().collect::<Vec<_>>();
        assert_eq!(words, [(28, 1), (36, 2)]);
    }
}
