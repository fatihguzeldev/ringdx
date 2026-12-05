use super::frame::Signature;

mod slots;

pub(super) fn device_signature(slot: u32) -> Option<Signature> {
    slots::device_call(slot)?.signature()
}
