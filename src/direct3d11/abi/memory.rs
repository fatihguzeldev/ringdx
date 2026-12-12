use super::{Error, Host, Interface, POINTER, Result, Value, Write};
use crate::graphics::PointerWidth;

pub(super) fn pointer_bytes(host: &impl Host) -> usize {
    match host.pointer_width() {
        PointerWidth::Bits32 => 4,
        PointerWidth::Bits64 => 8,
    }
}

pub(super) fn span(host: &impl Host, address: u64, len: usize) -> Result<()> {
    if address == 0 {
        return Err(POINTER);
    }
    let last = address
        .checked_add(len.saturating_sub(1) as u64)
        .ok_or(POINTER)?;
    if host.pointer_width() == PointerWidth::Bits32 && last > u32::MAX as u64 {
        return Err(POINTER);
    }
    Ok(())
}

pub(super) fn validate_output(host: &impl Host, address: u64, len: usize) -> Result<()> {
    span(host, address, len)?;
    host.validate_write(address, len)
}

pub(super) fn validate_output_pair(
    host: &impl Host,
    (first, first_len): (u64, usize),
    (second, second_len): (u64, usize),
) -> Result<()> {
    validate_output(host, first, first_len)?;
    validate_output(host, second, second_len)?;
    let overlap = if first <= second {
        second - first < first_len as u64
    } else {
        first - second < second_len as u64
    };
    if overlap {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(())
}

pub(super) fn read<const N: usize>(host: &impl Host, address: u64) -> Result<[u8; N]> {
    span(host, address, N)?;
    let mut bytes = [0; N];
    host.read(address, &mut bytes)?;
    Ok(bytes)
}

pub(super) fn read_vec(host: &impl Host, address: u64, len: usize) -> Result<Vec<u8>> {
    span(host, address, len)?;
    host.validate_read(address, len)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    bytes.resize(len, 0);
    host.read(address, &mut bytes)?;
    Ok(bytes)
}

pub(super) fn pointer(host: &impl Host, address: u64) -> Result<u64> {
    if host.pointer_width() == PointerWidth::Bits32 {
        return Ok(u64::from(u32::from_le_bytes(read(host, address)?)));
    }
    Ok(u64::from_le_bytes(read(host, address)?))
}

pub(super) fn pointers(
    host: &impl Host,
    address: u64,
    n: u32,
) -> Result<impl Iterator<Item = Result<u64>> + '_> {
    let size = pointer_bytes(host);
    let len = size
        .checked_mul(n as usize)
        .ok_or(Error::INVALID_ARGUMENT)?;
    if len != 0 {
        span(host, address, len)?;
        host.validate_read(address, len)?;
    }
    Ok((0..n).map(move |i| pointer(host, address + u64::from(i) * size as u64)))
}

pub(super) fn iid(host: &impl Host, address: u64) -> Result<Interface> {
    Interface::from_iid(&read(host, address)?).ok_or(super::NO_INTERFACE)
}

pub(super) fn at_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

pub(super) fn at_pointer(host: &impl Host, bytes: &[u8], offset: usize) -> u64 {
    let mut value = [0; 8];
    let size = pointer_bytes(host);
    value[..size].copy_from_slice(&bytes[offset..offset + size]);
    u64::from_le_bytes(value)
}

pub(super) fn bytes(host: &mut impl Host, address: u64, bytes: &[u8]) -> Result<u64> {
    span(host, address, bytes.len())?;
    host.publish(&[Write {
        address,
        value: Value::Bytes(bytes),
    }])?;
    Ok(0)
}

#[derive(Clone, Copy)]
pub(super) struct Arguments<'a>(&'a [u64]);

impl<'a> Arguments<'a> {
    pub(super) fn new(args: &'a [u64]) -> Self {
        Self(args)
    }

    pub(super) fn count(self, expected: usize) -> Result<()> {
        if self.0.len() == expected {
            Ok(())
        } else {
            Err(Error::INVALID_ARGUMENT)
        }
    }

    pub(super) fn u32(self, index: usize) -> u32 {
        self[index] as u32
    }
}

impl std::ops::Index<usize> for Arguments<'_> {
    type Output = u64;

    fn index(&self, index: usize) -> &Self::Output {
        &self.0[index]
    }
}
