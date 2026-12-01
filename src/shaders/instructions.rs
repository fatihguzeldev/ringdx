use super::{
    SamplerDimension, ShaderError, ShaderModule, ShaderStage,
    pipeline::{TextureSlot, stage_id},
    tokens::{Op, Read, Reg},
};
use std::{collections::BTreeSet, fmt::Write as _};
pub(super) const LANES: [char; 4] = ['x', 'y', 'z', 'w'];
pub(super) fn accessed(m: &ShaderModule) -> BTreeSet<Reg> {
    let mut regs = BTreeSet::new();
    for i in m.instructions() {
        if let Some(w) = i.output {
            regs.insert(w.reg);
            if w.indexed {
                regs.insert(Reg(15, 0));
                regs.extend(m.semantics.keys().filter(|r| r.0 == 6).copied());
            }
        }
        for s in i.inputs.iter().chain(i.condition.iter()) {
            if s.reg.0 != 18 {
                regs.insert(s.reg);
            }
            if let Some((addr, _)) = s.relative {
                if s.reg.0 == 1 {
                    regs.extend(m.semantics.keys().filter(|r| r.0 == 1).copied());
                }
                regs.insert(addr);
            }
        }
    }
    regs
}
pub(super) fn emit_float_reader(out: &mut String, m: &ShaderModule) {
    let st = stage_id(m.stage());
    let lim = m.profile.limit(2);
    writeln!(
        out,
        "fn {st}_f(n:i32)->vec4f {{ if n<0 || n>={lim} {{return vec4f(0);}}"
    )
    .unwrap();
    for (r, bits) in &m.literals {
        if r.0 == 2 {
            writeln!(
                out,
                "if n=={} {{return bitcast<vec4f>(vec4u({}u,{}u,{}u,{}u));}}",
                r.1, bits[0], bits[1], bits[2], bits[3]
            )
            .unwrap()
        }
    }
    writeln!(out, "return {st}.f[n];}}").unwrap();
}
fn local_banks(m: &ShaderModule) -> BTreeSet<u8> {
    accessed(m)
        .into_iter()
        .map(|r| r.0)
        .filter(|n| !matches!(n, 2 | 7 | 10 | 14 | 18))
        .collect()
}
pub(super) fn declare_locals(out: &mut String, m: &ShaderModule) {
    for bank in local_banks(m) {
        writeln!(out, "var b{bank}:array<vec4f,{}>;", m.profile.limit(bank)).unwrap();
    }
}
pub(super) fn emit_subroutines(
    out: &mut String,
    m: &ShaderModule,
    textures: &[TextureSlot],
) -> Result<(), ShaderError> {
    if m.subroutines.is_empty() {
        return Ok(());
    }
    let banks = local_banks(m);
    let parameters = banks
        .iter()
        .map(|&bank| {
            format!(
                "b{bank}:ptr<function,array<vec4f,{}>>",
                m.profile.limit(bank)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    for (id, routine) in &m.subroutines {
        writeln!(out, "fn {}_sub{id}({parameters}) {{", stage_id(m.stage())).unwrap();
        emit_body(out, m, textures, &routine.code, None)?;
        out.push_str("}\n");
    }
    Ok(())
}
fn source_expr(m: &ShaderModule, s: Read) -> String {
    let Reg(b, n) = s.reg;
    let st = stage_id(m.stage());
    let index = if let Some((addr, lane)) = s.relative {
        format!(
            "{n}+i32(clamp(b{}[{}].{},-1048576.,1048576.))",
            addr.0, addr.1, LANES[lane as usize]
        )
    } else {
        n.to_string()
    };
    let expr = match b {
        2 if m.stage() == ShaderStage::Pixel && m.profile.major == 1 => {
            format!("clamp({st}_f({index}),vec4f(-1),vec4f(1))")
        }
        2 => format!("{st}_f({index})"),
        7 | 14 => {
            if let Some(bits) = m.literals.get(&s.reg) {
                if b == 14 {
                    format!("vec4f({}.)", u32::from(bits[0] != 0))
                } else {
                    format!(
                        "vec4f(bitcast<vec4i>(vec4u({}u,{}u,{}u,{}u)))",
                        bits[0], bits[1], bits[2], bits[3]
                    )
                }
            } else if b == 14 {
                format!("vec4f(f32({st}.b[{n}].x!=0u))")
            } else {
                format!("vec4f({st}.i[{n}])")
            }
        }
        10 => "vec4f(0)".into(),
        _ if s.relative.is_some() => format!(
            "select(vec4f(0),b{b}[clamp({index},0,{})],{index}>=0 && {index}<{})",
            m.profile.limit(b) - 1,
            m.profile.limit(b)
        ),
        _ => format!("b{b}[{index}]"),
    };
    let lanes: String = s.lanes.map(|v| LANES[v as usize]).into_iter().collect();
    let v = format!("({expr}).{lanes}");
    match s.modifier {
        1 => format!("(-{v})"),
        2 => format!("({v}-.5)"),
        3 => format!("(.5-{v})"),
        4 => format!("({v}*2.-1.)"),
        5 => format!("(1.-{v}*2.)"),
        6 => format!("(1.-{v})"),
        7 => format!("(2.*{v})"),
        8 => format!("(-2.*{v})"),
        9 => format!("({v}/{v}.z)"),
        10 => format!("({v}/{v}.w)"),
        11 => format!("abs({v})"),
        12 => format!("(-abs({v}))"),
        13 => format!("vec4f({v}==vec4f(0))"),
        _ => v,
    }
}
// Derivatives of interpolated inputs are well defined even when neighboring pixels
// take different branches. WGSL evaluates them before entering those branches.
fn hoist_gradient(
    prefix: &mut String,
    m: &ShaderModule,
    pc: usize,
    input: Read,
    value: &str,
    op: &str,
) -> String {
    let name = format!("{op}_{pc}");
    if let Some((address, lane)) = input.relative {
        let base = source_expr(m, input);
        let count = m.profile.limit(input.reg.0);
        let entries = (0..count)
            .map(|n| {
                let source = source_expr(
                    m,
                    Read {
                        reg: Reg(input.reg.0, n),
                        relative: None,
                        ..input
                    },
                );
                format!("{op}({})", value.replace(&base, &source))
            })
            .collect::<Vec<_>>()
            .join(",");
        writeln!(prefix, "let {name}=array({entries});").unwrap();
        let i = format!(
            "({}+i32(clamp(b{}[{}].{},-1048576.,1048576.)))",
            input.reg.1, address.0, address.1, LANES[lane as usize]
        );
        format!(
            "({name}[clamp({i},0,{})]*f32({i}>=0 && {i}<{count}))",
            count - 1
        )
    } else {
        writeln!(prefix, "let {name}={op}({value});").unwrap();
        name
    }
}
fn compare(ctrl: u8) -> &'static str {
    match ctrl {
        1 => ">",
        2 => "==",
        3 => ">=",
        4 => "<",
        5 => "!=",
        6 => "<=",
        _ => unreachable!(),
    }
}
pub(super) fn emit_code(
    out: &mut String,
    m: &ShaderModule,
    textures: &[TextureSlot],
    write_depth: bool,
) -> Result<(), ShaderError> {
    emit_body(out, m, textures, &m.code, Some(write_depth))
}
fn emit_body(
    out: &mut String,
    m: &ShaderModule,
    textures: &[TextureSlot],
    code: &[super::tokens::Instruction],
    entry_depth: Option<bool>,
) -> Result<(), ShaderError> {
    use Op::*;
    let subroutine = entry_depth.is_none();
    let meter_entry = !subroutine && m.meter_entry;
    let insertion = out.len();
    let mut gradients = String::new();
    if !subroutine {
        writeln!(out, "var remaining={}u;", super::MAX_EXECUTED_INSTRUCTIONS).unwrap();
    }
    if meter_entry {
        out.push_str("loop {\n");
    }
    let mut nesting = 0;
    let mut deferred_writes = String::new();
    let args = if m.subroutines.is_empty() {
        String::new()
    } else {
        local_banks(m)
            .into_iter()
            .map(|bank| format!("{}b{bank}", if subroutine { "" } else { "&" }))
            .collect::<Vec<_>>()
            .join(",")
    };
    for (pc, i) in code.iter().enumerate() {
        if (meter_entry || nesting != 0) && m.block_costs[pc] != 0 {
            let cost = m.block_costs[pc];
            writeln!(
                out,
                "if remaining < {cost}u {{remaining=0u;break;}} remaining-={cost}u;"
            )
            .unwrap();
        }
        if i.op == Call {
            writeln!(
                out,
                "{}_sub{}({args});",
                stage_id(m.stage()),
                i.inputs[0].reg.1
            )
            .unwrap();
            continue;
        }
        let args = i
            .inputs
            .iter()
            .map(|s| source_expr(m, *s))
            .collect::<Vec<_>>();
        let a = || &args[0];
        let b = || &args[1];
        let c = || &args[2];
        match i.op {
            Nop | Phase => continue,
            If | IfC => {
                let test = if i.op == If {
                    format!("{}.x!=0.", a())
                } else {
                    format!("{}.x {} {}.x", a(), compare(i.control), b())
                };
                writeln!(out, "if ({test}) {{").unwrap();
                continue;
            }
            Else => {
                out.push_str("} else {\n");
                continue;
            }
            EndIf => {
                out.push_str("}\n");
                continue;
            }
            Rep | Loop => {
                let counts = args.last().unwrap();
                writeln!(out, "let count{pc}=vec4i({counts});").unwrap();
                if i.op == Loop {
                    writeln!(out, "let prior{pc}=b15[0];").unwrap()
                }
                writeln!(
                    out,
                    "for(var it{pc}=0;it{pc}<clamp(count{pc}.x,0,255);it{pc}++){{"
                )
                .unwrap();
                if nesting != 0 {
                    out.push_str("if (remaining==0u) {break;}\nremaining--;\n");
                }
                if i.op == Loop {
                    writeln!(
                        out,
                        "b15[0]=vec4f(f32(count{pc}.y)+f32(it{pc})*f32(count{pc}.z));"
                    )
                    .unwrap()
                }
                nesting += 1;
                continue;
            }
            EndRep | EndLoop => {
                nesting -= 1;
                out.push_str("}\n");
                if i.op == EndLoop {
                    writeln!(out, "b15[0]=prior{};", i.jump).unwrap()
                }
                continue;
            }
            Break => {
                out.push_str("break;\n");
                continue;
            }
            BreakP | BreakC => {
                let test = if i.op == BreakP {
                    format!("{}.x!=0.", a())
                } else {
                    format!("{}.x {} {}.x", a(), compare(i.control), b())
                };
                writeln!(out, "if ({test}) {{break;}}").unwrap();
                continue;
            }
            TexDepth | Depth32 if entry_depth != Some(true) => continue,
            TexDepth => {
                out.push_str("out.depth=clamp(select(b0[5].x/b0[5].y,1.,b0[5].y==0.),0.,1.);\n");
                continue;
            }
            Depth32 => {
                let slot = i.output.unwrap().reg.1;
                writeln!(out,"let divider{pc}=dot(iterator[{slot}].xyz,{}.xyz);out.depth=clamp(select(b3[{}].x/divider{pc},1.,divider{pc}==0.),0.,1.);",a(),slot-1).unwrap();
                continue;
            }
            Kill => {
                let w = i.output.unwrap().reg;
                let old_iter = m.profile.major == 1 && m.profile.minor < 4;
                let operand = if old_iter {
                    format!("iterator[{}]", w.1)
                } else {
                    format!("b{}[{}]", w.0, w.1)
                };
                let width = if m.profile.major == 1 { "xyz" } else { "xyzw" };
                writeln!(
                    out,
                    "if any({operand}.{width}<vec{}f(0)) {{discard;}}",
                    width.len()
                )
                .unwrap();
                continue;
            }
            _ => (),
        }
        let w = i.output.unwrap();
        let dest = if w.indexed {
            writeln!(
                out,
                "let dst{pc}={}+i32(clamp(b15[0].x,-1048576.,1048576.));",
                w.reg.1
            )
            .unwrap();
            format!("b6[dst{pc}]")
        } else {
            format!("b{}[{}]", w.reg.0, w.reg.1)
        };
        let value = match i.op {
            Mov | Mova => a().clone(),
            Add => format!("{}+{}", a(), b()),
            Sub => format!("{}-{}", a(), b()),
            Mul => format!("{}*{}", a(), b()),
            Mad => format!("{}*{}+{}", a(), b(), c()),
            Rcp => format!("vec4f(1./{}.x)", a()),
            Rsq => format!("vec4f(inverseSqrt(abs({}.x)))", a()),
            Dp3 => format!("vec4f(dot({}.xyz,{}.xyz))", a(), b()),
            Dp4 => format!("vec4f(dot({},{}))", a(), b()),
            Min => format!("min({},{})", a(), b()),
            Max => format!("max({},{})", a(), b()),
            Slt => format!("vec4f({}<{})", a(), b()),
            Sge => format!("vec4f({}>={})", a(), b()),
            Exp | ExpP if i.op == Exp || m.profile.major >= 2 => format!("vec4f(exp2({}.x))", a()),
            Log | LogP if i.op == Log || m.profile.major >= 2 => {
                format!("vec4f(log2(abs({}.x)))", a())
            }
            ExpP => format!("vec4f(exp2(floor({0}.x)),fract({0}.x),exp2({0}.x),1.)", a()),
            LogP => format!(
                "vec4f(floor(log2(abs({0}.x))),abs({0}.x)/exp2(floor(log2(abs({0}.x)))),log2(abs({0}.x)),1.)",
                a()
            ),
            Lit => format!(
                "vec4f(1.,max(0.,{0}.x),select(0.,pow(max(0.,{0}.y),clamp({0}.w,-127.996,127.996)),{0}.x>0.),1.)",
                a()
            ),
            Dst => format!("vec4f(1.,{}.y*{}.y,{}.z,{}.w)", a(), b(), a(), b()),
            Lrp => format!("mix({},{},{})", c(), b(), a()),
            Frc => format!("fract({})", a()),
            Pow => format!("vec4f(pow(abs({}.x),{}.x))", a(), b()),
            Crs => format!("vec4f(cross({}.xyz,{}.xyz),1.)", a(), b()),
            Sgn => format!("sign({})", a()),
            Abs => format!("abs({})", a()),
            Nrm => format!(
                "({0}*select(inverseSqrt(dot({0}.xyz,{0}.xyz)),3.4028234e38,dot({0}.xyz,{0}.xyz)==0.))",
                a()
            ),
            SinCos => format!("vec4f(cos({0}.x),sin({0}.x),0.,0.)", a()),
            Cmp => format!("select({},{},{}>=vec4f(0))", c(), b(), a()),
            Cnd => format!(
                "select({},{},{}>vec4f(.5))",
                c(),
                b(),
                if m.profile.minor < 4 {
                    format!("{}.wwww", a())
                } else {
                    a().clone()
                }
            ),
            Dp2Add => format!("vec4f(dot({}.xy,{}.xy)+{}.x)", a(), b(), c()),
            Ddx | Ddy => {
                let op = if i.op == Ddx { "dpdx" } else { "dpdy" };
                if !subroutine && m.pixel_flow.gradients.contains(&pc) {
                    hoist_gradient(&mut gradients, m, pc, i.inputs[0], a(), op)
                } else {
                    format!("{op}({})", a())
                }
            }
            SetP => format!("vec4f({}{}{})", a(), compare(i.control), b()),
            TexCoord if args.is_empty() => {
                format!("clamp(iterator[{}],vec4f(0),vec4f(1))", w.reg.1)
            }
            TexCoord => a().clone(),
            Bem => format!(
                "vec4f({0}.xy+vec2f(dot(ff.bump_matrix[{2}].xz,{1}.xy),dot(ff.bump_matrix[{2}].yw,{1}.xy)),0,0)",
                a(),
                b(),
                w.reg.1
            ),
            Bump | BumpL | Pad32 | Sample32 | Pad33 | Sample33 | Spec33 | VSpec33 | DotSample
            | TexDot | Tex33 => super::model_one::texture_value(i.op, w.reg.1, &args, textures),
            Tex | TexLod | TexGrad | TexRegAr | TexRegGb | TexRegRgb => {
                let slot = if m.profile.major == 1 {
                    w.reg.1
                } else {
                    i.inputs[1].reg.1
                } as u8;
                let texture = textures
                    .iter()
                    .find(|t| t.stage == m.stage() && t.register == slot)
                    .unwrap();
                let dim = texture.dimension;
                let coords = if args.is_empty() {
                    format!("iterator[{}]", w.reg.1)
                } else {
                    a().clone()
                };
                let uv = match i.op {
                    TexRegAr | TexRegGb => {
                        let axes = if i.op == TexRegAr { "wx" } else { "yz" };
                        if dim == SamplerDimension::D2 {
                            format!("{coords}.{axes}")
                        } else {
                            format!("vec3f({coords}.{axes},0.)")
                        }
                    }
                    _ => format!(
                        "{coords}.{}",
                        if dim == SamplerDimension::D2 {
                            "xy"
                        } else {
                            "xyz"
                        }
                    ),
                };
                let uv = if i.control == 1 {
                    format!("({uv}/{coords}.w)")
                } else {
                    uv
                };
                use super::sampling::{Lod, read};
                let w = format!("{coords}.w");
                let expr = match i.op {
                    TexLod => read(texture, &uv, Lod::Level(&w)),
                    TexGrad => {
                        let axes = if dim == SamplerDimension::D2 {
                            "xy"
                        } else {
                            "xyz"
                        };
                        read(
                            texture,
                            &uv,
                            Lod::Grad(
                                &format!("{}.{axes}", c()),
                                &format!("{}.{axes}", args[3]),
                                "0.",
                            ),
                        )
                    }
                    Tex if !subroutine && m.pixel_flow.gradients.contains(&pc) => {
                        let dx = hoist_gradient(&mut gradients, m, pc, i.inputs[0], &uv, "dpdx");
                        let dy = hoist_gradient(&mut gradients, m, pc, i.inputs[0], &uv, "dpdy");
                        read(
                            texture,
                            &uv,
                            Lod::Grad(&dx, &dy, if i.control == 2 { &w } else { "0." }),
                        )
                    }
                    _ if i.control == 2 => read(texture, &uv, Lod::Bias(&w)),
                    _ => read(texture, &uv, Lod::Implicit),
                };
                if m.profile.major >= 3 {
                    let sw: String = i.inputs[1]
                        .lanes
                        .map(|v| LANES[v as usize])
                        .into_iter()
                        .collect();
                    format!("({expr}).{sw}")
                } else {
                    expr
                }
            }
            M44 | M43 | M34 | M33 | M32 => {
                let (cols, rows) = i.op.matrix().unwrap();
                let axes = &"xyzw"[..cols];
                let mut result = Vec::new();
                for j in 0..4 {
                    if j < rows {
                        let mut base = i.inputs[1];
                        base.reg.1 += j as u16;
                        result.push(format!(
                            "dot({}.{axes},{}.{axes})",
                            a(),
                            source_expr(m, base)
                        ))
                    } else {
                        result.push("0.".into())
                    }
                }
                format!("vec4f({})", result.join(","))
            }
            _ => {
                return Err(ShaderError::unsupported(
                    0,
                    "shader operation has no lowering",
                ));
            }
        };
        let mut value = if w.scale != 0 {
            format!("({value})*{:e}", 2f32.powi(i32::from(w.scale)))
        } else {
            value
        };
        if w.reg == Reg(3, 0) && m.stage() == ShaderStage::Vertex {
            value = format!(
                "{}({value})",
                if m.profile.major == 1 {
                    "floor"
                } else {
                    "round"
                }
            )
        }
        if m.stage() == ShaderStage::Pixel && m.profile.major == 1 && w.reg.0 == 0 && !w.saturate {
            value = format!("clamp({value},vec4f(-8.),vec4f(8.))");
        }
        if w.saturate {
            value = format!("clamp({value},vec4f(0),vec4f(1))")
        }
        writeln!(out, "let val{pc}={value};").unwrap();
        if let Some(test) = i.condition {
            writeln!(out, "let guard{pc}={}!=vec4f(0);", source_expr(m, test)).unwrap()
        }
        if i.coissue {
            out.push_str(&deferred_writes);
            deferred_writes.clear();
        }
        let writes = if code.get(pc + 1).is_some_and(|next| next.coissue) {
            &mut deferred_writes
        } else {
            &mut *out
        };
        if w.indexed {
            writeln!(writes, "if dst{pc}>=0 && dst{pc}<12 {{").unwrap();
        }
        for (lane, ch) in LANES.iter().enumerate() {
            if w.mask & (1 << lane) != 0 {
                if i.condition.is_some() {
                    writeln!(writes, "if guard{pc}.{ch} {{ {dest}.{ch}=val{pc}.{ch}; }}").unwrap()
                } else {
                    writeln!(writes, "{dest}.{ch}=val{pc}.{ch};").unwrap()
                }
            }
        }
        if w.indexed {
            writes.push_str("}\n");
        }
    }
    if meter_entry {
        out.push_str("break;\n}\n");
    }
    if !gradients.is_empty() {
        out.insert_str(insertion, &gradients);
    }
    Ok(())
}
