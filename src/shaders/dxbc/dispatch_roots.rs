//! Specialization of a counted dispatch. One workgroup traverses the actual
//! record count. The count SRV also carries a per-execution address directory.
use super::{ComputeShader, StorageAccess};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Argument {
    Words { slot: u32, first: u32, count: u32 },
    Constant(u32),
    Storage(u32, StorageAccess),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub action: u32,
    pub fields: Vec<(u32, Argument)>,
}

#[derive(Debug)]
pub(super) struct Specialization {
    pub(super) source: String,
    #[cfg(target_arch = "wasm32")]
    pub(super) layout: Layout,
}

impl ComputeShader {
    pub(crate) fn set_dispatch_roots(&mut self, layout: &Layout) {
        let source = layout.lower(self, self.source.clone());
        self.roots = Some(Box::new(Specialization {
            source,
            #[cfg(target_arch = "wasm32")]
            layout: layout.clone(),
        }));
    }
}

impl Layout {
    pub(super) fn lower(&self, shader: &ComputeShader, mut source: String) -> String {
        let [.., records, directory] = shader.storage_buffers() else {
            unreachable!()
        };
        let records = records.binding();
        let directory = directory.binding();
        let mut declarations = String::new();
        let mut setup = String::new();
        let mut constants = Vec::new();
        // Directory word zero is the count. Each subsequent pair selects
        // a run of (lo, hi, length in words, base word) descriptors.
        writeln!(
            declarations,
            "
fn dx_stream_view(field:u32, address:vec2u, mask:u32)->vec2u {{
    if (address.x & mask) != 0u {{return vec2u(0u);}}
    let rows=cs_load{directory}(4u+field*8u,0u,3u).xy;
    for(var i=0u;i<rows.y;i++) {{
        let row=cs_load{directory}((rows.x+4u*i)*4u,0u,15u);
        let carry=u32(address.x<row.x);
        let word=(address.x-row.x)>>2u;
        if address.y>=carry && address.y-carry==row.y && word<row.z {{
            return vec2u(row.w+word,row.z-word);
        }}
    }}
    return vec2u(0u);
}}"
        )
        .unwrap();
        for (i, &(offset, arg)) in self.fields.iter().enumerate() {
            let row = format!("dx_row_{i}");
            if !matches!(arg, Argument::Words { .. }) {
                let mask = if matches!(arg, Argument::Constant(_)) {
                    255
                } else {
                    3
                };
                writeln!(setup,"let {row}=dx_stream_view({i}u,cs_load{records}(record,{offset}u,3u).xy,{mask}u);").unwrap();
            }
            if let Argument::Storage(slot, access) = arg {
                let index = shader
                    .storage_buffers()
                    .iter()
                    .find(|s| s.slot == slot && s.access == access)
                    .unwrap()
                    .bounds_index();
                let bound = format!("cs_bounds[{index}]");
                let local = format!("dx_stream_bounds_{index}");
                source = source.replace(&bound, &local);
                writeln!(declarations, "var<private> {local}:vec4u;").unwrap();
                writeln!(
                    setup,
                    "{local}=vec4u({bound}.x+{row}.x,{row}.y,{bound}.zw);"
                )
                .unwrap();
                continue;
            }
            let slot = match arg {
                Argument::Words { slot, .. } | Argument::Constant(slot) => slot,
                _ => unreachable!(),
            };
            let regs = shader
                .constant_buffers()
                .iter()
                .find(|cb| cb.slot == slot)
                .unwrap()
                .registers;
            let name = format!("cb_cs_{slot}");
            let local = format!("dx_stream_{name}");
            if !constants.contains(&slot) {
                constants.push(slot);
                source = source.replace(&format!("{name}["), &format!("{local}["));
                writeln!(declarations, "var<private> {local}:array<vec4u,{regs}>;").unwrap();
                writeln!(
                    setup,
                    "for(var j=0u;j<{regs}u;j++){{{local}[j]={name}[j];}}"
                )
                .unwrap();
            }
            match arg {
                Argument::Words { first, count, .. } => {
                    for n in 0..count.min((regs * 4).saturating_sub(first)) {
                        let word = first + n;
                        writeln!(
                            setup,
                            "{local}[{}u][{}u]=cs_load{records}(record,{}u,1u).x;",
                            word / 4,
                            word % 4,
                            offset + n * 4
                        )
                        .unwrap();
                    }
                }
                Argument::Constant(_) => {
                    writeln!(setup,"for(var j=0u;j<{regs}u;j++){{
                        if j*4u+4u<={row}.y {{ {local}[j]=cs_load{directory}(({row}.x+j*4u)*4u,0u,15u); }}
                        else {{ {local}[j]=vec4u(0u); }}
                    }}").unwrap();
                }
                _ => unreachable!(),
            }
        }
        // Only the two markers in the generated counted entry point are
        // substituted. Apply after selecting the physical SRV and UAV layout.
        source = source
            .replace("/* stream roots */", &setup)
            .replace("/* stream action */0u", &format!("{}u", self.action));
        declarations.push_str(&source);
        declarations
    }
}
