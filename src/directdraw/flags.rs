//! Interpretation of native operation flags. A pending result lets the host
//! park a waiting call or report WASSTILLDRAWING and arrange completion.
use super::{Access, Blit, Error, RasterOp, Version};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitPolicy {
    Wait,
    Poll,
}
fn wait_policy(version: Version, flags: u32, wait: u32, nonwait: u32) -> Result<WaitPolicy, Error> {
    if flags & wait != 0 && flags & nonwait != 0 {
        return Err(Error::InvalidParams);
    }
    Ok(
        if flags & wait != 0 || (version == Version::V7 && flags & nonwait == 0) {
            WaitPolicy::Wait
        } else {
            WaitPolicy::Poll
        },
    )
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockOptions {
    pub access: Access,
    pub wait: WaitPolicy,
}
impl LockOptions {
    pub fn decode(version: Version, flags: u32) -> Result<Self, Error> {
        const READ: u32 = 0x10;
        const WRITE: u32 = 0x20;
        const WAIT: u32 = 1;
        const NONWAIT: u32 = 0x4000;
        if flags & !(READ | WRITE | WAIT | NONWAIT | 0x800) != 0 {
            return Err(Error::Unsupported);
        }
        let access = match flags & (READ | WRITE) {
            0 => Access::ReadWrite,
            READ => Access::Read,
            WRITE => Access::Write,
            _ => return Err(Error::InvalidParams),
        };
        Ok(Self {
            access,
            wait: wait_policy(version, flags, WAIT, NONWAIT)?,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlipOptions {
    pub wait: WaitPolicy,
    pub interval: u8,
    pub no_vsync: bool,
}
impl FlipOptions {
    pub fn decode(version: Version, flags: u32) -> Result<Self, Error> {
        const INTERVAL: u32 = 0x07000000;
        if flags & !(1 | 0x20 | 8 | INTERVAL) != 0 {
            return Err(Error::Unsupported);
        }
        let interval = match (flags & INTERVAL) >> 24 {
            0 => 1,
            n @ 2..=4 => n as u8,
            _ => return Err(Error::InvalidParams),
        };
        if flags & 8 != 0 && interval > 1 {
            return Err(Error::InvalidParams);
        }
        Ok(Self {
            wait: wait_policy(version, flags, 1, 0x20)?,
            interval,
            no_vsync: flags & 8 != 0,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlitEffects {
    pub fill_color: u32,
    pub rop: u32,
    pub pattern: Option<u32>,
    pub effects: u32,
}
impl Blit {
    pub fn decode(
        version: Version,
        flags: u32,
        effects: Option<BlitEffects>,
    ) -> Result<(Self, WaitPolicy), Error> {
        const FILL: u32 = 0x400;
        const FX: u32 = 0x800;
        const DEST: u32 = 0x2000;
        const SRC: u32 = 0x8000;
        const ROP: u32 = 0x20000;
        const WAIT: u32 = 0x01000000;
        const NONWAIT: u32 = 0x08000000;
        if flags & 0x1ff != 0 {
            return Err(Error::NoAlphaHardware);
        }
        if flags & (0x00f80000 | 0x02000000) != 0 {
            return Err(Error::NoDepthHardware);
        }
        if flags & !(FILL | FX | DEST | SRC | ROP | WAIT | NONWAIT) != 0 {
            return Err(Error::Unsupported);
        }
        if flags & FILL != 0 && flags & ROP != 0 {
            return Err(Error::InvalidParams);
        }
        if flags & (FILL | ROP | FX) != 0 && effects.is_none() {
            return Err(Error::InvalidParams);
        }
        let e = effects.unwrap_or_default();
        let op = if flags & ROP != 0 {
            let table = (e.rop >> 16) as u8;
            match table {
                0 => RasterOp::Black,
                0xff => RasterOp::White,
                0xcc => RasterOp::Copy,
                _ => {
                    if (table >> 4) != (table & 15) && e.pattern.is_none() {
                        return Err(Error::NoRasterOp);
                    }
                    RasterOp::Rop3 {
                        table,
                        pattern: e.pattern.unwrap_or(0),
                    }
                }
            }
        } else if flags & FILL != 0 {
            RasterOp::Fill(e.fill_color)
        } else {
            RasterOp::Copy
        };
        let fx = if flags & FX != 0 { e.effects } else { 0 };
        if fx & !(0x2 | 0x4 | 0x10) != 0 {
            return Err(Error::Unsupported);
        }
        Ok((
            Self {
                op,
                source_key: flags & SRC != 0,
                destination_key: flags & DEST != 0,
                mirror_x: (fx & 2 != 0) ^ (fx & 0x10 != 0),
                mirror_y: (fx & 4 != 0) ^ (fx & 0x10 != 0),
            },
            wait_policy(version, flags, WAIT, NONWAIT)?,
        ))
    }
}
