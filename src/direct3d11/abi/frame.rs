use super::{Error, Host, InterfaceRef, POINTER, Process, Result, memory};
use crate::{
    direct3d11::threading::{ThreadState, ThreadWaiter},
    graphics::{BlitCompletion, PointerWidth, Renderer},
};
use std::{
    future::{Future, poll_fn},
    pin::pin,
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
    task::{Context, Poll, Wake, Waker},
};

#[derive(Clone, Copy, Debug)]
pub enum Frame {
    X86 {
        stack_pointer: u32,
    },
    X64 {
        stack_pointer: u64,
        integer: [u64; 4],
        xmm_low_word: [u32; 4],
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReturnValue {
    HResult(u32),
    Unsigned(u32),
    Unsigned64(u64),
    Pointer(u64),
    Float(f32),
    Void,
    /// Deliver a noncontinuable exception to the guest instead of retiring the call.
    NonContinuableException(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Completion {
    pub value: ReturnValue,
    pub x86_stack_argument_bytes: u32,
}

#[derive(Default)]
pub(super) struct Retirement {
    done: BlitCompletion,
}

impl Drop for Retirement {
    fn drop(&mut self) {
        self.done.complete();
    }
}

pub struct DeviceCallWait {
    retired: BlitCompletion,
    blocked: BlockedBy,
    ready: DeviceReadyCall,
}

enum BlockedBy {
    Thread {
        state: Weak<ThreadState>,
        device: Option<crate::dxgi::Device>,
        explicit: bool,
    },
    Queue(super::ImmediateContext),
}

pub struct DeviceReadyCall {
    process: u64,
    thread: u64,
    call: MethodFrame,
    capability: Option<ParkedCapability>,
}

enum ParkedCapability {
    Fence(InterfaceRef),
    Event(u64, Arc<dyn Fn() + Send + Sync>),
}

impl DeviceCallWait {
    pub async fn wait(self) -> Result<DeviceReadyCall> {
        until_retired(self.wait_for_turn(), &self.retired).await?;
        Ok(self.ready)
    }

    async fn wait_for_turn(&self) -> Result<()> {
        let (state, device, explicit) = match &self.blocked {
            BlockedBy::Thread {
                state,
                device,
                explicit,
            } => (state, device, *explicit),
            BlockedBy::Queue(context) => {
                // The next On12 record may need a renderer. Resume revalidates
                // the original call before driving that queue.
                return match context.wait_ready().await {
                    Err(Error::WAS_STILL_DRAWING) => Ok(()),
                    result => result,
                };
            }
        };
        let waiter = Rc::new(ThreadWaiter::default());
        let wait = poll_fn(|context| -> Poll<Result<()>> {
            let state = state.upgrade().ok_or(Error::DEVICE_REMOVED)?;
            if !state.blocks(self.ready.thread, explicit) {
                return Poll::Ready(Ok(()));
            }
            state.register(&waiter, context.waker())?;
            Poll::Pending
        });
        let Some(device) = device else {
            return wait.await;
        };
        device
            .loss()
            .while_live(wait)
            .await
            .map_err(|error| Error::from(device.render_error(error)))?
    }
}

impl DeviceReadyCall {
    /// Resume on the original logical thread. A newly held lock requires another preflight.
    pub async fn resume(
        self,
        process: &mut Process,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
    ) -> Result<Completion> {
        if process.process_id != self.process
            || host.guest_thread_id() != self.thread
            || host.interface(self.call.address)? != self.call.reference
        {
            return Err(Error::INVALID_CALL);
        }
        match self.capability {
            Some(ParkedCapability::Fence(fence))
                if host.interface(self.call.words[1])? != fence =>
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            Some(ParkedCapability::Event(handle, event))
                if !Arc::ptr_eq(&host.dxgi_retain_queue_event(handle)?, &event) =>
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            _ => {}
        }
        let interface = self.call.reference.interface;
        let args = &self.call.words[1..usize::from(self.call.signature.args)];
        let entry = process.entry(self.call.reference)?;
        if entry.thread_lock(host, interface, self.call.slot).is_some() {
            return Err(Error::WAS_STILL_DRAWING);
        }
        if let Some(context) = entry.object.dependent_queue(interface, self.call.slot)
            && !super::revision4::nonblocking(interface, self.call.slot, args)
        {
            context.check_submission(renderer)?;
        }
        process.invoke_method_frame(host, renderer, self.call).await
    }
}

// IDWriteTextAnalyzer::GetGdiCompatibleGlyphPlacements includes 21 arguments plus this.
const MAX_WORDS: usize = 22;

struct MethodFrame {
    address: u64,
    reference: InterfaceRef,
    slot: u32,
    frame: Frame,
    signature: Signature,
    words: [u64; MAX_WORDS],
}

impl MethodFrame {
    fn read(
        host: &impl Host,
        address: u64,
        reference: InterfaceRef,
        slot: u32,
        frame: Frame,
    ) -> Result<Self> {
        let signature = reference
            .interface
            .signature(slot)
            .ok_or(super::NO_INTERFACE)?;
        let words = frame.args(host, signature, Some(address))?;
        Ok(Self {
            address,
            reference,
            slot,
            frame,
            signature,
            words,
        })
    }
}

// Lock release, GPU completion, loss and process exit may all happen before the
// next guest poll. They compete for one wake of this logical call.
#[derive(Default)]
struct ParkedCall(Mutex<Option<Waker>>);

impl Wake for ParkedCall {
    fn wake(self: Arc<Self>) {
        let waker = self.0.lock().unwrap().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

async fn until_retired(
    work: impl Future<Output = Result<()>>,
    retired: &BlitCompletion,
) -> Result<()> {
    let mut work = pin!(work);
    let mut stop = pin!(retired.wait());
    let call = Arc::new(ParkedCall::default());
    let waker = Waker::from(call.clone());
    poll_fn(|cx| {
        let guest = cx.waker().clone();
        let prior = call.0.lock().unwrap().replace(guest);
        drop(prior);
        let mut parked = Context::from_waker(&waker);
        if stop.as_mut().poll(&mut parked).is_ready() {
            Poll::Ready(Err(Error::DEVICE_REMOVED))
        } else {
            work.as_mut().poll(&mut parked)
        }
    })
    .await
}

enum FenceDependency {
    Single(crate::graphics::fence::FenceWait),
    Multiple(crate::graphics::fence::MultipleWait),
}
pub struct FenceWaitFrame {
    wait: Result<FenceDependency>,
    retired: BlitCompletion,
    frame: Frame,
    signature: Signature,
}

impl FenceWaitFrame {
    pub async fn wait(self) -> Result<Completion> {
        let result = until_retired(
            async {
                match self.wait? {
                    FenceDependency::Single(wait) => wait.wait().await?,
                    FenceDependency::Multiple(wait) => wait.wait().await?,
                }
                Ok(())
            },
            &self.retired,
        )
        .await;
        self.signature.complete(self.frame, result.map(|_| 0))
    }
}

pub struct KeyedAcquireFrame {
    wait: Result<super::keyed::GuestAcquire>,
    frame: Frame,
    signature: Signature,
}

impl KeyedAcquireFrame {
    pub async fn wait(self) -> Result<Completion> {
        let result = match self.wait {
            Ok(wait) => wait.wait().await,
            Err(error) => Err(error),
        };
        self.signature.complete(self.frame, result)
    }
}

pub struct DesktopAcquireFrame {
    wait: Result<super::dxgi_capture::GuestCaptureAcquire>,
    frame: Frame,
    signature: Signature,
}

pub struct DesktopAcquireReply {
    reply: Result<super::dxgi_capture::GuestCaptureReply>,
    frame: Frame,
    signature: Signature,
}

impl DesktopAcquireFrame {
    pub async fn wait(self) -> DesktopAcquireReply {
        let reply = match self.wait {
            Ok(wait) => wait.wait().await,
            Err(error) => Err(error),
        };
        DesktopAcquireReply {
            reply,
            frame: self.frame,
            signature: self.signature,
        }
    }
}

impl DesktopAcquireReply {
    pub fn finish(self, process: &mut Process, host: &mut impl Host) -> Result<Completion> {
        let result = self.reply.and_then(|reply| reply.publish(process, host));
        self.signature.complete(self.frame, result)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Export {
    D2D1SinCos,
    D2D1Tan,
    D2D1Vec3Length,
    D2D1CreateFactory,
    D2D1GetGradientMeshInteriorPointsFromCoonsPatch,
    D2D1ComputeMaximumScaleFactor,
    D2D1MakeRotateMatrix,
    D2D1MakeSkewMatrix,
    D2D1IsMatrixInvertible,
    D2D1InvertMatrix,
    D2D1CreateDevice,
    D2D1CreateDeviceContext,
    DWriteCreateFactory,
    D3D10CreateDevice,
    D3D10CreateDeviceAndSwapChain,
    D3D10CreateDevice1,
    D3D10CreateDeviceAndSwapChain1,
    D3D12CreateDevice,
    D3D12GetInterface,
    D3D12SerializeRootSignature,
    D3D12SerializeVersionedRootSignature,
    D3D12CreateRootSignatureDeserializer,
    D3D12CreateVersionedRootSignatureDeserializer,
    D3D11On12CreateDevice,
    D3D11CreateDevice,
    D3D11CreateDeviceAndSwapChain,
    DxCoreCreateAdapterFactory,
    CreateDxgiFactory,
    CreateDxgiFactory1,
    CreateDxgiFactory2,
    DxgiGetDebugInterface1,
}

#[derive(Clone, Copy)]
pub(super) enum ReturnKind {
    HResult,
    Unsigned,
    Unsigned64,
    Pointer,
    Float,
    Void,
}

#[derive(Clone, Copy)]
pub(super) struct Signature {
    pub(super) args: u8,
    pub(super) float_arguments: u16,
    wide_arguments: u32,
    result: ReturnKind,
}

impl Signature {
    pub(super) const fn new(args: u8, result: ReturnKind) -> Self {
        Self {
            args,
            float_arguments: 0,
            wide_arguments: 0,
            result,
        }
    }

    pub(super) const fn with_wide_argument(mut self, position: u8) -> Self {
        self.wide_arguments |= 1 << position;
        self
    }

    pub(super) fn complete(self, frame: Frame, result: Result<u64>) -> Result<Completion> {
        let value = match self.result {
            ReturnKind::HResult => {
                ReturnValue::HResult(result.unwrap_or_else(|error| error.0.into()) as u32)
            }
            ReturnKind::Unsigned64 => ReturnValue::Unsigned64(result?),
            ReturnKind::Unsigned => ReturnValue::Unsigned(result? as u32),
            ReturnKind::Pointer => ReturnValue::Pointer(result?),
            ReturnKind::Float => ReturnValue::Float(f32::from_bits(result? as u32)),
            ReturnKind::Void => {
                result?;
                ReturnValue::Void
            }
        };
        Ok(Completion {
            value,
            x86_stack_argument_bytes: if matches!(frame, Frame::X86 { .. }) {
                (u32::from(self.args) + self.wide_arguments.count_ones()) * 4
            } else {
                0
            },
        })
    }
}

impl Frame {
    fn receiver(self, host: &impl Host) -> Result<u64> {
        match (self, host.pointer_width()) {
            (Self::X86 { stack_pointer }, PointerWidth::Bits32) => {
                memory::pointer(host, u64::from(stack_pointer) + 4)
            }
            (Self::X64 { integer, .. }, PointerWidth::Bits64) => Ok(integer[0]),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn args(
        self,
        host: &impl Host,
        signature: Signature,
        receiver: Option<u64>,
    ) -> Result<[u64; MAX_WORDS]> {
        let count = usize::from(signature.args);
        let mut words = [0; MAX_WORDS];
        let first = usize::from(receiver.is_some());
        words[0] = receiver.unwrap_or(0);
        if let Self::X86 { stack_pointer } = self
            && host.pointer_width() == PointerWidth::Bits32
            && signature.wide_arguments != 0
        {
            let address = u64::from(stack_pointer) + ((first + 1) * 4) as u64;
            let len = (count - first + signature.wide_arguments.count_ones() as usize) * 4;
            let mut raw = [0; MAX_WORDS * 8];
            memory::span(host, address, len)?;
            host.read(address, &mut raw[..len])?;
            let mut offset = 0;
            for (position, word) in words.iter_mut().enumerate().take(count).skip(first) {
                let bytes = if signature.wide_arguments & (1 << position) != 0 {
                    8
                } else {
                    4
                };
                let mut value = [0; 8];
                value[..bytes].copy_from_slice(&raw[offset..offset + bytes]);
                *word = u64::from_le_bytes(value);
                offset += bytes;
            }
            return Ok(words);
        }
        let (stack, bytes, stack_start) = match (self, host.pointer_width()) {
            (Self::X86 { stack_pointer }, PointerWidth::Bits32) => {
                (u64::from(stack_pointer), 4, first)
            }
            (
                Self::X64 {
                    stack_pointer,
                    integer,
                    xmm_low_word,
                },
                PointerWidth::Bits64,
            ) => {
                let registers = count.min(4);
                for position in first..registers {
                    words[position] = if signature.float_arguments & (1 << position) != 0 {
                        xmm_low_word[position].into()
                    } else {
                        integer[position]
                    };
                }
                (stack_pointer, 8, registers)
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if stack_start != count {
            let mut raw = [0; MAX_WORDS * 8];
            let address = stack
                .checked_add(((stack_start + 1) * bytes) as u64)
                .ok_or(POINTER)?;
            let len = (count - stack_start) * bytes;
            memory::span(host, address, len)?;
            host.read(address, &mut raw[..len])?;
            for (word, chunk) in words[stack_start..count]
                .iter_mut()
                .zip(raw[..len].chunks_exact(bytes))
            {
                let mut value = [0; 8];
                value[..bytes].copy_from_slice(chunk);
                *word = u64::from_le_bytes(value);
            }
        }
        Ok(words)
    }
}

impl Process {
    pub fn prepare_d3d10_call(
        &self,
        host: &impl Host,
        slot: u32,
        frame: Frame,
    ) -> Result<Option<DeviceCallWait>> {
        self.prepare_device_call(host, slot, frame)
    }

    /// Prepare a contended device call before the scheduler parks its logical thread.
    /// Recheck the call after waking in case a different thread entered the critical section.
    pub fn prepare_device_call(
        &self,
        host: &impl Host,
        slot: u32,
        frame: Frame,
    ) -> Result<Option<DeviceCallWait>> {
        let address = frame.receiver(host)?;
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        let entry = self.entry(reference)?;
        let (blocked, thread) = if let Some((state, thread, explicit)) =
            entry.thread_lock(host, reference.interface, slot)
        {
            let device = match &entry.object {
                super::Object::Canvas(value) => value.drawing_device(),
                super::Object::Immediate(context) => Some(context.device().dxgi_device().clone()),
                object => Some(
                    object
                        .d3d10_device()
                        .ok_or(super::NO_INTERFACE)?
                        .dxgi_device()
                        .clone(),
                ),
            };
            (
                BlockedBy::Thread {
                    state: Rc::downgrade(&state),
                    device,
                    explicit,
                },
                thread,
            )
        } else if let Some(context) = entry.object.dependent_queue(reference.interface, slot) {
            (BlockedBy::Queue(context), host.guest_thread_id())
        } else {
            return Ok(None);
        };
        let call = MethodFrame::read(host, address, reference, slot, frame)?;
        if matches!(blocked, BlockedBy::Queue(..))
            && super::revision4::nonblocking(
                reference.interface,
                slot,
                &call.words[1..usize::from(call.signature.args)],
            )
        {
            return Ok(None);
        }
        let capability = match slot {
            147 | 148 if reference.interface == super::Interface::DeviceContext4 => {
                Some(ParkedCapability::Fence(host.interface(call.words[1])?))
            }
            144 if reference
                .interface
                .derives(super::Interface::DeviceContext3)
                && call.words[2] != 0 =>
            {
                let handle = call.words[2];
                Some(ParkedCapability::Event(
                    handle,
                    host.dxgi_retain_queue_event(handle)?,
                ))
            }
            16 if reference.interface.derives(super::Interface::DxgiDevice2) => {
                let handle = call.words[1];
                Some(ParkedCapability::Event(
                    handle,
                    host.dxgi_retain_queue_event(handle)?,
                ))
            }
            _ => None,
        };
        let ready = DeviceReadyCall {
            process: self.process_id,
            thread,
            call,
            capability,
        };
        Ok(Some(DeviceCallWait {
            blocked,
            ready,
            retired: self.retirement.done.clone(),
        }))
    }

    /// Detach a null-event SetEventOnCompletion from the renderer and process.
    pub fn prepare_fence_wait(&self, host: &impl Host, frame: Frame) -> Result<FenceWaitFrame> {
        let address = frame.receiver(host)?;
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        let call = MethodFrame::read(host, address, reference, 9, frame)?;
        if call.words[2] != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(FenceWaitFrame {
            wait: match self.object(reference)? {
                super::Object::Fence(fence) => fence.wait(call.words[1]),
                super::Object::D3d12(super::d3d12::Object::Fence(fence)) => {
                    fence.wait(call.words[1]).map_err(Into::into)
                }
                _ => return Err(super::NO_INTERFACE),
            }
            .map(FenceDependency::Single),
            retired: self.retirement.done.clone(),
            frame,
            signature: call.signature,
        })
    }

    /// Capture Device1::SetEventOnMultipleFenceCompletion before parking the
    /// calling guest thread. Neither guest pointers nor renderer borrows survive.
    pub fn prepare_multiple_fence_wait(
        &self,
        host: &impl Host,
        frame: Frame,
    ) -> Result<FenceWaitFrame> {
        let address = frame.receiver(host)?;
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        if !reference.interface.derives(super::Interface::Device12_1) {
            return Err(super::NO_INTERFACE);
        }
        let call = MethodFrame::read(host, address, reference, 45, frame)?;
        if call.words[5] != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let super::Object::D3d12(super::d3d12::Object::Device(device)) = self.object(reference)?
        else {
            return Err(super::NO_INTERFACE);
        };
        let args = memory::Arguments::new(&call.words[1..6]);
        let wait = self
            .multiple_fences(host, device, args)
            .and_then(|wait| wait.ok_or(Error::INVALID_ARGUMENT))
            .map(FenceDependency::Multiple);
        Ok(FenceWaitFrame {
            wait,
            retired: self.retirement.done.clone(),
            frame,
            signature: call.signature,
        })
    }

    /// Decode AcquireNextFrame before the guest scheduler parks the calling thread.
    pub fn prepare_desktop_acquire(
        &self,
        host: &impl Host,
        frame: Frame,
    ) -> Result<DesktopAcquireFrame> {
        use super::{Interface, Object, dxgi_capture::GuestCaptureAcquire};

        let address = frame.receiver(host)?;
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        if reference.interface != Interface::DxgiOutputDuplication {
            return Err(super::NO_INTERFACE);
        }
        let Object::Duplication(duplication) = self.object(reference)? else {
            return Err(super::NO_INTERFACE);
        };
        let signature = reference.interface.signature(8).unwrap();
        let words = frame.args(host, signature, Some(address))?;
        let wait = GuestCaptureAcquire::prepare(
            host,
            reference,
            duplication,
            memory::Arguments::new(&words[1..4]),
        );
        Ok(DesktopAcquireFrame {
            wait,
            frame,
            signature,
        })
    }

    /// Decode a keyed-mutex acquire before handing the owned wait to the guest scheduler.
    pub fn prepare_keyed_acquire(
        &self,
        host: &impl Host,
        frame: Frame,
    ) -> Result<KeyedAcquireFrame> {
        use super::{Interface, Object};

        let address = frame.receiver(host)?;
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        if reference.interface != Interface::DxgiKeyedMutex {
            return Err(super::NO_INTERFACE);
        }
        let Object::Texture2D(texture) = self.object(reference)? else {
            return Err(super::NO_INTERFACE);
        };
        let signature = reference.interface.signature(8).unwrap();
        let words = frame.args(host, signature, Some(address))?;
        let wait =
            Self::prepare_dxgi_keyed_wait(host, texture, memory::Arguments::new(&words[1..3]));
        Ok(KeyedAcquireFrame {
            wait,
            frame,
            signature,
        })
    }

    pub async fn invoke_frame(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        slot: u32,
        frame: Frame,
    ) -> Result<Completion> {
        let address = frame.receiver(host)?;
        memory::span(host, address, memory::pointer_bytes(host))?;
        let reference = host.interface(address)?;
        self.object(reference)?;
        let call = MethodFrame::read(host, address, reference, slot, frame)?;
        self.invoke_method_frame(host, renderer, call).await
    }

    async fn invoke_method_frame(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        call: MethodFrame,
    ) -> Result<Completion> {
        let MethodFrame {
            address,
            reference,
            slot,
            frame,
            signature,
            words,
        } = call;
        let mut raised = None;
        let result = self
            .invoke_call(
                host,
                renderer,
                address,
                slot,
                &words[1..usize::from(signature.args)],
                &mut raised,
            )
            .await;
        if result == Err(Error::WAS_STILL_DRAWING)
            && self
                .entry(reference)?
                .thread_lock(host, reference.interface, slot)
                .is_some()
        {
            return Err(Error::WAS_STILL_DRAWING);
        }
        if let Some(error) = raised {
            return Ok(Completion {
                value: ReturnValue::NonContinuableException(error.0),
                x86_stack_argument_bytes: 0,
            });
        }
        signature.complete(frame, result)
    }

    pub async fn invoke_export(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        export: Export,
        frame: Frame,
    ) -> Result<Completion> {
        let count = match export {
            Export::D2D1GetGradientMeshInteriorPointsFromCoonsPatch => 16,
            Export::D2D1Tan
            | Export::D2D1ComputeMaximumScaleFactor
            | Export::D2D1IsMatrixInvertible
            | Export::D2D1InvertMatrix => 1,
            Export::D2D1SinCos | Export::D2D1Vec3Length | Export::D2D1MakeRotateMatrix => 3,
            Export::D2D1MakeSkewMatrix => 4,
            Export::D2D1CreateFactory => 4,
            Export::D2D1CreateDevice
            | Export::D2D1CreateDeviceContext
            | Export::DWriteCreateFactory => 3,
            Export::D3D10CreateDevice => 6,
            Export::D3D10CreateDeviceAndSwapChain => 8,
            Export::D3D10CreateDevice1 => 7,
            Export::D3D10CreateDeviceAndSwapChain1 => 9,
            Export::D3D12GetInterface | Export::D3D12SerializeVersionedRootSignature => 3,
            Export::D3D12CreateDevice
            | Export::D3D12SerializeRootSignature
            | Export::D3D12CreateRootSignatureDeserializer
            | Export::D3D12CreateVersionedRootSignatureDeserializer => 4,
            Export::D3D11On12CreateDevice | Export::D3D11CreateDevice => 10,
            Export::D3D11CreateDeviceAndSwapChain => 12,
            Export::DxCoreCreateAdapterFactory
            | Export::CreateDxgiFactory
            | Export::CreateDxgiFactory1 => 2,
            Export::CreateDxgiFactory2 | Export::DxgiGetDebugInterface1 => 3,
        };
        let signature = match export {
            Export::D2D1MakeRotateMatrix | Export::D2D1MakeSkewMatrix => {
                let angles = count - 2;
                let mut signature =
                    Signature::new(count, ReturnKind::Void).with_wide_argument(angles);
                signature.float_arguments = (1 << angles) - 1;
                signature
            }
            Export::D2D1IsMatrixInvertible | Export::D2D1InvertMatrix => {
                Signature::new(count, ReturnKind::Unsigned)
            }
            Export::D2D1GetGradientMeshInteriorPointsFromCoonsPatch => {
                Signature::new(count, ReturnKind::Void)
            }
            Export::D2D1SinCos | Export::D2D1Tan | Export::D2D1Vec3Length => {
                let mut signature = Signature::new(
                    count,
                    if matches!(export, Export::D2D1SinCos) {
                        ReturnKind::Void
                    } else {
                        ReturnKind::Float
                    },
                );
                signature.float_arguments = if matches!(export, Export::D2D1Vec3Length) {
                    7
                } else {
                    1
                };
                signature
            }
            Export::D2D1ComputeMaximumScaleFactor => Signature::new(count, ReturnKind::Float),
            _ => Signature::new(count, ReturnKind::HResult),
        };
        let words = frame.args(host, signature, None)?;
        let result = match export {
            Export::D2D1SinCos => {
                let (s, c) = f32::from_bits(words[0] as u32).sin_cos();
                host.publish(&[
                    super::Write {
                        address: words[1],
                        value: super::Value::Bytes(&s.to_le_bytes()),
                    },
                    super::Write {
                        address: words[2],
                        value: super::Value::Bytes(&c.to_le_bytes()),
                    },
                ])?;
                Ok(0)
            }
            Export::D2D1Tan => Ok(f32::from_bits(words[0] as u32).tan().to_bits().into()),
            Export::D2D1Vec3Length => {
                let [x, y, z] = [0, 1, 2].map(|i| f32::from_bits(words[i] as u32));
                Ok(x.hypot(y).hypot(z).to_bits().into())
            }
            Export::D2D1MakeRotateMatrix | Export::D2D1MakeSkewMatrix => {
                let center = super::canvas::point(words[usize::from(count) - 2]);
                let x = f32::from_bits(words[0] as u32);
                let matrix = if matches!(export, Export::D2D1MakeRotateMatrix) {
                    crate::direct2d::Matrix::rotate(x, center)
                } else {
                    crate::direct2d::Matrix::skew([x, f32::from_bits(words[1] as u32)], center)
                };
                memory::bytes(
                    host,
                    words[usize::from(count) - 1],
                    matrix.0.map(f32::to_le_bytes).as_flattened(),
                )
            }
            Export::D2D1IsMatrixInvertible | Export::D2D1InvertMatrix => {
                let matrix = crate::direct2d::Matrix(super::canvas::floats(host, words[0])?);
                if let Some(inverse) = matrix.inverse() {
                    if matches!(export, Export::D2D1InvertMatrix) {
                        memory::bytes(
                            host,
                            words[0],
                            inverse.0.map(f32::to_le_bytes).as_flattened(),
                        )?;
                    }
                    Ok(1)
                } else {
                    Ok(0)
                }
            }
            Export::D2D1GetGradientMeshInteriorPointsFromCoonsPatch => {
                super::canvas::coons_interior(host, &words)
            }
            Export::D2D1ComputeMaximumScaleFactor => {
                let matrix = crate::direct2d::Matrix(super::canvas::floats(host, words[0])?);
                Ok(matrix.maximum_scale_factor().to_bits().into())
            }
            Export::D2D1CreateDevice | Export::D2D1CreateDeviceContext => {
                self.d2d_device(host, renderer, export, words[0], words[1], words[2])
            }
            Export::D2D1CreateFactory => {
                self.canvas_factory(host, false, words[0] as u32, words[1], words[2], words[3])
            }
            Export::DWriteCreateFactory => {
                self.canvas_factory(host, true, words[0] as u32, words[1], 0, words[2])
            }
            Export::D3D10CreateDevice
            | Export::D3D10CreateDeviceAndSwapChain
            | Export::D3D10CreateDevice1
            | Export::D3D10CreateDeviceAndSwapChain1 => {
                self.d3d10_create(
                    host,
                    renderer,
                    &words[..usize::from(count)],
                    matches!(
                        export,
                        Export::D3D10CreateDevice1 | Export::D3D10CreateDeviceAndSwapChain1
                    ),
                    matches!(
                        export,
                        Export::D3D10CreateDeviceAndSwapChain
                            | Export::D3D10CreateDeviceAndSwapChain1
                    ),
                )
                .await
            }
            Export::D3D12SerializeRootSignature
            | Export::D3D12SerializeVersionedRootSignature
            | Export::D3D12CreateRootSignatureDeserializer
            | Export::D3D12CreateVersionedRootSignatureDeserializer => {
                self.root_export(host, export, words[..4].try_into().unwrap())
            }
            Export::D3D12GetInterface => self.agility_interface(host, words[0], words[1], words[2]),
            Export::D3D12CreateDevice => {
                self.d3d12_create_device(host, renderer, words[..4].try_into().unwrap())
            }
            Export::D3D11On12CreateDevice => {
                self.d3d11_on12_create_device(host, renderer, words[..10].try_into().unwrap())
            }
            Export::D3D11CreateDevice => self
                .d3d11_create_device(host, renderer, words[..10].try_into().unwrap())
                .map(|()| u64::from(words[7] == 0 && words[9] == 0)),
            Export::D3D11CreateDeviceAndSwapChain => {
                self.d3d11_create_device_and_swap_chain_status(
                    host,
                    renderer,
                    words[..12].try_into().unwrap(),
                )
                .await
            }
            Export::DxCoreCreateAdapterFactory => {
                self.dxcore_create_adapter_factory(host, words[0], words[1])
            }
            Export::CreateDxgiFactory | Export::CreateDxgiFactory1 => self
                .create_dxgi_factory(host, words[0], words[1])
                .map(|()| 0),
            Export::CreateDxgiFactory2 => self
                .create_dxgi_factory_with_flags(host, words[0] as u32, words[1], words[2])
                .map(|()| 0),
            Export::DxgiGetDebugInterface1 => {
                self.dxgi_get_debug_interface(host, words[0] as u32, words[1], words[2])
            }
        };
        signature.complete(frame, result)
    }
}
