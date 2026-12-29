use ringdx::direct3d::retained::{
    Error, ObjectId, Result,
    abi::{Host, Interface, Write},
};
use ringdx::graphics::PointerWidth;

pub struct Guest {
    pub memory: Vec<u8>,
    width: PointerWidth,
    views: Vec<Option<Interface>>,
}

impl Guest {
    pub fn new(width: PointerWidth) -> Self {
        Self {
            memory: vec![0; 4096],
            width,
            views: vec![],
        }
    }
    fn base(&self) -> u64 {
        match self.width {
            PointerWidth::Bits32 => 0x8000_0000,
            PointerWidth::Bits64 => 0x1_8000_0000,
        }
    }
    fn size(&self) -> usize {
        match self.width {
            PointerWidth::Bits32 => 4,
            PointerWidth::Bits64 => 8,
        }
    }
    pub fn pointer(&self, p: usize) -> u64 {
        let mut data = [0; 8];
        data[..self.size()].copy_from_slice(&self.memory[p..p + self.size()]);
        u64::from_le_bytes(data)
    }
    fn span(&self, p: u64, n: usize) -> Result<std::ops::Range<usize>> {
        let offset = usize::try_from(p).map_err(|_| Error::BAD_VALUE)?;
        if p == 0 || offset > self.memory.len() || n > self.memory.len() - offset {
            return Err(Error::BAD_VALUE);
        }
        Ok(offset..offset + n)
    }
}

impl Host for Guest {
    fn pointer_width(&self) -> PointerWidth {
        self.width
    }
    fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
        bytes.copy_from_slice(&self.memory[self.span(address, bytes.len())?]);
        Ok(())
    }
    fn interface(&self, address: u64) -> Result<Interface> {
        let index = address
            .checked_sub(self.base())
            .filter(|v| v % 16 == 0)
            .and_then(|v| usize::try_from(v / 16).ok())
            .ok_or(Error::BAD_OBJECT)?;
        self.views
            .get(index)
            .copied()
            .flatten()
            .ok_or(Error::BAD_OBJECT)
    }
    fn publish(&mut self, writes: &[Write<'_>]) -> Result<()> {
        for w in writes {
            let (p, size) = match *w {
                Write::Bytes(p, b) => (p, b.len()),
                Write::Interface(p, _) => (p, self.size()),
            };
            self.span(p, size)?;
        }
        for w in writes {
            match *w {
                Write::Bytes(p, b) => self.memory[p as usize..][..b.len()].copy_from_slice(b),
                Write::Interface(p, v) => {
                    let i = self
                        .views
                        .iter()
                        .position(|e| *e == Some(v))
                        .unwrap_or_else(|| {
                            self.views.push(Some(v));
                            self.views.len() - 1
                        });
                    let n = self.size();
                    let ptr = self.base() + 16 * i as u64;
                    self.memory[p as usize..][..n].copy_from_slice(&ptr.to_le_bytes()[..n]);
                }
            }
        }
        Ok(())
    }
    fn retire(&mut self, id: ObjectId) {
        for v in &mut self.views {
            if v.is_some_and(|v| v.object == id) {
                *v = None
            }
        }
    }
}
