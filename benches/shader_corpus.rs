#[path = "support/shader_corpus.rs"]
mod corpus;
use ringdx::shaders::{PipelineShader, ShaderModule, ShaderVersionPolicy::D3d8, VertexLayout};
use std::{
    collections::HashSet,
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    time::{Duration, Instant},
};

fn summary(name: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    println!(
        "{name}: count={} p50_ns={} p95_ns={} total_ms={:.3}",
        samples.len(),
        samples[samples.len() / 2].as_nanos(),
        samples[samples.len() * 95 / 100].as_nanos(),
        samples.iter().sum::<Duration>().as_secs_f64() * 1000.
    );
}
fn main() {
    let layout = VertexLayout::from_fvf(D3d8, 0x42).unwrap();
    let mut identities = HashSet::new();
    let mut parse = vec![];
    let mut link = vec![];
    let mut compile = vec![];
    for variant in 0..4096 {
        let payload = corpus::pixel_function(variant);
        let start = Instant::now();
        let pixel = ShaderModule::parse(D3d8, black_box(&payload)).unwrap();
        parse.push(start.elapsed());
        let start = Instant::now();
        let program = PipelineShader::assemble(None, Some(&pixel), &layout).unwrap();
        link.push(start.elapsed());
        let source = program.source();
        let start = Instant::now();
        let module = naga::front::wgsl::parse_str(source).unwrap();
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        );
        black_box(validator.validate(&module).unwrap());
        compile.push(start.elapsed());
        let mut digest = DefaultHasher::new();
        source.hash(&mut digest);
        assert!(
            identities.insert(digest.finish()),
            "duplicate WGSL for {variant}"
        );
    }
    summary("bytecode_parse", &mut parse);
    summary("wgsl_link", &mut link);
    summary("naga_parse_and_validate", &mut compile);
}
