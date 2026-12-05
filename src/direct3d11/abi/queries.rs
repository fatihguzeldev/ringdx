use super::{
    ContextMethod, DeviceMethod, Error, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result,
    Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{
        Device, EventQuery, OcclusionPredicate, OcclusionQuery, PipelineStatisticsQuery,
        StreamOutputStatisticsQuery, TimestampDisjointQuery, TimestampQuery,
    },
    graphics::{PipelineStatistics, Renderer},
};

#[derive(Clone)]
pub(super) enum Query {
    Event(EventQuery),
    Occlusion(OcclusionQuery),
    Timestamp(TimestampQuery),
    TimestampDisjoint(TimestampDisjointQuery),
    Predicate(OcclusionPredicate),
    StreamOutputStatistics(StreamOutputStatisticsQuery),
    PipelineStatistics(PipelineStatisticsQuery),
}

impl Query {
    pub(super) fn device(&self) -> Device {
        match self {
            Self::Event(query) => query.device(),
            Self::Occlusion(query) => query.device(),
            Self::Timestamp(query) => query.device(),
            Self::TimestampDisjoint(query) => query.device(),
            Self::Predicate(query) => query.device(),
            Self::StreamOutputStatistics(query) => query.device(),
            Self::PipelineStatistics(query) => query.device(),
        }
    }

    pub(super) fn interface(&self) -> Interface {
        if matches!(self, Self::Predicate(..)) {
            Interface::Predicate
        } else {
            Interface::Query
        }
    }

    pub(super) fn weak_native(&self) -> crate::direct3d11::WeakNative {
        match self {
            Self::Event(query) => query.weak_native(),
            Self::Occlusion(query) => query.weak_native(),
            Self::Timestamp(query) => query.weak_native(),
            Self::TimestampDisjoint(query) => query.weak_native(),
            Self::Predicate(query) => query.weak_native(),
            Self::StreamOutputStatistics(query) => query.weak_native(),
            Self::PipelineStatistics(query) => query.weak_native(),
        }
    }

    pub(super) fn size(&self) -> u32 {
        match self {
            Self::Event(_) | Self::Predicate(..) => 4,
            Self::Occlusion(_) | Self::Timestamp(_) => 8,
            Self::TimestampDisjoint(_) | Self::StreamOutputStatistics(_) => 16,
            Self::PipelineStatistics(_) => PipelineStatistics::SIZE as u32,
        }
    }

    fn interval_active(&self) -> Option<bool> {
        Some(match self {
            Self::Occlusion(query) => query.is_active(),
            Self::TimestampDisjoint(query) => query.is_active(),
            Self::Predicate(query) => query.is_active(),
            Self::StreamOutputStatistics(query) => query.is_active(),
            Self::PipelineStatistics(query) => query.is_active(),
            Self::Event(_) | Self::Timestamp(_) => return None,
        })
    }

    pub(super) fn d3d10_size(&self) -> u32 {
        if matches!(self, Self::PipelineStatistics(_)) {
            64
        } else {
            self.size()
        }
    }

    pub(super) fn desc(&self) -> [u8; 8] {
        let (kind, flags): (u32, u32) = match self {
            Self::Event(_) => (0, 0),
            Self::Occlusion(_) => (1, 0),
            Self::Timestamp(_) => (2, 0),
            Self::TimestampDisjoint(_) => (3, 0),
            Self::PipelineStatistics(_) => (4, 0),
            Self::Predicate(query) => query.descriptor(),
            Self::StreamOutputStatistics(query) => (
                query.stream().map_or(6, |stream| 8 + u32::from(stream) * 2),
                0,
            ),
        };
        let mut desc = [0; 8];
        desc[..4].copy_from_slice(&kind.to_le_bytes());
        desc[4..].copy_from_slice(&flags.to_le_bytes());
        desc
    }
}

fn stream(kind: u32) -> Option<u8> {
    (kind >= 8).then(|| ((kind - 8) / 2) as u8)
}

impl Process {
    pub(super) fn create_query(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        method: DeviceMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        self.create_query_interface(host, device, method, args, false)
    }

    pub(super) fn create_query1(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        self.create_query_interface(host, device, DeviceMethod::CreateQuery, args, true)
    }

    fn create_query_interface(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        method: DeviceMethod,
        args: Arguments<'_>,
        versioned: bool,
    ) -> Result<u64> {
        args.count(2)?;
        let (kind, flags, context_type) = if versioned {
            let bytes = memory::read::<12>(host, args[0])?;
            (
                memory::at_u32(&bytes, 0),
                memory::at_u32(&bytes, 4),
                memory::at_u32(&bytes, 8),
            )
        } else {
            let bytes = memory::read::<8>(host, args[0])?;
            (memory::at_u32(&bytes, 0), memory::at_u32(&bytes, 4), 0)
        };
        let d3d10 = device.2.d3d10.is_some();
        if context_type > 4 || (d3d10 && kind > 7) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let query = match (method, kind, flags) {
            (DeviceMethod::CreateQuery, 0, 0) => Query::Event(device.create_event_query()?),
            (DeviceMethod::CreateQuery, 1, 0) => Query::Occlusion(device.create_occlusion_query()?),
            (DeviceMethod::CreateQuery, 2, 0) => Query::Timestamp(device.create_timestamp_query()?),
            (DeviceMethod::CreateQuery, 3, 0) => {
                Query::TimestampDisjoint(device.create_timestamp_disjoint_query()?)
            }
            (DeviceMethod::CreateQuery, 4, 0) => {
                Query::PipelineStatistics(device.create_pipeline_statistics_query()?)
            }
            (method, 5, 0 | 1) if method == DeviceMethod::CreatePredicate || d3d10 => {
                Query::Predicate(device.create_occlusion_predicate_with_hint(flags != 0)?)
            }
            (DeviceMethod::CreateQuery, 6 | 8 | 10 | 12 | 14, 0) => {
                Query::StreamOutputStatistics(device.create_stream_output_statistics(stream(kind))?)
            }
            (
                DeviceMethod::CreatePredicate | DeviceMethod::CreateQuery,
                7 | 9 | 11 | 13 | 15,
                0,
            ) => Query::Predicate(
                device
                    .create_stream_output_overflow_predicate(stream(kind))?
                    .with_context_type(context_type),
            ),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if args[1] == 0 {
            return Ok(1);
        }
        let interface = if versioned {
            Interface::Query1
        } else if method == DeviceMethod::CreateQuery {
            Interface::Query
        } else {
            query.interface()
        };
        self.output(host, args[1], Object::Query(query, context_type), interface)?;
        Ok(0)
    }

    pub(super) fn query_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        if method == ContextMethod::GetPredication {
            args.count(2)?;
            let (query, value) = match context {
                Object::Immediate(ctx) => ctx.predication(),
                Object::Deferred(ctx) => ctx.borrow().predication(),
                _ => unreachable!(),
            };
            let mut writes = Vec::with_capacity(2);
            let value_bytes = u32::from(value).to_le_bytes();
            if args[1] != 0 {
                memory::span(host, args[1], 4)?;
                writes.push(Write {
                    address: args[1],
                    value: Value::Bytes(&value_bytes),
                });
            }
            if args[0] != 0 {
                memory::span(host, args[0], memory::pointer_bytes(host))?;
                let reference = query
                    .map(|query| {
                        let context_type = query.context_type();
                        self.export(
                            Object::Query(Query::Predicate(query), context_type),
                            Interface::Predicate,
                        )
                    })
                    .transpose()?;
                writes.push(Write {
                    address: args[0],
                    value: Value::Interface(reference),
                });
            }
            self.publish(host, &writes)?;
            return Ok(0);
        }
        if method == ContextMethod::SetPredication {
            args.count(2)?;
            let query = if args[0] == 0 {
                None
            } else {
                let Object::Query(Query::Predicate(query), _) =
                    self.get(host, args[0], Interface::Predicate)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                Some(query)
            };
            let value = args.u32(1) != 0;
            match context {
                Object::Immediate(ctx) => ctx.set_predication(query.as_ref(), value)?,
                Object::Deferred(ctx) => ctx.borrow_mut().set_predication(query.as_ref(), value)?,
                _ => unreachable!(),
            }
            return Ok(0);
        }
        args.count(if method == ContextMethod::GetData {
            4
        } else {
            1
        })?;
        let Object::Query(query, _) = self.get(host, args[0], Interface::Asynchronous)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        self.query_operation(host, renderer, context, method, query, args)
    }

    pub(super) fn d3d10_query_method(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        query: Query,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let data = method == ContextMethod::GetData;
        args.count(if data { 3 } else { 0 })?;
        let interval = query.interval_active();
        if method == ContextMethod::Begin && interval != Some(false)
            || method == ContextMethod::End && interval == Some(false)
        {
            return Ok(0);
        }
        let words = if data {
            [0, args[0], args[1], args[2]]
        } else {
            [0; 4]
        };
        self.query_operation(
            host,
            renderer,
            context,
            method,
            query,
            Arguments::new(&words),
        )
    }

    fn query_operation(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        context: &Object,
        method: ContextMethod,
        query: Query,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match (context, method, &query) {
            (Object::Immediate(ctx), ContextMethod::Begin, Query::Occlusion(query)) => {
                ctx.begin_occlusion_query(query)?
            }
            (Object::Immediate(ctx), ContextMethod::Begin, Query::PipelineStatistics(query)) => {
                ctx.begin_pipeline_statistics(query)?
            }
            (
                Object::Immediate(ctx),
                ContextMethod::Begin,
                Query::StreamOutputStatistics(query),
            ) => ctx.begin_stream_output_statistics(query)?,
            (Object::Immediate(ctx), ContextMethod::Begin, Query::Predicate(query)) => {
                ctx.begin_occlusion_predicate(query)?
            }
            (Object::Immediate(ctx), ContextMethod::Begin, Query::TimestampDisjoint(query)) => {
                ctx.begin_timestamp_disjoint(renderer, query)?
            }
            (Object::Immediate(ctx), ContextMethod::End, Query::Event(query)) => {
                ctx.end_event(renderer, query)?
            }
            (Object::Immediate(ctx), ContextMethod::End, Query::Occlusion(query)) => {
                ctx.end_occlusion_query(renderer, query)?
            }
            (Object::Immediate(ctx), ContextMethod::End, Query::PipelineStatistics(query)) => {
                ctx.end_pipeline_statistics(renderer, query)?
            }
            (Object::Immediate(ctx), ContextMethod::End, Query::StreamOutputStatistics(query)) => {
                ctx.end_stream_output_statistics(renderer, query)?
            }
            (Object::Immediate(ctx), ContextMethod::End, Query::Predicate(query)) => {
                ctx.end_occlusion_predicate(renderer, query)?
            }
            (Object::Immediate(ctx), ContextMethod::End, Query::Timestamp(query)) => {
                ctx.end_timestamp(renderer, query)?
            }
            (Object::Immediate(ctx), ContextMethod::End, Query::TimestampDisjoint(query)) => {
                ctx.end_timestamp_disjoint(renderer, query)?
            }
            (Object::Deferred(ctx), ContextMethod::Begin, Query::Occlusion(query)) => {
                ctx.borrow_mut().begin_occlusion_query(query)?
            }
            (Object::Deferred(ctx), ContextMethod::Begin, Query::PipelineStatistics(query)) => {
                ctx.borrow_mut().begin_pipeline_statistics(query)?
            }
            (Object::Deferred(ctx), ContextMethod::Begin, Query::StreamOutputStatistics(query)) => {
                ctx.borrow_mut().begin_stream_output_statistics(query)?
            }
            (Object::Deferred(ctx), ContextMethod::Begin, Query::Predicate(query)) => {
                ctx.borrow_mut().begin_occlusion_predicate(query)?
            }
            (Object::Deferred(ctx), ContextMethod::End, Query::Occlusion(query)) => {
                ctx.borrow_mut().end_occlusion_query(query)?
            }
            (Object::Deferred(ctx), ContextMethod::End, Query::PipelineStatistics(query)) => {
                ctx.borrow_mut().end_pipeline_statistics(query)?
            }
            (Object::Deferred(ctx), ContextMethod::End, Query::StreamOutputStatistics(query)) => {
                ctx.borrow_mut().end_stream_output_statistics(query)?
            }
            (Object::Deferred(ctx), ContextMethod::End, Query::Predicate(query)) => {
                ctx.borrow_mut().end_occlusion_predicate(query)?
            }
            (Object::Deferred(ctx), ContextMethod::End, Query::Event(query)) => {
                ctx.borrow_mut().end_event(query)?
            }
            (Object::Deferred(ctx), ContextMethod::End, Query::Timestamp(query)) => {
                ctx.borrow_mut().end_timestamp(query)?
            }
            (Object::Deferred(ctx), ContextMethod::Begin, Query::TimestampDisjoint(query)) => {
                ctx.borrow_mut().begin_timestamp_disjoint(query)?
            }
            (Object::Deferred(ctx), ContextMethod::End, Query::TimestampDisjoint(query)) => {
                ctx.borrow_mut().end_timestamp_disjoint(query)?
            }
            (Object::Immediate(ctx), ContextMethod::GetData, query) => {
                let legacy = self.d3d10_projection;
                let length = if args[1] == 0 || legacy && args.u32(2) == 0 {
                    0
                } else if legacy {
                    query.d3d10_size()
                } else {
                    query.size()
                };
                if length != args.u32(2) || args.u32(3) & !1 != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if legacy
                    && (query.interval_active() == Some(true)
                        || matches!(&query, Query::Predicate(predicate) if predicate.descriptor() == (5, 1)))
                {
                    return Err(Error::INVALID_CALL);
                }
                if length == 0 {
                    let ready = match &query {
                        Query::Event(query) => ctx.get_event_data(query)?,
                        Query::Occlusion(query) => ctx.occlusion_query_ready(query)?,
                        Query::Predicate(query) => ctx.occlusion_predicate_ready(query)?,
                        Query::StreamOutputStatistics(query) => {
                            ctx.stream_output_statistics_ready(query)?
                        }
                        Query::PipelineStatistics(query) => ctx.pipeline_statistics_ready(query)?,
                        Query::Timestamp(query) => ctx.timestamp_ready(query)?,
                        Query::TimestampDisjoint(query) => ctx.timestamp_disjoint_ready(query)?,
                    };
                    return Ok(u64::from(!ready));
                }
                let mut data = [0; PipelineStatistics::SIZE];
                let ready = match query {
                    Query::Event(query) => ctx
                        .get_event_data(query)?
                        .then(|| data[..4].copy_from_slice(&1u32.to_le_bytes())),
                    Query::Occlusion(query) => ctx
                        .get_occlusion_query_data(query)?
                        .map(|count| data[..8].copy_from_slice(&count.to_le_bytes())),
                    Query::StreamOutputStatistics(query) => {
                        ctx.get_stream_output_statistics_data(query)?.map(|result| {
                            data[..8].copy_from_slice(&result.primitives_written.to_le_bytes());
                            data[8..16]
                                .copy_from_slice(&result.primitives_storage_needed.to_le_bytes());
                        })
                    }
                    Query::PipelineStatistics(query) => {
                        ctx.get_pipeline_statistics(query)?.map(|result| {
                            for (output, value) in data.chunks_exact_mut(8).zip(result.counters()) {
                                output.copy_from_slice(&value.to_le_bytes());
                            }
                        })
                    }
                    Query::Predicate(query) => ctx
                        .get_occlusion_predicate_data(query)?
                        .map(|value| data[..4].copy_from_slice(&u32::from(value).to_le_bytes())),
                    Query::Timestamp(query) => ctx
                        .get_timestamp_data(query)?
                        .map(|time| data[..8].copy_from_slice(&time.to_le_bytes())),
                    Query::TimestampDisjoint(query) => {
                        ctx.get_timestamp_disjoint_data(query)?.map(|result| {
                            data[..8].copy_from_slice(&result.frequency.to_le_bytes());
                            data[8..12].copy_from_slice(&u32::from(result.disjoint).to_le_bytes());
                        })
                    }
                };
                if ready.is_none() {
                    return Ok(1);
                }
                if length != 0 {
                    memory::bytes(host, args[1], &data[..length as usize])?;
                }
            }
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }
}
