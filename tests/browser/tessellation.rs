#[wasm_bindgen]
pub fn tessellation_shader_sources() -> Result<js_sys::Array, JsValue> {
    use ringdx::shaders::dxbc::{DomainShader, HullShader};
    let (hull, domain) = modern_shader_bytes::triangle_tessellation_shaders(2.);
    let hull = HullShader::parse(&hull).map_err(js)?;
    let domain = DomainShader::parse(&domain).map_err(js)?;
    hull.link_domain(&domain).map_err(js)?;
    Ok([
        JsValue::from_str(hull.source()),
        JsValue::from_str(domain.source()),
    ]
    .into_iter()
    .collect())
}
