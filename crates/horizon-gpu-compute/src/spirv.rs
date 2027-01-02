//! Finishes a compiled shader at run time. A `.spv` this repository ships holds nothing of the game's
//! data: numbers it needs are specialization constants ([`Module::set`]), and what the data makes code of
//! (a density function, the surface rules) is a stub whose body is written here ([`Module::define`]).
//!
//! A body is made of calls to the shader's own functions, a few float operations and branches. Functions
//! are found by name; those the bodies call take `const` parameters, which are passed by value.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
};

/// The value or type with this number.
pub type Id = u32;

#[derive(Debug)]
pub struct Error(pub String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a shader can't be finished: {}", self.0)
    }
}
impl std::error::Error for Error {}
fn error<T>(why: impl Into<String>) -> Result<T, Error> {
    Err(Error(why.into()))
}

mod op {
    pub const NAME: u32 = 5;
    pub const TYPE_BOOL: u32 = 20;
    pub const TYPE_INT: u32 = 21;
    pub const TYPE_FLOAT: u32 = 22;
    pub const TYPE_VECTOR: u32 = 23;
    pub const TYPE_ARRAY: u32 = 28;
    pub const TYPE_POINTER: u32 = 32;
    pub const TYPE_FUNCTION: u32 = 33;
    pub const CONSTANT_TRUE: u32 = 41;
    pub const CONSTANT_FALSE: u32 = 42;
    pub const CONSTANT: u32 = 43;
    pub const CONSTANT_COMPOSITE: u32 = 44;
    pub const SPEC_CONSTANT_TRUE: u32 = 48;
    pub const SPEC_CONSTANT_FALSE: u32 = 49;
    pub const SPEC_CONSTANT: u32 = 50;
    pub const FUNCTION: u32 = 54;
    pub const FUNCTION_PARAMETER: u32 = 55;
    pub const FUNCTION_END: u32 = 56;
    pub const FUNCTION_CALL: u32 = 57;
    pub const VARIABLE: u32 = 59;
    pub const LOAD: u32 = 61;
    pub const ACCESS_CHAIN: u32 = 65;
    pub const DECORATE: u32 = 71;
    pub const COMPOSITE_CONSTRUCT: u32 = 80;
    pub const FADD: u32 = 129;
    pub const FSUB: u32 = 131;
    pub const FMUL: u32 = 133;
    pub const LOGICAL_OR: u32 = 166;
    pub const LOGICAL_AND: u32 = 167;
    pub const LOGICAL_NOT: u32 = 168;
    pub const PHI: u32 = 245;
    pub const SELECTION_MERGE: u32 = 247;
    pub const LABEL: u32 = 248;
    pub const BRANCH: u32 = 249;
    pub const BRANCH_CONDITIONAL: u32 = 250;
    pub const RETURN: u32 = 253;
    pub const RETURN_VALUE: u32 = 254;
    pub const UNREACHABLE: u32 = 255;
}
const FUNCTION_STORAGE: u32 = 7;
const NO_CONTRACTION: u32 = 42;

fn put(out: &mut Vec<u32>, code: u32, operands: &[u32]) {
    out.push((operands.len() as u32 + 1) << 16 | code);
    out.extend(operands);
}

/// A number for a specialization constant or a table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i32),
    Uint(u32),
    Float(f32),
    Double(f64),
}
impl Value {
    fn words(self) -> Vec<u32> {
        match self {
            Self::Bool(v) => vec![v.into()],
            Self::Int(v) => vec![v as u32],
            Self::Uint(v) => vec![v],
            Self::Float(v) => vec![v.to_bits()],
            Self::Double(v) => vec![v.to_bits() as u32, (v.to_bits() >> 32) as u32],
        }
    }
    /// The words of its type's instruction, but for the type's number.
    fn type_words(self) -> &'static [u32] {
        match self {
            Self::Bool(_) => &[op::TYPE_BOOL],
            Self::Int(_) => &[op::TYPE_INT, 32, 1],
            Self::Uint(_) => &[op::TYPE_INT, 32, 0],
            Self::Float(_) => &[op::TYPE_FLOAT, 32],
            Self::Double(_) => &[op::TYPE_FLOAT, 64],
        }
    }
}

#[derive(Clone)]
struct Signature {
    id: Id,
    result: Id,
    parameters: Vec<Id>,
}

/// One compiled shader.
pub struct Module {
    header: [u32; 5],
    instructions: Vec<Vec<u32>>,
    names: HashMap<Id, String>,
    functions: HashMap<String, Signature>,
    /// Types and constants by their words without their own number, to use one again.
    known: HashMap<Vec<u32>, Id>,
    globals: Vec<u32>,
    /// What is written in the place of a stub's body, by the function's number.
    bodies: BTreeMap<Id, Written>,
}
struct Written {
    words: Vec<u32>,
    /// What may not be fused with another operation.
    exact: Vec<Id>,
}

fn text(words: &[u32]) -> String {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
}

impl Module {
    pub fn new(spirv: &[u8]) -> Result<Self, Error> {
        let (words, rest) = spirv.as_chunks::<4>();
        let words: Vec<u32> = words.iter().map(|w| u32::from_le_bytes(*w)).collect();
        let Some((&header, mut left)) = words.split_first_chunk::<5>() else {
            return error("too short");
        };
        if !rest.is_empty() || header[0] != 0x0723_0203 {
            return error("not SPIR-V");
        }
        let mut instructions = Vec::new();
        while let Some(first) = left.first() {
            let size = (first >> 16) as usize;
            if size == 0 || size > left.len() {
                return error("cut short");
            }
            instructions.push(left[..size].to_vec());
            left = &left[size..];
        }
        let mut out = Self {
            header,
            instructions,
            names: HashMap::new(),
            functions: HashMap::new(),
            known: HashMap::new(),
            globals: Vec::new(),
            bodies: BTreeMap::new(),
        };
        out.index();
        Ok(out)
    }
    fn index(&mut self) {
        let mut types = HashMap::new();
        for i in &self.instructions {
            match i[0] & 0xffff {
                op::NAME => {
                    self.names.insert(i[1], text(&i[2..]));
                }
                op::TYPE_FUNCTION => {
                    types.insert(i[1], i[3..].to_vec());
                }
                // Not arrays: a buffer's have a layout, which a list of `table` may not.
                code @ (op::TYPE_BOOL..=op::TYPE_VECTOR | op::TYPE_POINTER) => {
                    let key = [&[code], &i[2..]].concat();
                    self.known.entry(key).or_insert(i[1]);
                }
                code @ (op::CONSTANT_TRUE..=op::CONSTANT_COMPOSITE) => {
                    let key = [&[code, i[1]], &i[3..]].concat();
                    self.known.entry(key).or_insert(i[2]);
                }
                _ => {}
            }
        }
        for i in &self.instructions {
            if i[0] & 0xffff == op::FUNCTION
                && let Some(name) = self.names.get(&i[2])
                && let Some((name, _)) = name.split_once('(')
            {
                let signature = Signature {
                    id: i[2],
                    result: i[1],
                    parameters: types.get(&i[4]).cloned().unwrap_or_default(),
                };
                self.functions.insert(name.to_owned(), signature);
            }
        }
    }
    fn next(&mut self) -> Id {
        self.header[3] += 1;
        self.header[3] - 1
    }
    /// A type or constant with these words, `at` being the place of its own number.
    fn global(&mut self, key: Vec<u32>, at: usize) -> Id {
        if let Some(&id) = self.known.get(&key) {
            return id;
        }
        let id = self.next();
        let mut operands = key[1..].to_vec();
        operands.insert(at, id);
        put(&mut self.globals, key[0], &operands);
        self.known.insert(key, id);
        id
    }
    fn type_of(&mut self, value: Value) -> Id {
        self.global(value.type_words().to_vec(), 0)
    }
    fn constant(&mut self, value: Value) -> Id {
        let of = self.type_of(value);
        let key = match value {
            Value::Bool(true) => vec![op::CONSTANT_TRUE, of],
            Value::Bool(false) => vec![op::CONSTANT_FALSE, of],
            _ => [vec![op::CONSTANT, of], value.words()].concat(),
        };
        self.global(key, 1)
    }

    /// Gives the specialization constant `name` its value. Nothing if the shader doesn't have it.
    pub fn set(&mut self, name: &str, value: Value) -> Result<(), Error> {
        // A parameter or a variable may have the same name.
        let names = &self.names;
        let found = self.instructions.iter().position(|i| {
            matches!(i[0] & 0xffff, 48..=50) && names.get(&i[2]).is_some_and(|n| n == name)
        });
        let Some(found) = found else { return Ok(()) };
        let of = self.type_of(value);
        let found = &mut self.instructions[found];
        if found[1] != of {
            return error(format!("{name} is of another type"));
        }
        if let Value::Bool(on) = value {
            let code = if on {
                op::SPEC_CONSTANT_TRUE
            } else {
                op::SPEC_CONSTANT_FALSE
            };
            found[0] = found[0] & 0xffff_0000 | code;
        } else {
            debug_assert_eq!(found[0] & 0xffff, op::SPEC_CONSTANT);
            found.splice(3.., value.words());
        }
        Ok(())
    }

    /// Whether the shader has a function `name`.
    pub fn has(&self, name: &str) -> bool {
        self.functions.contains_key(name)
    }

    /// Writes the body of the stub `name`: `write` gets the parameters, and gives the value to return
    /// (None if the function has none, or every way through has returned).
    pub fn define<E: From<Error>>(
        &mut self,
        name: &str,
        write: impl FnOnce(&mut Body<'_>, &[Id]) -> Result<Option<Id>, E>,
    ) -> Result<(), E> {
        let Some(signature) = self.functions.get(name).cloned() else {
            return Err(Error(format!("no function {name}")).into());
        };
        let mut words = Vec::new();
        let parameters: Vec<Id> = (signature.parameters.iter())
            .map(|&of| {
                let id = self.next();
                put(&mut words, op::FUNCTION_PARAMETER, &[of, id]);
                id
            })
            .collect();
        let block = self.next();
        put(&mut words, op::LABEL, &[block]);
        let mut body = Body {
            module: self,
            words,
            exact: Vec::new(),
            block,
            open: true,
        };
        let value = write(&mut body, &parameters)?;
        if body.open {
            match value {
                Some(value) => put(&mut body.words, op::RETURN_VALUE, &[value]),
                None if body.returns_nothing(signature.result) => {
                    put(&mut body.words, op::RETURN, &[]);
                }
                None => put(&mut body.words, op::UNREACHABLE, &[]),
            }
        }
        let Body { words, exact, .. } = body;
        self.bodies.insert(signature.id, Written { words, exact });
        Ok(())
    }

    /// Writes the stub `name` as a list: it returns the entry its one parameter, a `uint`, names. An
    /// entry of several numbers is a vector.
    pub fn table(&mut self, name: &str, entries: &[Vec<Value>]) -> Result<(), Error> {
        let Some(first) = entries.first().and_then(|e| e.first()) else {
            return error(format!("{name} is empty"));
        };
        let mut of = self.type_of(*first);
        let width = entries[0].len();
        if width > 1 {
            of = self.global(vec![op::TYPE_VECTOR, of, width as u32], 0);
        }
        if self.functions.get(name).is_none_or(|f| f.result != of) {
            return error(format!("no list {name} of that type"));
        }
        let alike = |v: &Value| v.type_words() == first.type_words();
        if !(entries.iter()).all(|e| e.len() == width && e.iter().all(alike)) {
            return error(format!("the entries of {name} are not alike"));
        }
        let mut parts = Vec::new();
        for entry in entries {
            let values: Vec<Id> = entry.iter().map(|v| self.constant(*v)).collect();
            parts.push(match values[..] {
                [value] => value,
                _ => self.global([vec![op::CONSTANT_COMPOSITE, of], values].concat(), 1),
            });
        }
        let length = self.constant(Value::Uint(parts.len() as u32));
        let array = self.global(vec![op::TYPE_ARRAY, of, length], 0);
        let whole = self.global([vec![op::CONSTANT_COMPOSITE, array], parts].concat(), 1);
        let to_array = self.global(vec![op::TYPE_POINTER, FUNCTION_STORAGE, array], 0);
        let to_entry = self.global(vec![op::TYPE_POINTER, FUNCTION_STORAGE, of], 0);
        self.define(name, |body, parameters| {
            let list = body.module.next();
            put(
                &mut body.words,
                op::VARIABLE,
                &[to_array, list, FUNCTION_STORAGE, whole],
            );
            let place = body.emit(op::ACCESS_CHAIN, to_entry, &[list, parameters[0]]);
            Ok(Some(body.emit(op::LOAD, of, &[place])))
        })
    }

    /// The finished shader.
    pub fn finish(&self) -> Vec<u32> {
        let mut out = self.header.to_vec();
        // The parameters and variables of the stubs, which go with their bodies.
        let (mut gone, mut replaced) = (HashSet::new(), false);
        for i in &self.instructions {
            match i[0] & 0xffff {
                op::FUNCTION => replaced = self.bodies.contains_key(&i[2]),
                op::FUNCTION_PARAMETER | op::VARIABLE if replaced => _ = gone.insert(i[2]),
                _ => {}
            }
        }
        let (mut decorated, mut globals, mut skipping) = (false, false, false);
        for i in &self.instructions {
            let code = i[0] & 0xffff;
            if matches!(code, op::NAME | op::DECORATE) && gone.contains(&i[1]) {
                continue;
            }
            if !decorated && (19..=39).contains(&code) {
                decorated = true;
                for &id in self.bodies.values().flat_map(|body| &body.exact) {
                    put(&mut out, op::DECORATE, &[id, NO_CONTRACTION]);
                }
            }
            if code == op::FUNCTION {
                if !globals {
                    globals = true;
                    out.extend(&self.globals);
                }
                if let Some(body) = self.bodies.get(&i[2]) {
                    out.extend(i);
                    out.extend(&body.words);
                    skipping = true;
                }
            }
            if code == op::FUNCTION_END {
                skipping = false;
            }
            if !skipping {
                out.extend(i);
            }
        }
        out
    }
}

/// An open [`Body::choose`].
pub struct Choice {
    second: Id,
    merge: Id,
    /// What the first side gave, and its last block.
    from: [Id; 2],
}
/// A function being written, where it has come to.
pub struct Body<'m> {
    module: &'m mut Module,
    words: Vec<u32>,
    exact: Vec<Id>,
    block: Id,
    /// False after a return, until the next block.
    open: bool,
}
impl Body<'_> {
    fn returns_nothing(&self, of: Id) -> bool {
        let is_void = |i: &Vec<u32>| i[0] & 0xffff == 19 && i[1] == of;
        self.module.instructions.iter().any(is_void)
    }
    fn emit(&mut self, code: u32, of: Id, operands: &[u32]) -> Id {
        let id = self.module.next();
        put(&mut self.words, code, &[&[of, id], operands].concat());
        id
    }
    pub fn constant(&mut self, value: Value) -> Id {
        self.module.constant(value)
    }
    pub fn float(&mut self, value: f32) -> Id {
        self.constant(Value::Float(value))
    }
    pub fn uint(&mut self, value: u32) -> Id {
        self.constant(Value::Uint(value))
    }
    pub fn int(&mut self, value: i32) -> Id {
        self.constant(Value::Int(value))
    }
    pub fn double(&mut self, value: f64) -> Id {
        self.constant(Value::Double(value))
    }
    pub fn bool(&mut self, value: bool) -> Id {
        self.constant(Value::Bool(value))
    }
    /// Calls one of the shader's functions.
    pub fn call(&mut self, name: &str, arguments: &[Id]) -> Result<Id, Error> {
        let Some(f) = self.module.functions.get(name) else {
            return error(format!("no function {name}"));
        };
        if f.parameters.len() != arguments.len() {
            return error(format!("{name} takes {} arguments", f.parameters.len()));
        }
        let (id, result) = (f.id, f.result);
        Ok(self.emit(op::FUNCTION_CALL, result, &[&[id], arguments].concat()))
    }
    fn arithmetic(&mut self, code: u32, a: Id, b: Id) -> Id {
        let of = self.module.type_of(Value::Float(0.0));
        let id = self.emit(code, of, &[a, b]);
        self.exact.push(id);
        id
    }
    pub fn add(&mut self, a: Id, b: Id) -> Id {
        self.arithmetic(op::FADD, a, b)
    }
    pub fn subtract(&mut self, a: Id, b: Id) -> Id {
        self.arithmetic(op::FSUB, a, b)
    }
    pub fn multiply(&mut self, a: Id, b: Id) -> Id {
        self.arithmetic(op::FMUL, a, b)
    }
    fn logic(&mut self, code: u32, operands: &[Id]) -> Id {
        let of = self.module.type_of(Value::Bool(false));
        self.emit(code, of, operands)
    }
    pub fn not(&mut self, a: Id) -> Id {
        self.logic(op::LOGICAL_NOT, &[a])
    }
    pub fn or(&mut self, a: Id, b: Id) -> Id {
        self.logic(op::LOGICAL_OR, &[a, b])
    }
    pub fn and(&mut self, a: Id, b: Id) -> Id {
        self.logic(op::LOGICAL_AND, &[a, b])
    }
    /// Four `float`s as one value.
    pub fn vec4(&mut self, parts: [Id; 4]) -> Id {
        let float = self.module.type_of(Value::Float(0.0));
        let of = self.module.global(vec![op::TYPE_VECTOR, float, 4], 0);
        self.emit(op::COMPOSITE_CONSTRUCT, of, &parts)
    }
    fn start(&mut self, block: Id) {
        put(&mut self.words, op::LABEL, &[block]);
        self.block = block;
        self.open = true;
    }
    /// Two constant `uint`s as one value.
    pub fn uvec2(&mut self, parts: [u32; 2]) -> Id {
        let uint = self.module.type_of(Value::Uint(0));
        let of = self.module.global(vec![op::TYPE_VECTOR, uint, 2], 0);
        let [a, b] = parts.map(|v| self.module.constant(Value::Uint(v)));
        self.module
            .global(vec![op::CONSTANT_COMPOSITE, of, a, b], 1)
    }
    /// What follows only runs where `condition` holds, up to [`Self::otherwise`], and what follows that only
    /// elsewhere, up to [`Self::end`]. Both sides have to give a value: neither may return.
    pub fn choose(&mut self, condition: Id) -> Choice {
        let [first, second, merge] = std::array::from_fn(|_| self.module.next());
        put(&mut self.words, op::SELECTION_MERGE, &[merge, 0]);
        put(
            &mut self.words,
            op::BRANCH_CONDITIONAL,
            &[condition, first, second],
        );
        self.start(first);
        Choice {
            second,
            merge,
            from: [0; 2],
        }
    }
    /// The first side gives the `float` `value`.
    pub fn otherwise(&mut self, choice: &mut Choice, value: Id) {
        debug_assert!(self.open, "a side of a choice has returned");
        choice.from = [value, self.block];
        put(&mut self.words, op::BRANCH, &[choice.merge]);
        self.start(choice.second);
    }
    /// The second side gives `value`. What the side that ran gave.
    pub fn end(&mut self, choice: Choice, value: Id) -> Id {
        debug_assert!(self.open, "a side of a choice has returned");
        let [first, from] = choice.from;
        let block = self.block;
        put(&mut self.words, op::BRANCH, &[choice.merge]);
        self.start(choice.merge);
        let of = self.module.type_of(Value::Float(0.0));
        self.emit(op::PHI, of, &[first, from, value, block])
    }
    /// Runs `yes` only where `condition` holds.
    pub fn when<E: From<Error>>(
        &mut self,
        condition: Id,
        yes: impl FnOnce(&mut Self) -> Result<(), E>,
    ) -> Result<(), E> {
        let [first, merge] = std::array::from_fn(|_| self.module.next());
        put(&mut self.words, op::SELECTION_MERGE, &[merge, 0]);
        put(
            &mut self.words,
            op::BRANCH_CONDITIONAL,
            &[condition, first, merge],
        );
        self.start(first);
        yes(self)?;
        if self.open {
            put(&mut self.words, op::BRANCH, &[merge]);
        }
        self.start(merge);
        Ok(())
    }
    /// Returns `value`. What follows in this block is never reached.
    pub fn give(&mut self, value: Id) {
        if self.open {
            put(&mut self.words, op::RETURN_VALUE, &[value]);
            self.open = false;
        }
    }
    /// Whether the way here has already returned.
    pub fn over(&self) -> bool {
        !self.open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `layout(constant_id = 0) const uint size = 1;` and `float value(uint at) { return 0.0; }`.
    fn module() -> Module {
        let mut words = vec![0x0723_0203, 0x0001_0600, 0, 20, 0];
        let name = |out: &mut Vec<u32>, id, name: &str| {
            let mut bytes = name.as_bytes().to_vec();
            bytes.resize(name.len() / 4 * 4 + 4, 0);
            let text: Vec<u32> = (bytes.as_chunks::<4>().0.iter())
                .map(|b| u32::from_le_bytes(*b))
                .collect();
            put(out, op::NAME, &[&[id][..], &text].concat());
        };
        name(&mut words, 3, "size");
        name(&mut words, 5, "value(u1;");
        name(&mut words, 7, "size");
        for (code, operands) in [
            (op::TYPE_INT, &[1, 32, 0][..]),
            (op::TYPE_FLOAT, &[2, 32]),
            (op::SPEC_CONSTANT, &[1, 3, 1]),
            (op::TYPE_FUNCTION, &[4, 2, 1]),
            (op::CONSTANT, &[2, 6, 0]),
            (op::FUNCTION, &[2, 5, 0, 4]),
            (op::FUNCTION_PARAMETER, &[1, 7]),
            (op::LABEL, &[8]),
            (op::RETURN_VALUE, &[6]),
            (op::FUNCTION_END, &[]),
        ] {
            put(&mut words, code, operands);
        }
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        Module::new(&bytes).unwrap()
    }
    fn instructions(words: &[u32], code: u32) -> Vec<Vec<u32>> {
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let all = Module::new(&bytes).unwrap().instructions;
        all.into_iter()
            .filter(|i| i[0] & 0xffff == code)
            .map(|i| i[1..].to_vec())
            .collect()
    }

    #[test]
    fn constants_get_values_of_their_own_type() {
        let mut module = module();
        module.set("size", Value::Uint(24)).unwrap();
        module.set("not there", Value::Uint(1)).unwrap();
        assert!(module.set("size", Value::Float(24.0)).is_err());
        let words = module.finish();
        assert_eq!(instructions(&words, op::SPEC_CONSTANT), [[1, 3, 24]]);
    }

    #[test]
    fn a_written_body_takes_the_place_of_the_stub_s() {
        let mut module = module();
        let write = |body: &mut Body<'_>, _: &[Id]| {
            let (a, b) = (body.float(1.5), body.float(0.0));
            Ok::<_, Error>(Some(body.add(a, b)))
        };
        module.define("value", write).unwrap();
        assert!(module.define("other", write).is_err());
        let words = module.finish();
        let sum = &instructions(&words, op::FADD)[..];
        let [sum] = sum else { panic!("{sum:?}") };
        // The 0.0 the shader already has, and a new 1.5.
        let constants = instructions(&words, op::CONSTANT);
        assert_eq!(
            constants,
            [vec![2, 6, 0], vec![2, sum[2], 1.5f32.to_bits()]]
        );
        assert_eq!(sum[3], 6);
        assert_eq!(instructions(&words, op::RETURN_VALUE), [[sum[1]]]);
        // The stub's parameter is gone, and its name with it.
        let named = instructions(&words, op::NAME);
        assert_eq!(named.iter().map(|i| i[0]).collect::<Vec<_>>(), [3, 5]);
        // It is never fused with another operation.
        assert_eq!(
            instructions(&words, op::DECORATE),
            [[sum[1], NO_CONTRACTION]]
        );
        // Every number is under the bound.
        assert!(words[3] > sum[1]);
    }

    #[test]
    fn lists_are_of_the_type_the_shader_returns() {
        let mut module = module();
        module.table("value", &[vec![Value::Float(2.0)]]).unwrap();
        assert!(module.table("value", &[vec![Value::Uint(2)]]).is_err());
        assert!(module.table("value", &[]).is_err());
        let mixed = [vec![Value::Float(2.0)], vec![Value::Uint(3)]];
        assert!(module.table("value", &mixed).is_err());
        let uneven = [vec![Value::Float(2.0)], vec![Value::Float(3.0); 2]];
        assert!(module.table("value", &uneven).is_err());
    }
}
