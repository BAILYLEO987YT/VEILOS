//! Fixed functions for the shader engine: a program written in GLSL for
//! the state that's set (kept by that state), and the values of the
//! built-in uniforms. GL 1.1's own drawing doesn't come here (lib.rs);
//! what GL 1.2 to 1.5 added does, and all of it in framebuffer objects.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{format, vec};

use crate::glsl::lex::Log;
use crate::glsl::link::{self, Program, Wishes};
use crate::glsl::types::B;
use crate::glsl::{self, Stage};
use crate::tex::{T_1D, T_3D, T_CUBE, T_RECT};
use crate::*;

pub const COLOR_SUM: u32 = 0x8458;
pub const RESCALE: u32 = 0x803A;
pub const POINT_SPRITE: u32 = 0x8861;
pub const COMBINE: u32 = 0x8570;
/// Texture coordinate generation modes of GL 1.3.
const NORMAL_MAP: u32 = 0x8511;
const REFLECTION_MAP: u32 = 0x8512;

impl Ctx {
    /// The target unit `u` samples: the highest one enabled that's
    /// complete.
    fn unit_target(&mut self, u: usize) -> Option<usize> {
        for t in [T_CUBE, T_3D, T_RECT, tex::T_2D, T_1D] {
            if self.tex_on[u][t] {
                let s = self.x.sampler[u];
                let p = self.sh().samplers.get(&s).copied();
                let o = self.bound(u, t);
                let p = p.unwrap_or(o.p);
                return (o.complete(&p) > 0).then_some(t);
            }
        }
        None
    }

    /// The state a vertex program depends on.
    fn vertex_key(&self, targets: &[Option<usize>; UNITS]) -> Vec<u32> {
        let mut k = vec![0];
        let mut f = 0u32;
        let mut bit = |on: bool| f = f << 1 | on as u32;
        let lit = self.on(GL_LIGHTING);
        bit(lit);
        bit(self.on(GL_NORMALIZE));
        bit(self.on(RESCALE));
        bit(self.light.two_side);
        bit(self.light.local_viewer);
        bit(self.x.s.color_control == 0x81FA);
        bit(self.on(GL_COLOR_MATERIAL));
        bit(self.on(GL_FOG));
        bit(self.x.s.fog_source == 0x8451);
        bit(self.on(COLOR_SUM));
        bit(self.x.s.point.atten != [1.0, 0.0, 0.0]);
        bit((0..8).any(|i| self.on(GL_CLIP_PLANE0 + i)));
        k[0] = f;
        if lit {
            let mut l = 0;
            for (i, x) in self.light.lights.iter().enumerate() {
                if x.on {
                    l |= (1 | ((x.position[3] != 0.0) as u32) << 1 | ((x.spot_cutoff != 180.0) as u32) << 2) << (i * 4);
                }
            }
            k.push(l);
            if self.on(GL_COLOR_MATERIAL) {
                k.extend([self.light.cm_face, self.light.cm_mode]);
            }
        }
        for u in 0..UNITS {
            if targets[u].is_none() {
                continue;
            }
            let m = self.stacks[2 + u].last().unwrap();
            k.push(0x100 | (u as u32) << 4 | (*m != IDENTITY) as u32);
            k.extend(self.texgen[u].iter().map(|g| if g.on { g.mode } else { 0 }));
        }
        k
    }

    fn vertex_source(&self, targets: &[Option<usize>; UNITS]) -> String {
        let mut s = String::from("#version 120\nvoid main() {\n gl_Position = gl_ModelViewProjectionMatrix * gl_Vertex;\n vec4 eye = gl_ModelViewMatrix * gl_Vertex;\n vec3 e3 = eye.xyz / eye.w;\n");
        let lit = self.on(GL_LIGHTING);
        let gen = |m: u32| (0..UNITS).any(|u| targets[u].is_some() && self.texgen[u].iter().any(|g| g.on && g.mode == m));
        if lit || gen(GL_SPHERE_MAP) || gen(NORMAL_MAP) || gen(REFLECTION_MAP) {
            s += " vec3 n = gl_NormalMatrix * gl_Normal;\n";
            if self.on(GL_NORMALIZE) {
                s += " n = normalize(n);\n";
            } else if self.on(RESCALE) {
                s += " n *= gl_NormalScale;\n";
            }
        }
        if (0..8).any(|i| self.on(GL_CLIP_PLANE0 + i)) {
            s += " gl_ClipVertex = eye;\n";
        }
        if lit {
            let faces = if self.light.two_side { 2 } else { 1 };
            let separate = self.x.s.color_control == 0x81FA;
            for f in 0..faces {
                let m = ["gl_FrontMaterial", "gl_BackMaterial"][f];
                let cm = self.on(GL_COLOR_MATERIAL) && match self.light.cm_face {
                    GL_FRONT => f == 0,
                    GL_BACK => f == 1,
                    _ => true,
                };
                let pick = |name: &str, modes: &[u32]| if cm && modes.contains(&self.light.cm_mode) { String::from("gl_Color") } else { format!("{m}.{name}") };
                let (em, am, di, sp) = (pick("emission", &[GL_EMISSION]), pick("ambient", &[GL_AMBIENT, GL_AMBIENT_AND_DIFFUSE]), pick("diffuse", &[GL_DIFFUSE, GL_AMBIENT_AND_DIFFUSE]), pick("specular", &[GL_SPECULAR]));
                s += &format!(" {{ vec3 N = {}n; vec4 A = {am}, D = {di}, S = {sp}; vec3 c = {em}.rgb + A.rgb * gl_LightModel.ambient.rgb; vec3 sc = vec3(0.0);\n", if f == 1 { "-" } else { "" });
                for (i, l) in self.light.lights.iter().enumerate().filter(|l| l.1.on) {
                    s += &format!("  {{ float k = 1.0; vec3 L = gl_LightSource[{i}].position.xyz;\n");
                    if l.position[3] != 0.0 {
                        s += &format!("  L = L / gl_LightSource[{i}].position.w - e3; float d = length(L); k = 1.0 / (gl_LightSource[{i}].constantAttenuation + d * (gl_LightSource[{i}].linearAttenuation + d * gl_LightSource[{i}].quadraticAttenuation));\n");
                    }
                    s += "  L = normalize(L);\n";
                    if l.spot_cutoff != 180.0 {
                        s += &format!("  float sd = dot(-L, normalize(gl_LightSource[{i}].spotDirection)); k *= sd < gl_LightSource[{i}].spotCosCutoff ? 0.0 : pow(max(sd, 0.0), gl_LightSource[{i}].spotExponent);\n");
                    }
                    let half = if self.light.local_viewer { "normalize(L + normalize(-e3))" } else { "normalize(L + vec3(0.0, 0.0, 1.0))" };
                    s += &format!("  float nl = dot(N, L); c += k * (gl_LightSource[{i}].ambient.rgb * A.rgb + max(nl, 0.0) * gl_LightSource[{i}].diffuse.rgb * D.rgb);\n  if (nl > 0.0) sc += k * pow(max(dot(N, {half}), 0.0), {m}.shininess) * gl_LightSource[{i}].specular.rgb * S.rgb; }}\n");
                }
                let side = ["Front", "Back"][f];
                if separate {
                    s += &format!("  gl_{side}Color = clamp(vec4(c, D.a), 0.0, 1.0); gl_{side}SecondaryColor = clamp(vec4(sc, 0.0), 0.0, 1.0); }}\n");
                } else {
                    s += &format!("  gl_{side}Color = clamp(vec4(c + sc, D.a), 0.0, 1.0); gl_{side}SecondaryColor = vec4(0.0); }}\n");
                }
            }
        } else {
            s += " gl_FrontColor = clamp(gl_Color, 0.0, 1.0); gl_FrontSecondaryColor = clamp(gl_SecondaryColor, 0.0, 1.0);\n";
        }
        if self.on(GL_FOG) {
            s += if self.x.s.fog_source == 0x8451 { " gl_FogFragCoord = gl_FogCoord;\n" } else { " gl_FogFragCoord = abs(e3.z);\n" };
        }
        if self.x.s.point.atten != [1.0, 0.0, 0.0] {
            s += " float pd = length(e3); gl_PointSize = clamp(gl_Point.size * inversesqrt(gl_Point.distanceConstantAttenuation + pd * (gl_Point.distanceLinearAttenuation + pd * gl_Point.distanceQuadraticAttenuation)), gl_Point.sizeMin, gl_Point.sizeMax);\n";
        }
        for u in 0..UNITS {
            if targets[u].is_none() {
                continue;
            }
            s += &format!(" {{ vec4 t = gl_MultiTexCoord{u};\n");
            let g = &self.texgen[u];
            let any = |m: u32| g.iter().any(|g| g.on && g.mode == m);
            if any(GL_SPHERE_MAP) || any(REFLECTION_MAP) {
                s += "  vec3 r = reflect(normalize(e3), n);\n";
            }
            if any(GL_SPHERE_MAP) {
                s += "  float m = 2.0 * sqrt(r.x * r.x + r.y * r.y + (r.z + 1.0) * (r.z + 1.0));\n";
            }
            for (k, g) in g.iter().enumerate().filter(|g| g.1.on) {
                let c = ["x", "y", "z", "w"][k];
                let p = ["S", "T", "R", "Q"][k];
                s += &match g.mode {
                    GL_OBJECT_LINEAR => format!("  t.{c} = dot(gl_Vertex, gl_ObjectPlane{p}[{u}]);\n"),
                    GL_EYE_LINEAR => format!("  t.{c} = dot(eye, gl_EyePlane{p}[{u}]);\n"),
                    GL_SPHERE_MAP => format!("  t.{c} = r.{c} / m + 0.5;\n"),
                    NORMAL_MAP => format!("  t.{c} = n.{c};\n"),
                    _ => format!("  t.{c} = r.{c};\n"),
                };
            }
            if *self.stacks[2 + u].last().unwrap() != IDENTITY {
                s += &format!("  t = gl_TextureMatrix[{u}] * t;\n");
            }
            s += &format!("  gl_TexCoord[{u}] = t; }}\n");
        }
        s + "}\n"
    }

    fn fragment_key(&mut self, targets: &[Option<usize>; UNITS]) -> Vec<u32> {
        let mut k = vec![1 | (self.on(GL_FOG) as u32) << 1 | (self.sums() as u32) << 2 | self.fog.mode << 8];
        for u in 0..UNITS {
            let Some(t) = targets[u] else { continue };
            let (base, cmp) = self.unit_format(u, t);
            k.extend([0x100 | (u as u32) << 4 | t as u32, base as u32 | (cmp as u32) << 8, self.tex_env[u]]);
            if self.tex_env[u] == COMBINE {
                let c = &self.x.s.combine[u];
                k.extend([c.rgb, c.alpha, c.scale[0], c.scale[1]]);
                k.extend(c.src.iter().chain(&c.op).flatten());
            }
        }
        k
    }

    /// Whether the secondary colour is added after texturing.
    fn sums(&self) -> bool {
        if self.on(GL_LIGHTING) { self.x.s.color_control == 0x81FA } else { self.on(COLOR_SUM) }
    }

    /// The bound texture's base format, and whether it compares depths.
    fn unit_format(&mut self, u: usize, t: usize) -> (fmt::Base, bool) {
        let s = self.x.sampler[u];
        let cmp = self.sh().samplers.get(&s).map(|p| p.cmp_mode);
        let o = self.bound(u, t);
        let b = o.level(0, o.base.max(0) as usize).map_or(fmt::Base::Rgba, |i| i.i.base);
        let depth = matches!(b, fmt::Base::Depth | fmt::Base::DepthStencil);
        // A depth texture counts as what its mode makes of it.
        let eff = if depth { match o.depth_mode { 0x8049 => fmt::Base::I, GL_ALPHA => fmt::Base::A, _ => fmt::Base::L } } else { b };
        (eff, depth && cmp.unwrap_or(o.p.cmp_mode) == 0x884E && t != T_CUBE)
    }

    fn fragment_source(&mut self, targets: &[Option<usize>; UNITS]) -> String {
        use fmt::Base::*;
        let mut s = String::from("#version 120\n");
        for u in 0..UNITS {
            let Some(t) = targets[u] else { continue };
            let (_, cmp) = self.unit_format(u, t);
            let ty = match t {
                T_1D => if cmp { "sampler1DShadow" } else { "sampler1D" },
                T_3D => "sampler3D",
                T_CUBE => "samplerCube",
                T_RECT => if cmp { "sampler2DRectShadow" } else { "sampler2DRect" },
                _ => if cmp { "sampler2DShadow" } else { "sampler2D" },
            };
            s += &format!("uniform {ty} u{u};\n");
        }
        s += "void main() {\n vec4 c = gl_Color;\n";
        for u in 0..UNITS {
            let Some(t) = targets[u] else { continue };
            let (_, cmp) = self.unit_format(u, t);
            let f = match t {
                T_1D => if cmp { "shadow1DProj" } else { "texture1DProj" },
                T_3D => "texture3DProj",
                T_CUBE => "textureCube",
                T_RECT => if cmp { "shadow2DRectProj" } else { "texture2DRectProj" },
                _ => if cmp { "shadow2DProj" } else { "texture2DProj" },
            };
            s += &format!(" vec4 t{u} = {f}(u{u}, gl_TexCoord[{u}]{});\n", if t == T_CUBE { ".xyz" } else { "" });
        }
        for u in 0..UNITS {
            let Some(t) = targets[u] else { continue };
            let (b, _) = self.unit_format(u, t);
            let tx = format!("t{u}");
            let (color, alpha) = (!matches!(b, A), !matches!(b, L | Rgb | R | Rg));
            let env = self.tex_env[u];
            if env == COMBINE {
                let c = self.x.s.combine[u];
                let arg = |p: usize, i: usize| {
                    let src = match c.src[p][i] {
                        0x1702 => tx.clone(),
                        0x8576 => format!("gl_TextureEnvColor[{u}]"),
                        0x8577 => "gl_Color".into(),
                        x @ 0x84C0..=0x84C7 => if targets[x as usize - 0x84C0].is_some() { format!("t{}", x - 0x84C0) } else { "vec4(1.0)".into() },
                        _ => "p".into(),
                    };
                    let v = match c.op[p][i] {
                        0x300 => if p == 0 { format!("{src}.rgb") } else { format!("{src}.a") },
                        0x301 => format!("(1.0 - {src}.rgb)"),
                        0x302 => format!("{src}.a"),
                        _ => format!("(1.0 - {src}.a)"),
                    };
                    if p == 0 { format!("vec3({v})") } else { v }
                };
                let func = |p: usize, f: u32| {
                    let a = |i| arg(p, i);
                    match f {
                        0x1E01 => a(0),
                        0x2100 => format!("{} * {}", a(0), a(1)),
                        0x0104 => format!("{} + {}", a(0), a(1)),
                        0x8574 => format!("{} + {} - 0.5", a(0), a(1)),
                        0x8575 => format!("mix({}, {}, {})", a(1), a(0), a(2)),
                        0x84E7 => format!("{} - {}", a(0), a(1)),
                        _ => format!("vec3(4.0 * dot({} - 0.5, {} - 0.5))", a(0), a(1)),
                    }
                };
                s += " { vec4 p = c;\n";
                s += &format!("  c.rgb = clamp(({}) * {}.0, 0.0, 1.0);\n", func(0, c.rgb), c.scale[0]);
                if c.rgb == 0x86AF {
                    s += "  c.a = c.r; }\n";
                } else {
                    s += &format!("  c.a = clamp(({}) * {}.0, 0.0, 1.0); }}\n", func(1, c.alpha), c.scale[1]);
                }
                continue;
            }
            // GL 2.1's tables 3.14 and 3.15.
            let (rgb, a) = match env {
                GL_REPLACE => (color.then(|| format!("{tx}.rgb")), alpha.then(|| format!("{tx}.a"))),
                GL_DECAL => (Some(if matches!(b, Rgba) { format!("mix(c.rgb, {tx}.rgb, {tx}.a)") } else { format!("{tx}.rgb") }), None),
                GL_BLEND => (color.then(|| format!("mix(c.rgb, gl_TextureEnvColor[{u}].rgb, {tx}.rgb)")), alpha.then(|| if b == I { format!("mix(c.a, gl_TextureEnvColor[{u}].a, {tx}.a)") } else { format!("c.a * {tx}.a") })),
                GL_ADD => (color.then(|| format!("c.rgb + {tx}.rgb")), alpha.then(|| if b == I { format!("c.a + {tx}.a") } else { format!("c.a * {tx}.a") })),
                _ => (color.then(|| format!("c.rgb * {tx}.rgb")), alpha.then(|| format!("c.a * {tx}.a"))),
            };
            let (rgb, a) = (rgb.unwrap_or("c.rgb".into()), a.unwrap_or("c.a".into()));
            s += &format!(" c = clamp(vec4({rgb}, {a}), 0.0, 1.0);\n");
        }
        if self.sums() {
            s += " c.rgb = min(c.rgb + gl_SecondaryColor.rgb, 1.0);\n";
        }
        if self.on(GL_FOG) {
            s += match self.fog.mode {
                GL_LINEAR_FOG => " float f = (gl_Fog.end - abs(gl_FogFragCoord)) * gl_Fog.scale;\n",
                GL_EXP2 => " float f = gl_Fog.density * gl_FogFragCoord; f = exp(-f * f);\n",
                _ => " float f = exp(-gl_Fog.density * abs(gl_FogFragCoord));\n",
            };
            s += " c.rgb = mix(gl_Fog.color.rgb, c.rgb, clamp(f, 0.0, 1.0));\n";
        }
        s + " gl_FragColor = c;\n}\n"
    }

    /// The program for the fixed-function state, with a user program's
    /// shaders in place of the stages it has.
    pub(crate) fn fixed_program(&mut self) -> Option<Arc<Program>> {
        let targets: [Option<usize>; UNITS] = core::array::from_fn(|u| if self.tex_on[u].contains(&true) { self.unit_target(u) } else { None });
        let user = self.x.prog;
        let l = if user != 0 { self.sh().progs.get(&user) } else { None };
        let (mut vs, mut fs, mut key) = (true, true, Vec::new());
        let mut shaders: Vec<glsl::Shader> = Vec::new();
        if let Some(o) = l {
            let k = o.linked.as_ref()?;
            vs = k.p.vs.is_none();
            fs = k.p.fs.is_none();
            shaders = k.shaders.clone();
            key.push(o.generation);
        }
        // A user's vertex shader may give any texture coordinates; units
        // with textures are sampled all the same.
        key.push(vs as u32 | (fs as u32) << 1);
        if vs {
            // (A user's fragment shader may read any coordinate set.)
            let all: [Option<usize>; UNITS] = if fs { targets } else { [Some(0); UNITS] };
            key.extend(self.vertex_key(&all));
        }
        if fs {
            key.extend(self.fragment_key(&targets));
        }
        if let Some(i) = self.x.ffp.iter().position(|f| f.0 == key) {
            // The ones in use stay at the end.
            let f = self.x.ffp.remove(i);
            let p = f.1.clone();
            self.x.ffp.push(f);
            return Some(p);
        }
        if vs {
            let all: [Option<usize>; UNITS] = if fs { targets } else { [Some(0); UNITS] };
            shaders.push(glsl::compile(&self.vertex_source(&all), Stage::Vertex, true));
        }
        if fs {
            let src = self.fragment_source(&targets);
            shaders.push(glsl::compile(&src, Stage::Fragment, true));
        }
        let mut log = Log::default();
        let refs: Vec<&glsl::Shader> = shaders.iter().collect();
        let asked = l.map(|o| (o.attribs.clone(), o.frag_data.clone(), o.feedback.clone())).unwrap_or_default();
        let mut p = link::link(&refs, &Wishes { attribs: &asked.0, frag_data: &asked.1, feedback: &asked.2 }, &mut log)?;
        // The generated samplers' units.
        for u in &p.uniforms {
            if fs && matches!(u.ty.b, B::Samp(_)) {
                if let Some(n) = u.name.strip_prefix('u').and_then(|n| n.parse::<u32>().ok()) {
                    p.init[u.at] = n;
                }
            }
        }
        let p = Arc::new(p);
        if self.x.ffp.len() >= 256 {
            self.x.ffp.remove(0);
        }
        self.x.ffp.push((key, p.clone()));
        Some(p)
    }

    /// Put the built-in uniforms' values into `vals`.
    pub(crate) fn fill_builtins(&self, p: &Program, vals: &mut [u32]) {
        let mat = |i: usize| -> Mat { *self.stacks[i].last().unwrap() };
        for l in &p.builtins {
            let n = l.ty.size() * l.count as usize;
            let out = &mut vals[l.at..l.at + n];
            let name = &l.name[3..];
            let mut set = |v: &[f32]| out.iter_mut().zip(v).for_each(|(o, v)| *o = v.to_bits());
            // Matrices, with their inverses and transposes.
            if let Some(i) = name.find("Matrix") {
                let (what, how) = (&name[..i], &name[i + 6..]);
                let how = how.strip_suffix("[0]").unwrap_or(how);
                if what == "Normal" {
                    let m = normal_matrix(&mat(0));
                    // Column by column.
                    set(&core::array::from_fn::<f32, 9, _>(|i| m[i % 3][i / 3]));
                    continue;
                }
                let get = |k: usize| -> Mat {
                    let m = match what {
                        "ModelView" => mat(0),
                        "Projection" => mat(1),
                        "ModelViewProjection" => mul(&mat(1), &mat(0)),
                        _ => mat(2 + k),
                    };
                    let m = if how.contains("Inverse") { inverse(&m) } else { m };
                    if how.contains("Transpose") { core::array::from_fn(|i| m[(i % 4) * 4 + i / 4]) } else { m }
                };
                let v: Vec<f32> = (0..l.count as usize).flat_map(get).collect();
                set(&v);
                continue;
            }
            // "LightSource[2].diffuse": the index, and the field.
            let (head, field) = name.split_once('.').unwrap_or((name, ""));
            let (head, idx) = match head.split_once('[') {
                Some((h, i)) => (h, i.trim_end_matches(']').parse::<usize>().unwrap_or(0)),
                None => (head, 0),
            };
            let li = &self.light;
            let four = |a: [f32; 4], b: [f32; 4]| -> [f32; 4] { core::array::from_fn(|i| a[i] * b[i]) };
            match (head, field) {
                ("DepthRange", "near") => set(&[self.depth_range[0]]),
                ("DepthRange", "far") => set(&[self.depth_range[1]]),
                ("DepthRange", _) => set(&[self.depth_range[1] - self.depth_range[0]]),
                ("NormalScale", _) => {
                    let m = inverse(&mat(0));
                    let s = m[2] * m[2] + m[6] * m[6] + m[10] * m[10];
                    set(&[1.0 / sqrt(s as f64) as f32])
                }
                ("ClipPlane", _) => set(&self.clip_planes.concat()),
                ("Point", f) => {
                    let p = &self.x.s.point;
                    set(&[match f {
                        "size" => self.point_size,
                        "sizeMin" => p.min,
                        "sizeMax" => p.max,
                        "fadeThresholdSize" => p.fade,
                        "distanceConstantAttenuation" => p.atten[0],
                        "distanceLinearAttenuation" => p.atten[1],
                        _ => p.atten[2],
                    }])
                }
                ("FrontMaterial" | "BackMaterial", f) => {
                    let mut m = li.clone();
                    if self.on(GL_COLOR_MATERIAL) {
                        m.color_material(self.color);
                    }
                    let m = &m.mat[(head == "BackMaterial") as usize];
                    match f {
                        "emission" => set(&m.emission),
                        "ambient" => set(&m.ambient),
                        "diffuse" => set(&m.diffuse),
                        "specular" => set(&m.specular),
                        _ => set(&[m.shininess]),
                    }
                }
                ("LightSource", f) => {
                    let x = &li.lights[idx & 7];
                    match f {
                        "ambient" => set(&x.ambient),
                        "diffuse" => set(&x.diffuse),
                        "specular" => set(&x.specular),
                        "position" => set(&x.position),
                        "halfVector" => {
                            let p = light::normalize([x.position[0], x.position[1], x.position[2]]);
                            let h = light::normalize([p[0], p[1], p[2] + 1.0]);
                            set(&[h[0], h[1], h[2], 1.0])
                        }
                        "spotDirection" => set(&x.spot_dir),
                        "spotExponent" => set(&[x.spot_exp]),
                        "spotCutoff" => set(&[x.spot_cutoff]),
                        "spotCosCutoff" => set(&[if x.spot_cutoff == 180.0 { -1.0 } else { sin_cos(x.spot_cutoff as f64 * core::f64::consts::PI / 180.0).1 as f32 }]),
                        "constantAttenuation" => set(&[x.atten[0]]),
                        "linearAttenuation" => set(&[x.atten[1]]),
                        _ => set(&[x.atten[2]]),
                    }
                }
                ("LightModel", _) => set(&li.model_ambient),
                ("FrontLightModelProduct" | "BackLightModelProduct", _) => {
                    let m = &li.mat[head.starts_with('B') as usize];
                    let a = four(m.ambient, li.model_ambient);
                    set(&[a[0] + m.emission[0], a[1] + m.emission[1], a[2] + m.emission[2], m.diffuse[3]])
                }
                ("FrontLightProduct" | "BackLightProduct", f) => {
                    let (m, x) = (&li.mat[head.starts_with('B') as usize], &li.lights[idx & 7]);
                    set(&match f {
                        "ambient" => four(m.ambient, x.ambient),
                        "diffuse" => four(m.diffuse, x.diffuse),
                        _ => four(m.specular, x.specular),
                    })
                }
                ("TextureEnvColor", _) => set(&self.env_color.concat()),
                ("Fog", f) => match f {
                    "color" => set(&self.fog.color),
                    "density" => set(&[self.fog.density]),
                    "start" => set(&[self.fog.start]),
                    "end" => set(&[self.fog.end]),
                    _ => set(&[1.0 / (self.fog.end - self.fog.start)]),
                },
                _ => {
                    // EyePlaneS .. ObjectPlaneQ
                    if let Some(k) = "STRQ".find(head.chars().last().unwrap_or(' ')) {
                        let v: Vec<f32> = self.texgen.iter().flat_map(|g| if head.starts_with('E') { g[k].eye } else { g[k].object }).collect();
                        set(&v)
                    }
                }
            }
        }
    }
}
