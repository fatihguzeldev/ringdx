use super::{Adapter, AdapterClass, Error, Result};

impl Adapter {
    pub fn property_size(&self, property: u32) -> Result<usize> {
        let metadata = self.0.desc1();
        match property {
            0 => Ok(8),
            2 => Ok(metadata.description_utf8().len()),
            3 if metadata.hardware_ids[0] != 0 => Ok(16),
            11 if metadata.class != AdapterClass::Unknown => Ok(1),
            12 if metadata.integrated.is_some() => Ok(1),
            14 if metadata.hardware_ids[0] != 0 => Ok(20),
            15 if Self::attributes(metadata) != 0 => Ok(4),
            1 | 3..=17 => Err(Error::UNSUPPORTED),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub fn property(&self, property: u32, output: &mut [u8]) -> Result<()> {
        let size = self.property_size(property)?;
        if output.len() < size {
            return Err(Error::INVALID_ARGUMENT);
        }
        let metadata = self.0.desc1();
        output[size..].fill(0);
        let value = &mut output[..size];
        match property {
            0 => value.copy_from_slice(&self.0.desc().luid.to_le_bytes()),
            2 => value.copy_from_slice(metadata.description_utf8()),
            3 => words(value, metadata.hardware_ids),
            11 => value[0] = u8::from(metadata.class == AdapterClass::Hardware),
            12 => value[0] = u8::from(metadata.integrated == Some(true)),
            14 => {
                let [vendor, device, subsystem, revision] = metadata.hardware_ids;
                words(
                    value,
                    [
                        vendor,
                        device,
                        subsystem >> 16,
                        subsystem & 0xffff,
                        revision,
                    ],
                );
            }
            15 => words(value, [1]),
            _ => unreachable!(),
        }
        Ok(())
    }

    pub fn supports_query(state: u32) -> bool {
        matches!(state, 0 | 1 | 11)
    }

    pub fn supports_set(state: u32) -> bool {
        matches!(state, 1 | 11)
    }

    pub fn query_state(
        &self,
        process: u64,
        state: u32,
        details: &[u8],
        output: &mut [u8],
    ) -> Result<()> {
        self.0.check_live()?;
        match state {
            0 | 11 if details.is_empty() && output.len() >= if state == 0 { 1 } else { 4 } => {
                // No driver update in progress. The exposed hybrid mode is Unspecified.
                output.fill(0);
            }
            1 if output.len() >= 32 => {
                let (node, segment) = selector(details)?;
                let info = self.0.query_video_memory_info(process, node, segment)?;
                for (bytes, field) in output.chunks_exact_mut(8).zip([
                    info.budget,
                    info.current_usage,
                    info.available_for_reservation,
                    info.current_reservation,
                ]) {
                    bytes.copy_from_slice(&field.to_le_bytes());
                }
                output[32..].fill(0);
            }
            0 | 1 | 11 => return Err(Error::INVALID_ARGUMENT),
            2..=10 => return Err(Error::UNSUPPORTED),
            _ => return Err(Error::INVALID_CALL),
        }
        Ok(())
    }

    pub fn set_state(&self, process: u64, state: u32, details: &[u8], input: &[u8]) -> Result<()> {
        self.0.check_live()?;
        match state {
            1 => {
                let (node, segment) = selector(details)?;
                let bytes =
                    u64::from_le_bytes(input.try_into().map_err(|_| Error::INVALID_ARGUMENT)?);
                self.0
                    .set_video_memory_reservation(process, node, segment, bytes)
            }
            11 => {
                if !details.is_empty() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let mode =
                    u32::from_le_bytes(input.try_into().map_err(|_| Error::INVALID_ARGUMENT)?);
                self.0.set_single_adapter_hybrid_mode(mode)
            }
            0 | 2..=10 => Err(Error::UNSUPPORTED),
            _ => Err(Error::INVALID_CALL),
        }
    }
}

fn words(output: &mut [u8], fields: impl IntoIterator<Item = u32>) {
    for (bytes, field) in output.chunks_exact_mut(4).zip(fields) {
        bytes.copy_from_slice(&field.to_le_bytes());
    }
}

fn selector(details: &[u8]) -> Result<(u32, u32)> {
    if details.len() != 8 {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok((
        u32::from_le_bytes(details[..4].try_into().unwrap()),
        u32::from_le_bytes(details[4..].try_into().unwrap()),
    ))
}
