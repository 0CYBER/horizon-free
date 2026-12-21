//! Custom uniforms and variables of `shaders.properties` (spec 3.4): `uniform.<type>.<name>` and
//! `variable.<type>.<name>` expressions, parsed once and evaluated on the CPU every frame in
//! file order. Uniforms reach every program; variables only later expressions.
//!
//! Decisions (impl-plan.md):
//! - OQ-25: numbers are doubles; booleans are 1 and 0; `%` is C's remainder (`fmod` floors);
//!   comparisons and logic read the first component; a value takes its declared type at the
//!   end (`int` truncates toward zero, `bool` is "not zero"). Unknown names read 0 and are
//!   reported once.
//! - OQ-26: `smooth` runs per frame with the frame time; its fade times (1 by default) are
//!   half-lives counted in tenths of a second (`FADE_UNIT`), `fadeIn` while rising, `fadeOut`
//!   while falling. Each call keeps its own state, so the optional id is not needed. As in Iris
//!   1.11.7, the first argument is that id when it is written as a number and more follow.
//!   A `smooth` in an `if` branch not taken keeps its value until the branch is taken again:
//!   `if` evaluates only the conditions up to the first true one and that branch (#9371).
//! - Unknown names, as in Iris 1.11.7 (#8995): an expression naming something the custom
//!   uniforms can't see (an unknown name, or one of [`HIDDEN`]) reads 0 as a whole, even when
//!   the name is in an `if` branch not taken, and so does every expression using its uniform or
//!   variable. Only the names of [`NOT_GIVEN_YET`] read 0 alone.
//! - Types, as in Iris 1.11.7 (#9086, #9126): an expression without its declared type (an
//!   `int` given a float, a `float` given a vector or a bool...), joining a vector and a scalar,
//!   or calling a function Iris's custom uniforms don't have, reads 0 as a whole, and so does
//!   everything using it. The rules ([`Ty`]) are a fit to our probe packs.

use std::collections::{HashMap, HashSet};

use crate::Properties;

/// The seconds one unit of a `smooth` fade time lasts. Fitted to Iris 1.11.7 with a probe pack of
/// our own (`smoothprobe`: `smooth(rainStrength, f, f)` for several fades, read across the scene
/// suite's weather changes): a half-life of a tenth of the fade time's seconds gives every
/// measured value within 0.016. A second probe pack of ours (#9371: a square wave from `if`,
/// `eyeBrightness`, `worldTime`; fades 0.5 to 100, the default 1, rising and falling) fits the
/// same unit: half-life / fade between 0.085 and 0.100 over 63 readings. These are fits to our
/// probes' Iris values, not Iris's rule. Horizon's built-in smoothed uniforms use the same 0.1 s
/// unit (`pack_uniforms.rs` `SECONDS_A_TICK`).
const FADE_UNIT: f64 = 0.1;

/// A value: up to 16 components (matrices only as names, for `m.column.row`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Val {
    pub v: [f64; 16],
    /// Components: 1 for a scalar.
    pub n: usize,
}

impl Val {
    pub fn scalar(x: f64) -> Self {
        let mut v = [0.0; 16];
        v[0] = x;
        Self { v, n: 1 }
    }
    pub fn vector(c: &[f64]) -> Self {
        let mut v = [0.0; 16];
        v[..c.len()].copy_from_slice(c);
        Self { v, n: c.len() }
    }
    fn x(&self) -> f64 {
        self.v[0]
    }
    fn truth(&self) -> bool {
        self.v[0] != 0.0
    }
    /// `f` per component; a scalar operand stretches to the other's size.
    fn zip(self, o: Val, f: impl Fn(f64, f64) -> f64) -> Val {
        let n = self.n.max(o.n).min(4);
        let at = |a: &Val, i: usize| if a.n == 1 { a.v[0] } else { a.v[i] };
        let mut out = Val::scalar(0.0);
        out.n = n;
        for i in 0..n {
            out.v[i] = f(at(&self, i), at(&o, i));
        }
        out
    }
    fn map(self, f: impl Fn(f64) -> f64) -> Val {
        let mut out = self;
        for i in 0..self.n.min(4) {
            out.v[i] = f(self.v[i]);
        }
        out
    }
}

/// Built-in names Iris 1.11.7's custom uniforms can't see, though the game may give them (most
/// are frame uniforms here). Our probe packs (#8995) read 0 from `(<name>) * 0.0 + 2.0` for
/// these, and 2 for 29 others (`skyColor.x`, `entityColor.x`, `blockEntityId`, `frameTime`...);
/// for `centerDepthSmooth`, Iris warns `Unknown variable` (#9126's probe).
const HIDDEN: [&str; 13] = [
    "alphaTestRef",
    "atlasSize",
    "blendFunc",
    "centerDepthSmooth",
    "dimension",
    "entityId",
    "fogColor",
    "fogDensity",
    "fogEnd",
    "fogMode",
    "fogShape",
    "fogStart",
    "renderStage",
];

/// Names Iris 1.11.7's custom uniforms see (our probe of #8995) that the game doesn't give yet:
/// such a name alone reads 0, and the expression keeps the rest.
const NOT_GIVEN_YET: [&str; 1] = ["currentRenderedItemId"];

/// The `int` built-ins of Iris 1.11.7's custom uniforms (an int vector for `eyeBrightness`,
/// `eyeBrightnessSmooth` and the `...PositionInt`s). Our probe packs of #9126 wrote each name
/// alone into an `int`, a `float` and a `bool` uniform: Iris kept these in `int` and `float`.
const INT_NAMES: [&str; 22] = [
    "bedrockLevel",
    "biome",
    "biome_category",
    "biome_precipitation",
    "blockEntityId",
    "bossBattle",
    "cameraPositionInt",
    "currentRenderedItemId",
    "eyeBrightness",
    "eyeBrightnessSmooth",
    "frameCounter",
    "heightLimit",
    "heldBlockLightValue",
    "heldBlockLightValue2",
    "heldItemId",
    "heldItemId2",
    "isEyeInWater",
    "logicalHeightLimit",
    "moonPhase",
    "previousCameraPositionInt",
    "worldDay",
    "worldTime",
];

/// The `bool` built-ins (the same probes: Iris kept these only in `bool`). Every other built-in
/// is a float there, kept only in `float`.
const BOOL_NAMES: [&str; 16] = [
    "feetInWater",
    "firstPersonCamera",
    "hasCeiling",
    "hasSkylight",
    "hideGUI",
    "inSwimmingAnimation",
    "isElytraFlying",
    "isRiding",
    "isRightHanded",
    "isSpectator",
    "is_burning",
    "is_hurt",
    "is_invisible",
    "is_on_ground",
    "is_sneaking",
    "is_sprinting",
];

/// The functions of Iris 1.11.7's custom uniforms that give a float whatever numbers they take
/// (our probe: into an `int` uniform, Iris refused each with numbers alone).
const FLOAT_FUNCTIONS: [&str; 25] = [
    "acos", "asin", "atan", "atan2", "cos", "degrees", "exp", "exp10", "exp2", "frac", "log",
    "log10", "log2", "mix", "pow", "radians", "random", "sign", "signum", "sin", "smooth", "sqrt",
    "tan", "todeg", "torad",
];

#[derive(Clone, Debug)]
enum Expr {
    /// A number, and whether it is written as a float (`2.0`, not `2`).
    Num(f64, bool),
    /// A name and its component (`x`, `2`, `2.1` as column 2, row 1).
    Name(String, Option<(usize, Option<usize>)>),
    Call(String, Vec<Expr>, usize),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(&'static str, Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug)]
struct Item {
    name: String,
    ty: String,
    uniform: bool,
    expr: Expr,
}

/// The pack's custom uniforms and variables, with the state `smooth` and `random` keep.
#[derive(Clone, Debug, Default)]
pub struct Custom {
    items: Vec<Item>,
    /// `smooth` state per call site.
    smooth: HashMap<usize, f64>,
    seed: u64,
    unknown: HashSet<String>,
    /// Per item, whether it reads 0 because it names something unknown (directly or through
    /// another item); worked out on the first `eval`.
    broken: Option<Vec<bool>>,
    /// `BIOME_*`, `CAT_*` and `PPT_*` (crate::biomes).
    constants: HashMap<String, f64>,
    /// Expressions that did not parse, and unknown names, as `key: message`.
    pub notes: Vec<String>,
    calls: usize,
    /// Whether `smooth` has started on a frame of the world (see [`Custom::world_frame`]).
    world_seen: bool,
}

impl Custom {
    /// Reads every `uniform.*` and `variable.*` key of `properties`, in file order.
    pub fn parse(properties: &Properties) -> Self {
        let mut out = Custom {
            seed: 0x9e37_79b9_7f4a_7c15,
            constants: crate::biomes::constants(&[]),
            ..Default::default()
        };
        for e in &properties.entries {
            let (uniform, rest) = match e.key.split_once('.') {
                Some(("uniform", r)) => (true, r),
                Some(("variable", r)) => (false, r),
                _ => continue,
            };
            let Some((ty, name)) = rest.split_once('.') else {
                continue;
            };
            if !matches!(ty, "float" | "int" | "bool" | "vec2" | "vec3" | "vec4") {
                out.notes
                    .push(format!("{}: type `{ty}` is not supported", e.key));
                continue;
            }
            // Tolerate one final terminator, while leaving extra statements to the parser.
            let value = e.value.trim();
            let value = value.strip_suffix(';').unwrap_or(value).trim_end();
            match Parser::new(value, &mut out.calls).expr_all() {
                Ok(expr) => out.items.push(Item {
                    name: name.to_owned(),
                    ty: ty.to_owned(),
                    uniform,
                    expr,
                }),
                Err(m) => out.notes.push(format!("{}: {m}", e.key)),
            }
        }
        out
    }

    /// Forgets what `smooth` keeps: each starts again from its next value, as on the first frame
    /// (for runs whose values are not the world's: the load-time dry run, frames before the
    /// camera's biome is known).
    pub fn restart_smoothing(&mut self) {
        self.smooth.clear();
    }

    /// Called before each frame's [`Custom::eval`], with whether the camera's biome is known (its
    /// chunk loaded). Until the first frame that knows it, `smooth` restarts every frame, so it
    /// starts from that frame's values rather than from the frames before it (the biome reads
    /// -1 there). From then on it keeps going for as long as the pack runs, through teleports
    /// and the frames whose chunk isn't loaded yet: in Iris 1.11.7, our probe pack's
    /// `smooth(cameraPosition.y + 200.0, 1000, 1000)` kept smoothing across teleports within a
    /// dimension, and started again when the player entered the Nether.
    pub fn world_frame(&mut self, biome_known: bool) {
        if !self.world_seen {
            self.restart_smoothing();
            self.world_seen = biome_known;
        }
    }

    /// Forgets the world's frames, as a pack just loaded has seen none: `smooth` restarts every
    /// frame again until one knows the camera's biome (`Renderer::reset_shader_pack_history`).
    pub fn forget_world(&mut self) {
        self.restart_smoothing();
        self.world_seen = false;
    }

    /// Restarts `smooth` and `random` for a frame of the world's tick `tick`, so a frame drawn
    /// again at that tick evaluates the same (`HORIZON_STILL`).
    pub fn restart_at(&mut self, tick: u64) {
        self.restart_smoothing();
        self.seed = (0x9e37_79b9_7f4a_7c15 ^ tick.wrapping_mul(0xbf58_476d_1ce4_e5b9)).max(1);
    }

    /// Names the game's biomes (registry identifiers, in id order) for `BIOME_*`.
    pub fn set_biomes(&mut self, biomes: &[&str]) {
        self.constants = crate::biomes::constants(biomes);
    }

    /// The uniforms' names and declared types, in file order.
    pub fn uniforms(&self) -> impl Iterator<Item = (&str, &str)> {
        self.items
            .iter()
            .filter(|i| i.uniform)
            .map(|i| (i.name.as_str(), i.ty.as_str()))
    }

    /// Evaluates everything for a frame `dt` seconds after the last; `builtin` gives the
    /// values of the game's uniforms and constants (`BIOME_*`...). Returns the uniforms'
    /// values, in the order of `uniforms`.
    pub fn eval(&mut self, dt: f64, builtin: &dyn Fn(&str) -> Option<Val>) -> Vec<Val> {
        if self.broken.is_none() {
            self.broken = Some(self.resolve(builtin));
        }
        let broken = self.broken.take().unwrap_or_default();
        let mut vars: HashMap<String, Val> = HashMap::new();
        let mut out = Vec::new();
        let items = std::mem::take(&mut self.items);
        for (item, &broken) in items.iter().zip(&broken) {
            let v = if broken {
                Val::scalar(0.0)
            } else {
                self.value(&item.expr, dt, &vars, builtin)
            };
            let v = match item.ty.as_str() {
                "int" => Val::scalar(v.x().trunc()),
                "bool" => Val::scalar(f64::from(u8::from(v.truth()))),
                "float" => Val::scalar(v.x()),
                t => {
                    let n = (t.as_bytes()[3] - b'0') as usize;
                    let mut v = v;
                    if v.n == 1 {
                        let x = v.v[0];
                        v.v[1..n].fill(x);
                    }
                    v.n = n;
                    v
                }
            };
            vars.insert(item.name.clone(), v);
            if item.uniform {
                out.push(v);
            }
        }
        self.items = items;
        self.broken = Some(broken);
        out
    }

    /// Which items read 0: those naming something neither an item, the game (outside
    /// [`HIDDEN`]) nor a constant gives, and then those naming such an item. Notes each once.
    fn resolve(&mut self, builtin: &dyn Fn(&str) -> Option<Val>) -> Vec<bool> {
        let items: HashSet<&str> = self.items.iter().map(|i| i.name.as_str()).collect();
        let known = |n: &str| {
            n == "pi"
                || n.starts_with("BIOME_")
                || self.constants.contains_key(n)
                || NOT_GIVEN_YET.contains(&n)
                || (!HIDDEN.contains(&n) && builtin(n).is_some())
        };
        let mut broken = vec![false; self.items.len()];
        let mut uses: Vec<Vec<&str>> = Vec::new();
        for (i, item) in self.items.iter().enumerate() {
            let mut names = Vec::new();
            names_in(&item.expr, &mut names);
            if let Some(n) = names.iter().find(|n| !items.contains(*n) && !known(n)) {
                self.notes.push(format!(
                    "`{}` reads 0: `{n}` is unknown to custom uniforms",
                    item.name
                ));
                broken[i] = true;
            } else if let Err(why) = self.typed(item, builtin) {
                self.notes.push(format!("`{}` reads 0: {why}", item.name));
                broken[i] = true;
            }
            uses.push(names.into_iter().filter(|n| items.contains(n)).collect());
        }
        loop {
            let dead: HashSet<&str> = (self.items.iter().zip(&broken))
                .filter(|(_, b)| **b)
                .map(|(i, _)| i.name.as_str())
                .collect();
            let mut changed = false;
            for (i, item) in self.items.iter().enumerate() {
                if let Some(n) = uses[i].iter().find(|n| !broken[i] && dead.contains(*n)) {
                    self.notes.push(format!(
                        "`{}` reads 0: it uses `{n}`, which does",
                        item.name
                    ));
                    broken[i] = true;
                    changed = true;
                }
            }
            if !changed {
                return broken;
            }
        }
    }

    /// Whether `item`'s expression has its declared type, by the rules of [`Ty`].
    fn typed(&self, item: &Item, builtin: &dyn Fn(&str) -> Option<Val>) -> Result<(), String> {
        let name_ty = |n: &str| {
            if let Some(other) = self.items.iter().find(|i| i.name == n) {
                return Ty::declared(&other.ty);
            }
            let int = INT_NAMES.contains(&n);
            match builtin(n) {
                _ if n == "pi" => Ty::Float,
                _ if self.constants.contains_key(n) || n.starts_with("BIOME_") => Ty::Int,
                None | Some(Val { n: 1, .. }) if int => Ty::Int,
                None | Some(Val { n: 1, .. }) if BOOL_NAMES.contains(&n) => Ty::Bool,
                None | Some(Val { n: 1, .. }) => Ty::Float,
                Some(Val { n: c @ 2..=4, .. }) => Ty::Vector(c, int),
                Some(_) => Ty::Matrix,
            }
        };
        let got = ty(&item.expr, &name_ty)?;
        let want = Ty::declared(&item.ty);
        if got.fits(want) {
            Ok(())
        } else {
            Err(format!("it gives {got} where `{}` is declared", item.ty))
        }
    }

    fn random(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 11) as f64 / (1u64 << 53) as f64
    }

    fn value(
        &mut self,
        e: &Expr,
        dt: f64,
        vars: &HashMap<String, Val>,
        builtin: &dyn Fn(&str) -> Option<Val>,
    ) -> Val {
        let ev = |e: &Expr, s: &mut Self| s.value(e, dt, vars, builtin);
        match e {
            Expr::Num(x, _) => Val::scalar(*x),
            Expr::Name(name, component) => {
                let v = match name.as_str() {
                    "pi" => Some(Val::scalar(std::f64::consts::PI)),
                    n => vars
                        .get(n)
                        .copied()
                        .or_else(|| builtin(n))
                        .or_else(|| self.constants.get(n).map(|&x| Val::scalar(x))),
                };
                if v.is_none() && name.starts_with("BIOME_") {
                    if self.unknown.insert(name.clone()) {
                        self.notes
                            .push(format!("`{name}` names no biome; it reads -1"));
                    }
                    return Val::scalar(-1.0);
                }
                let Some(v) = v else {
                    if self.unknown.insert(name.clone()) {
                        self.notes.push(format!("`{name}` is unknown; it reads 0"));
                    }
                    return Val::scalar(0.0);
                };
                match component {
                    None => v,
                    // `m.c.r` is GLSL's m[c][r], stored column after column: packs transform a
                    // view vector to the world as `inverse.0.0 * x + inverse.1.0 * y + ...`.
                    Some((column, Some(row))) => Val::scalar(v.v[column * 4 + row]),
                    Some((i, None)) => Val::scalar(v.v[*i]),
                }
            }
            Expr::Neg(a) => ev(a, self).map(|x| -x),
            Expr::Not(a) => Val::scalar(f64::from(u8::from(!ev(a, self).truth()))),
            Expr::Bin(op, a, b) => {
                let (a, b) = (ev(a, self), ev(b, self));
                let bool_ = |c: bool| Val::scalar(f64::from(u8::from(c)));
                match *op {
                    "+" => a.zip(b, |x, y| x + y),
                    "-" => a.zip(b, |x, y| x - y),
                    "*" => a.zip(b, |x, y| x * y),
                    "/" => a.zip(b, |x, y| x / y),
                    "%" => a.zip(b, |x, y| x % y),
                    "<" => bool_(a.x() < b.x()),
                    "<=" => bool_(a.x() <= b.x()),
                    ">" => bool_(a.x() > b.x()),
                    ">=" => bool_(a.x() >= b.x()),
                    "==" => bool_(a.x() == b.x()),
                    "!=" => bool_(a.x() != b.x()),
                    "&&" => bool_(a.truth() && b.truth()),
                    _ => bool_(a.truth() || b.truth()),
                }
            }
            Expr::Call(f, args, _) if f == "if" => {
                // Only the conditions up to the first true one and its branch are evaluated: a
                // `smooth` in a branch not taken keeps its value and doesn't advance.
                let mut i = 0;
                while i + 1 < args.len() {
                    if ev(&args[i], self).truth() {
                        return ev(&args[i + 1], self);
                    }
                    i += 2;
                }
                args.last().map_or(Val::scalar(0.0), |e| ev(e, self))
            }
            Expr::Call(f, args, site) => {
                let a: Vec<Val> = args.iter().map(|e| ev(e, self)).collect();
                let arg = |i: usize| a.get(i).copied().unwrap_or(Val::scalar(0.0));
                let x = arg(0).x();
                let one = |g: fn(f64) -> f64| arg(0).map(g);
                match f.as_str() {
                    "sin" => one(f64::sin),
                    "cos" => one(f64::cos),
                    "tan" => one(f64::tan),
                    "asin" => one(f64::asin),
                    "acos" => one(f64::acos),
                    "atan" if a.len() == 2 => Val::scalar(x.atan2(arg(1).x())),
                    "atan" => one(f64::atan),
                    "atan2" => Val::scalar(x.atan2(arg(1).x())),
                    "torad" | "radians" => one(f64::to_radians),
                    "todeg" | "degrees" => one(f64::to_degrees),
                    "min" => a
                        .iter()
                        .copied()
                        .reduce(|p, q| p.zip(q, f64::min))
                        .unwrap_or(arg(0)),
                    "max" => a
                        .iter()
                        .copied()
                        .reduce(|p, q| p.zip(q, f64::max))
                        .unwrap_or(arg(0)),
                    // The upper bound first, then the lower: with min > max the lower wins, as
                    // our probes read in Iris 1.11.7 (`clamp(5.0, 3.0, 1.0)` gives 3, #9307).
                    "clamp" => arg(0).zip(arg(2), f64::min).zip(arg(1), f64::max),
                    "abs" => one(f64::abs),
                    "floor" => one(f64::floor),
                    "ceil" => one(f64::ceil),
                    "exp" => one(f64::exp),
                    "exp2" => one(f64::exp2),
                    "exp10" => one(|v| 10f64.powf(v)),
                    "frac" => one(|v| v - v.floor()),
                    "log" if a.len() == 2 => Val::scalar(arg(1).x().log(x)),
                    "log" => one(f64::ln),
                    "log2" => one(f64::log2),
                    "log10" => one(f64::log10),
                    "sqrt" => one(f64::sqrt),
                    "signum" | "sign" => one(|v| if v == 0.0 { 0.0 } else { v.signum() }),
                    "pow" => arg(0).zip(arg(1), f64::powf),
                    "fmod" => arg(0).zip(arg(1), |p, q| p - q * (p / q).floor()),
                    "mix" => arg(0).zip(arg(1), |p, q| p + (q - p) * arg(2).x()),
                    "edge" => Val::scalar(if arg(1).x() < x { 0.0 } else { 1.0 }),
                    "random" if a.len() == 2 => Val::scalar(x + (arg(1).x() - x) * self.random()),
                    "random" => Val::scalar(self.random()),
                    "randomInt" if a.len() == 2 => {
                        Val::scalar((x + (arg(1).x() - x) * self.random()).floor())
                    }
                    "randomInt" => Val::scalar((self.random() * f64::from(i32::MAX)).floor()),
                    "smooth" => {
                        // A first argument written as a number names the call when more
                        // follow (`smooth(1, x, 2)`); any other is the value (`smooth(x, 2)`).
                        let named = a.len() > 1 && matches!(args[0], Expr::Num(..));
                        let rest = &a[usize::from(named)..];
                        let at = |i: usize| rest.get(i).map(Val::x);
                        let val = at(0).unwrap_or(0.0);
                        let fade_in = at(1).unwrap_or(1.0);
                        let fade_out = at(2).unwrap_or(fade_in);
                        let state = self.smooth.entry(*site).or_insert(val);
                        let fade = if val > *state { fade_in } else { fade_out };
                        // A value it already holds stays as it is: an infinite one too, which
                        // the step below would turn into NaN (inf - inf). Our probe read
                        // `smooth(1.0 / 0.0, 5, 5)` as +inf in Iris 1.11.7.
                        if fade > 0.0 && *state != val {
                            *state = val + (*state - val) * 0.5f64.powf(dt / (fade * FADE_UNIT));
                        } else {
                            *state = val;
                        }
                        Val::scalar(*state)
                    }
                    "between" => {
                        Val::scalar(f64::from(u8::from(x >= arg(1).x() && x <= arg(2).x())))
                    }
                    "equals" => {
                        Val::scalar(f64::from(u8::from((x - arg(1).x()).abs() <= arg(2).x())))
                    }
                    "in" => Val::scalar(f64::from(u8::from(a[1..].iter().any(|v| v.x() == x)))),
                    "vec2" | "vec3" | "vec4" => {
                        let n = (f.as_bytes()[3] - b'0') as usize;
                        let mut c: Vec<f64> = a.iter().flat_map(|v| v.v[..v.n].to_vec()).collect();
                        if c.len() == 1 {
                            c = vec![c[0]; n];
                        }
                        c.resize(n, 0.0);
                        Val::vector(&c)
                    }
                    _ => {
                        if self.unknown.insert(f.clone()) {
                            self.notes.push(format!("`{f}()` is unknown; it gives 0"));
                        }
                        Val::scalar(0.0)
                    }
                }
            }
        }
    }
}

struct Parser<'a> {
    tokens: Vec<String>,
    at: usize,
    calls: &'a mut usize,
    nesting: usize,
}

/// Deepest nesting of brackets, unary operators and call arguments, so that a pack can't
/// overflow the stack while its expression parses.
const NESTING: usize = 64;
/// Most tokens an expression may have. A run like `1+1+1+...` builds a tree as deep as it is
/// long without nesting, and every walk of the tree (`eval`, `clone`, drop) recurses per level.
const TOKENS: usize = 512;

const OPERATORS: [&str; 18] = [
    "||", "&&", "==", "!=", "<=", ">=", "<", ">", "+", "-", "*", "/", "%", "!", "(", ")", ",", ".",
];

impl<'a> Parser<'a> {
    fn new(text: &str, calls: &'a mut usize) -> Self {
        let mut tokens = Vec::new();
        let b = text.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let c = b[i] as char;
            if c.is_whitespace() {
                i += 1;
            } else if c.is_ascii_digit()
                || (c == '.'
                    && b.get(i + 1).is_some_and(u8::is_ascii_digit)
                    && !tokens
                        .last()
                        .is_some_and(|t: &String| t == "." || is_name(t)))
            {
                let start = i;
                while i < b.len()
                    && (b[i].is_ascii_alphanumeric()
                        || b[i] == b'.'
                        || ((b[i] == b'-' || b[i] == b'+') && matches!(b[i - 1], b'e' | b'E')))
                {
                    i += 1;
                }
                tokens.push(text[start..i].to_owned());
            } else if c.is_ascii_alphabetic() || c == '_' {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                tokens.push(text[start..i].to_owned());
            } else {
                let op = OPERATORS
                    .iter()
                    .find(|o| text[i..].starts_with(**o))
                    .map_or(&text[i..i + c.len_utf8()], |o| o);
                i += op.len();
                tokens.push(op.to_owned());
            }
        }
        Parser {
            tokens,
            at: 0,
            calls,
            nesting: 0,
        }
    }
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.at).map(String::as_str)
    }
    fn eat(&mut self, t: &str) -> bool {
        let hit = self.peek() == Some(t);
        self.at += usize::from(hit);
        hit
    }
    fn expr_all(&mut self) -> Result<Expr, String> {
        if self.tokens.len() > TOKENS {
            return Err(format!(
                "the expression is too long: {} tokens",
                self.tokens.len()
            ));
        }
        let e = self.binary(0)?;
        match self.peek() {
            None => Ok(e),
            Some(t) => Err(format!("unexpected `{t}`")),
        }
    }
    /// Precedence levels from the loosest: `||`, `&&`, equality, relations, sums, products.
    fn binary(&mut self, level: usize) -> Result<Expr, String> {
        const LEVELS: [&[&str]; 6] = [
            &["||"],
            &["&&"],
            &["==", "!="],
            &["<", "<=", ">", ">="],
            &["+", "-"],
            &["*", "/", "%"],
        ];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut left = self.binary(level + 1)?;
        while let Some(op) = self
            .peek()
            .and_then(|t| LEVELS[level].iter().find(|o| **o == t))
        {
            self.at += 1;
            let right = self.binary(level + 1)?;
            left = Expr::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }
    fn unary(&mut self) -> Result<Expr, String> {
        // Every nesting (brackets, arguments, repeated operators) passes through here.
        self.nesting += 1;
        if self.nesting > NESTING {
            return Err("the expression is nested too deeply".into());
        }
        let e = self.unary_inner();
        self.nesting -= 1;
        e
    }
    fn unary_inner(&mut self) -> Result<Expr, String> {
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.eat("!") {
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        self.eat("+");
        self.primary()
    }
    fn primary(&mut self) -> Result<Expr, String> {
        let Some(t) = self.peek().map(str::to_owned) else {
            return Err("the expression ends early".into());
        };
        self.at += 1;
        if t == "(" {
            let e = self.binary(0)?;
            return if self.eat(")") {
                Ok(e)
            } else {
                Err("missing `)`".into())
            };
        }
        if t.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return t
                .trim_end_matches(['f', 'F'])
                .parse()
                .map(|x| Expr::Num(x, t.contains(['.', 'e', 'E', 'f', 'F'])))
                .map_err(|_| format!("bad number `{t}`"));
        }
        if !is_name(&t) {
            return Err(format!("unexpected `{t}`"));
        }
        if self.eat("(") {
            let mut args = Vec::new();
            if !self.eat(")") {
                loop {
                    args.push(self.binary(0)?);
                    if self.eat(")") {
                        break;
                    }
                    if !self.eat(",") {
                        return Err(format!("missing `)` after the arguments of `{t}`"));
                    }
                }
            }
            if t == "smooth" {
                smooth_arguments(&args)?;
            }
            *self.calls += 1;
            return Ok(Expr::Call(t, args, *self.calls));
        }
        let component = if self.eat(".") {
            let c = self.peek().map(str::to_owned).ok_or("nothing after `.`")?;
            self.at += 1;
            let index = |s: &str| match s {
                "x" | "r" | "s" | "0" => Some(0),
                "y" | "g" | "t" | "1" => Some(1),
                "z" | "b" | "p" | "2" => Some(2),
                "w" | "a" | "q" | "3" => Some(3),
                _ => None,
            };
            Some(match c.split_once('.') {
                Some((r, col)) => (
                    index(r).ok_or(format!("bad component `{c}`"))?,
                    Some(index(col).ok_or(format!("bad component `{c}`"))?),
                ),
                None => (index(&c).ok_or(format!("bad component `{c}`"))?, None),
            })
        } else {
            None
        };
        Ok(Expr::Name(t, component))
    }
}

/// The `smooth` calls Iris 1.11.7 resolves: `smooth(val)`, `smooth(val, fade)`,
/// `smooth(val, fadeIn, fadeOut)`, and the same with a number written first as the call's id
/// (`smooth(1, val, fadeIn, fadeOut)`). It drops a uniform with any other, which then reads 0.
fn smooth_arguments(args: &[Expr]) -> Result<(), String> {
    let named = args.len() > 1 && matches!(args[0], Expr::Num(..));
    if (1..=3).contains(&(args.len() - usize::from(named))) {
        Ok(())
    } else {
        Err(format!(
            "`smooth` with {} arguments{} (Iris reads it as 0)",
            args.len(),
            if named {
                ""
            } else {
                ", the first not a number"
            }
        ))
    }
}

/// The type of an expression, for the check Iris 1.11.7 makes before it keeps a custom uniform
/// or variable (#9086, #9126). The rules are a fit to our probe packs' values and warnings in
/// Iris, not a rule Iris documents:
/// - A number is an `int` (`2`) or a `float` (`2.0`). `pi` is a float, `BIOME_*`, `CAT_*` and
///   `PPT_*` are ints, and the built-ins have the types of [`INT_NAMES`] and [`BOOL_NAMES`].
///   `true` and `false` aren't names there at all.
/// - The only conversion is an `int` taken as a `float`: `float = 2` and `sin(0)` work, while
///   `int = 2.0`, `float = 1 > 0`, `bool = 1` and `vec2 = eyeBrightness` (an int vector) read 0.
/// - `+ - * %` of two ints give an int, with a float a float; `/` always gives a float
///   (`int = 7 / 2` reads 0). They take no bool. A vector meets only the same vector type:
///   `vec3 * 2.0`, `vec3 + vec2` and `eyeBrightness + vec2(...)` read 0. Unary minus keeps the
///   type and takes no bool.
/// - `< <= > >=` take numbers, `== !=` two numbers or two bools, `&& || !` bools; all give a
///   bool.
/// - `vecN(...)` takes exactly N numbers. `floor` and `ceil` give an int, and so does
///   `randomInt`, which takes ints only; `abs`, `min`, `max`, `clamp`, `fmod` and `edge` the
///   type of their numbers; [`FLOAT_FUNCTIONS`] a
///   float; `between`, `equals` and `in` a bool; `if` takes bool conditions and values of one
///   type (an int and a float give a float). `abs`, `floor`, `ceil`, `min`/`max` of two,
///   `clamp` and three-argument `if` also take vectors of one type; every other function only
///   scalars. `round`, `ifb`, `lerp` and `print` are no functions there (Iris warns "No such
///   function"), nor is any other name.
/// - A matrix counts only through a component (`m.0.1`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ty {
    /// A name whose type we don't know: it fits anything.
    Any,
    Int,
    Float,
    Bool,
    /// A vector of N components, of ints when `true` (`eyeBrightness`).
    Vector(usize, bool),
    Matrix,
}

impl Ty {
    fn declared(ty: &str) -> Self {
        match ty {
            "int" => Ty::Int,
            "bool" => Ty::Bool,
            "vec2" | "vec3" | "vec4" => Ty::Vector((ty.as_bytes()[3] - b'0') as usize, false),
            _ => Ty::Float,
        }
    }
    /// Whether a value of this type may stand where `want` is expected.
    fn fits(self, want: Ty) -> bool {
        self == want || self == Ty::Any || want == Ty::Any || (self, want) == (Ty::Int, Ty::Float)
    }
    fn vector(self) -> bool {
        matches!(self, Ty::Vector(..))
    }
    /// The type `types` share, `Any` aside, for vectors and bools.
    fn same(types: &[Ty]) -> Option<Ty> {
        let mut out = Ty::Any;
        for &t in types {
            if t != Ty::Any && out != Ty::Any && t != out {
                return None;
            }
            if t != Ty::Any {
                out = t;
            }
        }
        Some(out)
    }
}

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ty::Any => write!(f, "unknown"),
            Ty::Int => write!(f, "an int"),
            Ty::Float => write!(f, "a float"),
            Ty::Bool => write!(f, "a bool"),
            Ty::Vector(n, false) => write!(f, "a vec{n}"),
            Ty::Vector(n, true) => write!(f, "an ivec{n}"),
            Ty::Matrix => write!(f, "a matrix"),
        }
    }
}

/// Numbers only: a float when one of `types` is, else an int.
fn numbers(types: &[Ty], what: &str) -> Result<Ty, String> {
    let mut out = Ty::Any;
    for &t in types {
        match t {
            Ty::Any => {}
            Ty::Int if out != Ty::Float => out = Ty::Int,
            Ty::Int => {}
            Ty::Float => out = Ty::Float,
            _ => return Err(format!("{what} is given {t}")),
        }
    }
    Ok(out)
}

fn boolean(t: Ty, what: &str) -> Result<Ty, String> {
    if t.fits(Ty::Bool) {
        Ok(Ty::Bool)
    } else {
        Err(format!("{what} is given {t}"))
    }
}

/// The type of `e` (rules on [`Ty`]), or why it has none.
fn ty(e: &Expr, name: &dyn Fn(&str) -> Ty) -> Result<Ty, String> {
    match e {
        Expr::Num(_, float) => Ok(if *float { Ty::Float } else { Ty::Int }),
        Expr::Name(n, Some(_)) => Ok(match name(n) {
            Ty::Vector(_, true) => Ty::Int,
            Ty::Vector(_, false) | Ty::Matrix => Ty::Float,
            t => t,
        }),
        Expr::Name(n, None) => match name(n) {
            Ty::Matrix => Err(format!("the matrix `{n}` is used without a component")),
            t => Ok(t),
        },
        Expr::Neg(a) => match ty(a, name)? {
            Ty::Bool => Err("`-` is given a bool".into()),
            t => Ok(t),
        },
        Expr::Not(a) => boolean(ty(a, name)?, "`!`"),
        Expr::Bin(op, a, b) => {
            let (a, b) = (ty(a, name)?, ty(b, name)?);
            let what = format!("`{op}`");
            match *op {
                "+" | "-" | "*" | "/" | "%" if a.vector() || b.vector() => {
                    Ty::same(&[a, b]).ok_or_else(|| format!("`{op}` joins {a} and {b}"))
                }
                "+" | "-" | "*" | "%" => numbers(&[a, b], &what),
                "/" => numbers(&[a, b], &what).map(|_| Ty::Float),
                "&&" | "||" => boolean(a, &what).and(boolean(b, &what)),
                "==" | "!=" if a.fits(Ty::Bool) && b.fits(Ty::Bool) => Ok(Ty::Bool),
                _ => numbers(&[a, b], &what).map(|_| Ty::Bool),
            }
        }
        Expr::Call(f, args, _) => {
            let a = args
                .iter()
                .map(|e| ty(e, name))
                .collect::<Result<Vec<_>, _>>()?;
            let what = format!("`{f}`");
            let same = || Ty::same(&a).ok_or_else(|| format!("`{f}` mixes types"));
            let scalars = !a.iter().any(|t| t.vector());
            const OTHERS: [&str; 15] = [
                "vec2",
                "vec3",
                "vec4",
                "abs",
                "floor",
                "ceil",
                "min",
                "max",
                "clamp",
                "fmod",
                "edge",
                "randomInt",
                "between",
                "equals",
                "in",
            ];
            if !(OTHERS.contains(&f.as_str()) || f == "if" || FLOAT_FUNCTIONS.contains(&f.as_str()))
            {
                return Err(format!("`{f}()` is no function of custom uniforms"));
            }
            match f.as_str() {
                "vec2" | "vec3" | "vec4" => {
                    let n = (f.as_bytes()[3] - b'0') as usize;
                    match numbers(&a, &what) {
                        Ok(_) if a.len() == n => Ok(Ty::Vector(n, false)),
                        _ => Err(format!("`{f}` takes {n} numbers")),
                    }
                }
                "abs" | "floor" | "ceil" if a.len() == 1 && !scalars => Ok(a[0]),
                "min" | "max" if a.len() == 2 && !scalars => same(),
                "clamp" if a.len() == 3 && !scalars => same(),
                "if" if a.len() == 3 && !scalars => {
                    boolean(a[0], "the condition of `if`")?;
                    Ty::same(&a[1..]).ok_or_else(|| format!("`{f}` mixes types"))
                }
                _ if !scalars => Err(format!("`{f}` takes scalars only")),
                "floor" | "ceil" => numbers(&a, &what).map(|_| Ty::Int),
                "abs" | "min" | "max" | "clamp" | "fmod" | "edge" => numbers(&a, &what),
                "randomInt" if a.iter().all(|t| t.fits(Ty::Int)) => Ok(Ty::Int),
                "randomInt" => Err("`randomInt` takes ints only".into()),
                "between" | "equals" | "in" => numbers(&a, &what).map(|_| Ty::Bool),
                "if" => {
                    let mut values = Vec::new();
                    for (i, &t) in a.iter().enumerate() {
                        if i % 2 == 0 && i + 1 < a.len() {
                            boolean(t, "a condition of `if`")?;
                        } else {
                            values.push(t);
                        }
                    }
                    match Ty::same(&values) {
                        Some(Ty::Bool) => Ok(Ty::Bool),
                        _ => numbers(&values, &what),
                    }
                }
                _ => numbers(&a, &what).map(|_| Ty::Float),
            }
        }
    }
}

/// The names `e` reads, calls left out, in order.
fn names_in<'e>(e: &'e Expr, out: &mut Vec<&'e str>) {
    match e {
        Expr::Num(..) => {}
        Expr::Name(n, _) => out.push(n),
        Expr::Call(_, args, _) => args.iter().for_each(|a| names_in(a, out)),
        Expr::Neg(a) | Expr::Not(a) => names_in(a, out),
        Expr::Bin(_, a, b) => {
            names_in(a, out);
            names_in(b, out);
        }
    }
}

fn is_name(t: &str) -> bool {
    t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
}

#[cfg(test)]
mod tests;
