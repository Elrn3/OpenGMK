//! Runs GameMaker: Studio 1.4 bytecode (IWannaOpen).
//!
//! The code is for a stack machine, and runs here much as in GameMaker: Studio's own runner. Values are reals,
//! strings, arrays or "undefined". Variables live in the instances (`Instance::gms_vars`), in the globals here, or in
//! the running code's locals. Built-in variables and most functions are OpenGMK's own, found by name, since
//! GameMaker: Studio 1.4 kept most of GM8's; the ones it added or changed are in kernel.rs.
//!
//! How the code is laid out was worked out from the games' own data (see gmsdata).

use super::kernel;
use crate::{
    game::Game,
    gml::{self, mappings, Context, InstanceVariable, Value},
    instance::InstanceState,
    math::Real,
    numbermap::NumberMap,
};
use gmsdata::{
    bytecode::{self, access, cmp, data_type, op},
    GmsData,
};
use std::{
    cell::RefCell,
    cmp::Ordering,
    collections::{hash_map::Entry, HashMap},
    rc::Rc,
};

/// GameMaker: Studio's default epsilon for comparing reals
const EPSILON: f64 = 0.00001;

/// 2D array indices arrive flattened to row * 32000 + column
const ROW: i64 = 32000;

/// A value
#[derive(Clone, Debug)]
pub enum Var {
    Real(f64),
    Str(gml::String),
    Array(Rc<Array>),
    Undefined,
}

impl Default for Var {
    fn default() -> Self {
        Var::Real(0.0)
    }
}

impl From<f64> for Var {
    fn from(r: f64) -> Self {
        Var::Real(r)
    }
}

impl From<bool> for Var {
    fn from(b: bool) -> Self {
        Var::Real(if b { 1.0 } else { 0.0 })
    }
}

impl From<&str> for Var {
    fn from(s: &str) -> Self {
        Var::Str(s.into())
    }
}

impl Var {
    pub fn from_value(value: &Value) -> Self {
        match value {
            Value::Real(r) => Var::Real(r.into_inner()),
            Value::Str(s) => Var::Str(s.clone()),
        }
    }

    /// The value for OpenGMK's functions, which only know reals and strings
    pub fn to_value(&self) -> Value {
        match self {
            Var::Real(r) => Value::Real(Real::from(*r)),
            Var::Str(s) => Value::Str(s.clone()),
            Var::Array(_) | Var::Undefined => Value::Real(Real::from(0.0)),
        }
    }

    pub fn truthy(&self) -> bool {
        matches!(self, Var::Real(r) if *r > 0.5)
    }

    pub fn real(&self) -> gml::Result<f64> {
        match self {
            Var::Real(r) => Ok(*r),
            other => Err(error(format!("expected a number, got {}", other.type_name()))),
        }
    }

    /// The value as an integer, truncated as the runner does
    pub fn int(&self) -> gml::Result<i64> {
        self.real().map(|r| r as i64)
    }

    pub fn instance(&self) -> gml::Result<i32> {
        self.real().map(|r| r as i32)
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Var::Real(_) => "a number",
            Var::Str(_) => "a string",
            Var::Array(_) => "an array",
            Var::Undefined => "undefined",
        }
    }
}

/// An array. Arrays are values: copying one shares it, and writing to a shared one copies it first. Functions such as
/// array_copy write into the array itself, as they do in GameMaker: Studio, which every variable sharing it then sees.
#[derive(Debug, Default)]
pub struct Array {
    rows: RefCell<Vec<Vec<Var>>>,
}

impl Clone for Array {
    fn clone(&self) -> Self {
        Self { rows: RefCell::new(self.rows.borrow().clone()) }
    }
}

impl Array {
    pub fn from_row(row: Vec<Var>) -> Self {
        Self { rows: RefCell::new(vec![row]) }
    }

    fn split(index: i64) -> gml::Result<(usize, usize)> {
        if index < 0 {
            return Err(error(format!("negative array index {}", index)))
        }
        Ok(((index / ROW) as usize, (index % ROW) as usize))
    }

    pub fn get(&self, index: i64) -> gml::Result<Var> {
        let (row, column) = Self::split(index)?;
        self.rows
            .borrow()
            .get(row)
            .and_then(|r| r.get(column))
            .cloned()
            .ok_or_else(|| error(format!("array index [{}, {}] is out of range", row, column)))
    }

    pub fn set(&mut self, index: i64, value: Var) -> gml::Result<()> {
        let (row, column) = Self::split(index)?;
        Self::put(self.rows.get_mut(), row, column, vec![value]);
        Ok(())
    }

    /// Writes `values` into a row from `column` on, making the row longer if needed
    fn put(rows: &mut Vec<Vec<Var>>, row: usize, column: usize, values: Vec<Var>) {
        if rows.len() <= row {
            rows.resize_with(row + 1, Vec::new);
        }
        let r = &mut rows[row];
        if r.len() < column + values.len() {
            r.resize(column + values.len(), Var::Real(0.0));
        }
        for (slot, value) in r[column..].iter_mut().zip(values) {
            *slot = value;
        }
    }

    /// Up to `count` values of a row from `column` on (fewer if the row ends first)
    pub fn part(&self, row: usize, column: usize, count: usize) -> Vec<Var> {
        let rows = self.rows.borrow();
        rows.get(row).map_or_else(Vec::new, |r| r.iter().skip(column).take(count).cloned().collect())
    }

    /// Writes into the array itself, even if variables share it (see the note on `Array`)
    pub fn put_shared(&self, row: usize, column: usize, values: Vec<Var>) {
        Self::put(&mut self.rows.borrow_mut(), row, column, values);
    }

    pub fn len(&self, row: usize) -> usize {
        self.rows.borrow().get(row).map_or(0, Vec::len)
    }

    pub fn height(&self) -> usize {
        self.rows.borrow().len()
    }
}

pub fn error(message: String) -> gml::Error {
    gml::Error::FunctionError("GameMaker: Studio".into(), message)
}

/// What a variable in the code refers to
#[derive(Clone, Copy, Debug)]
enum VarRef {
    /// A variable the game made, by name (see `Program::names`)
    User(u32),
    Builtin(Builtin),
}

#[derive(Clone, Copy, Debug)]
enum Builtin {
    Opengmk(InstanceVariable),
    Argument(usize),
    Arguments,
    ArgumentCount,
    ApplicationSurface,
    DeltaTime,
    FpsReal,
    /// The map about the event that's running, if it's one of those that answer something the game asked for
    AsyncLoad,
    /// The folder files are written in
    GameSaveId,
    /// The constant undefined, which GameMaker: Studio 1.4 reads as a built-in variable
    Undefined,
    Unknown(u32),
}

/// What a function call in the code calls
#[derive(Clone)]
enum FuncRef {
    /// A script: index into the code
    Script(usize),
    Gms(kernel::Function),
    Opengmk(gml::Function),
    Unknown(String),
}

/// The game's code and what its references were resolved to. Shared, so it can be read while the game changes.
pub struct Program {
    pub data: GmsData,
    vars: Box<[VarRef]>,
    funcs: Box<[FuncRef]>,
    strings: Box<[gml::String]>,
    names: Vec<String>,
    name_ids: HashMap<String, u32>,
    /// Names the code never uses, given IDs when variable_global_set and friends set them
    extra_names: RefCell<HashMap<String, u32>>,
}

/// Where the IDs of names the code doesn't use start
const EXTRA_NAMES: u32 = 0x4000_0000;

impl Program {
    pub fn new(data: GmsData) -> Self {
        let mut names = Vec::new();
        let mut name_ids = HashMap::new();
        let mut name_id = |name: &str| -> u32 {
            *name_ids.entry(name.to_string()).or_insert_with(|| {
                names.push(name.to_string());
                (names.len() - 1) as u32
            })
        };
        let vars = data
            .variables
            .iter()
            .map(|v| {
                // Built-in variables have the ID -6
                if v.id == -6 { VarRef::Builtin(builtin(&v.name, &mut name_id)) } else { VarRef::User(name_id(&v.name)) }
            })
            .collect();
        let funcs = data
            .functions
            .iter()
            .map(|f| {
                if let Some(script) = data.scripts.iter().flatten().find(|s| s.name == f.name && s.code >= 0) {
                    FuncRef::Script(script.code as usize)
                } else if let Some(function) = kernel::find(&f.name) {
                    FuncRef::Gms(function)
                } else if let Some(function) = opengmk_function(&f.name) {
                    FuncRef::Opengmk(function)
                } else {
                    FuncRef::Unknown(f.name.clone())
                }
            })
            .collect();
        let strings = data.strings.iter().map(|s| gml::String::from(&s[..])).collect();
        Self { data, vars, funcs, strings, names, name_ids, extra_names: RefCell::new(HashMap::new()) }
    }

    /// Functions the game calls that aren't supported, and built-in variables it uses that aren't
    pub fn unsupported(&self) -> (Vec<&str>, Vec<&str>) {
        let functions = self
            .funcs
            .iter()
            .filter_map(|f| match f {
                FuncRef::Unknown(name) => Some(name.as_str()),
                _ => None,
            })
            .collect();
        let variables = self
            .vars
            .iter()
            .filter_map(|v| match v {
                VarRef::Builtin(Builtin::Unknown(id)) => Some(self.name(*id)),
                _ => None,
            })
            .collect();
        (functions, variables)
    }

    pub fn name(&self, id: u32) -> &str {
        self.names.get(id as usize).map_or("?", String::as_str)
    }

    /// The name an ID stands for, whether the code uses it or not (see `named_or_add`)
    pub fn any_name(&self, id: u32) -> String {
        match self.names.get(id as usize) {
            Some(name) => name.clone(),
            None => {
                let extra = self.extra_names.borrow();
                extra.iter().find(|(_, &other)| other == id).map_or_else(|| "?".into(), |(name, _)| name.clone())
            },
        }
    }

    /// The ID a variable name has, if the game uses it
    pub fn name_id(&self, name: &str) -> Option<u32> {
        self.name_ids.get(name).copied()
    }

    /// The ID a variable name has, if the game uses it or set it by name
    fn named(&self, name: &str) -> Option<u32> {
        self.name_id(name).or_else(|| self.extra_names.borrow().get(name).copied())
    }

    /// The ID for a variable name, giving one to a name the code never uses
    fn named_or_add(&self, name: &str) -> u32 {
        if let Some(id) = self.named(name) {
            return id
        }
        let mut extra = self.extra_names.borrow_mut();
        let next = EXTRA_NAMES + extra.len() as u32;
        *extra.entry(name.to_string()).or_insert(next)
    }

    fn var(&self, reference: u32) -> gml::Result<VarRef> {
        let index = bytecode::reference_index(reference);
        self.vars.get(index).copied().ok_or_else(|| error(format!("variable {} doesn't exist", index)))
    }
}

fn builtin(name: &str, name_id: &mut impl FnMut(&str) -> u32) -> Builtin {
    match name {
        "argument" => Builtin::Arguments,
        "argument_count" => Builtin::ArgumentCount,
        "application_surface" => Builtin::ApplicationSurface,
        "delta_time" => Builtin::DeltaTime,
        "fps_real" => Builtin::FpsReal,
        "async_load" => Builtin::AsyncLoad,
        "game_save_id" => Builtin::GameSaveId,
        "undefined" => Builtin::Undefined,
        _ => {
            if let Some(n) = name.strip_prefix("argument").and_then(|n| n.parse::<usize>().ok()) {
                Builtin::Argument(n)
            } else if let Some(var) = mappings::get_instance_variable_by_name(name.as_bytes())
                .copied()
                .or_else(|| mappings::get_instance_variable_by_name(name.replace("colour", "color").as_bytes()).copied())
            {
                // GameMaker: Studio also spells "color" as "colour"
                Builtin::Opengmk(var)
            } else {
                Builtin::Unknown(name_id(name))
            }
        },
    }
}

/// OpenGMK's function with this name. GameMaker: Studio also spells "color" as "colour".
fn opengmk_function(name: &str) -> Option<gml::Function> {
    mappings::FUNCTIONS
        .get(name)
        .copied()
        .or_else(|| if name.contains("colour") { mappings::FUNCTIONS.get(name.replace("colour", "color").as_str()).copied() } else { None })
}

/// GameMaker: Studio state for a running game
pub struct Runner {
    pub program: Rc<Program>,
    pub globals: NumberMap<u32, Var>,
    pub state: kernel::State,
    pub audio: super::audio::Audio,
}

impl Runner {
    pub fn new(program: Program, audio: super::audio::Audio) -> Self {
        Self { program: Rc::new(program), globals: Default::default(), state: Default::default(), audio }
    }
}

/// A running piece of code
struct Frame {
    stack: Vec<Var>,
    locals: NumberMap<u32, Var>,
    args: Vec<Var>,
    /// The `with` statements it's inside
    envs: Vec<Env>,
}

struct Env {
    list: Vec<usize>,
    position: usize,
    this: usize,
    other: usize,
}

impl Frame {
    fn push(&mut self, value: Var) {
        self.stack.push(value)
    }

    fn pop(&mut self) -> gml::Result<Var> {
        self.stack.pop().ok_or_else(|| error("the stack is empty".into()))
    }
}

enum Step {
    Next(usize),
    Return(Var),
}

impl Game {
    pub fn gms_program(&self) -> gml::Result<Rc<Program>> {
        self.gms.as_ref().map(|r| r.program.clone()).ok_or_else(|| error("this isn't a GameMaker: Studio game".into()))
    }

    /// Runs a piece of code for OpenGMK: an event, a room's or instance's creation code, or a script
    pub fn gms_execute(&mut self, code: usize, context: &mut Context) -> gml::Result<()> {
        // Taken, as code that this code sets off doesn't see them (each call has its own here)
        let arguments = std::mem::take(&mut self.arguments);
        let args = arguments.values.iter().take(arguments.count).map(Var::from_value).collect();
        let result = self.gms_call(code, context, args)?;
        context.return_value = result.to_value();
        Ok(())
    }

    /// Runs a piece of code with these arguments, and returns what it returns
    pub fn gms_call(&mut self, code: usize, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
        let program = self.gms_program()?;
        let (this, other) = (context.this, context.other);
        let mut frame = Frame { stack: Vec::with_capacity(16), locals: Default::default(), args, envs: Vec::new() };
        let result = self.gms_run(&program, code, &mut frame, context);
        context.this = this;
        context.other = other;
        result
    }

    fn gms_run(&mut self, program: &Program, code: usize, frame: &mut Frame, context: &mut Context) -> gml::Result<Var> {
        let code = program.data.code.get(code).ok_or_else(|| error(format!("code {} doesn't exist", code)))?;
        let words = &code.words;
        let mut pc = 0;
        while let Some(&word) = words.get(pc) {
            match self.gms_step(program, words, pc, word, frame, context) {
                Ok(Step::Next(next)) => pc = next,
                Ok(Step::Return(value)) => return Ok(value),
                // Says where it went wrong, which nests when code calls code
                Err(e) => return Err(gml::Error::FunctionError(format!("{} at {}", code.name, pc), e.to_string())),
            }
        }
        Ok(Var::Real(0.0))
    }

    fn gms_step(
        &mut self,
        program: &Program,
        words: &[u32],
        pc: usize,
        word: u32,
        frame: &mut Frame,
        context: &mut Context,
    ) -> gml::Result<Step> {
        let operand =
            |k: usize| words.get(pc + k).copied().ok_or_else(|| error("the code ends inside an instruction".into()));
        let jump = || -> gml::Result<Step> {
            let target = pc as i64 + i64::from(bytecode::branch_offset(word));
            if target < 0 || target as usize > words.len() {
                Err(error(format!("branch to {} is outside the code", target)))
            } else {
                Ok(Step::Next(target as usize))
            }
        };
        match bytecode::opcode(word) {
            op::PUSHI => frame.push(Var::Real(f64::from(bytecode::short(word)))),
            op::PUSH | op::PUSHLOC | op::PUSHGLB | op::PUSHBLTN => {
                let value = match bytecode::type1(word) {
                    data_type::DOUBLE => {
                        Var::Real(f64::from_bits(u64::from(operand(1)?) | (u64::from(operand(2)?) << 32)))
                    },
                    data_type::FLOAT => Var::Real(f64::from(f32::from_bits(operand(1)?))),
                    data_type::INT32 => Var::Real(f64::from(operand(1)? as i32)),
                    data_type::INT64 => Var::Real((u64::from(operand(1)?) | (u64::from(operand(2)?) << 32)) as i64 as f64),
                    data_type::BOOLEAN => Var::from(operand(1)? != 0),
                    data_type::STRING => {
                        let index = operand(1)? as usize;
                        Var::Str(
                            program
                                .strings
                                .get(index)
                                .cloned()
                                .ok_or_else(|| error(format!("string {} doesn't exist", index)))?,
                        )
                    },
                    data_type::INT16 => Var::Real(f64::from(bytecode::short(word))),
                    data_type::VARIABLE => self.gms_read(program, frame, context, word, operand(1)?)?,
                    t => return Err(error(format!("can't push type {}", t))),
                };
                frame.push(value);
            },
            op::POP => self.gms_write(program, frame, context, word, operand(1)?)?,
            op::POPZ => {
                frame.pop()?;
            },
            op::DUP => {
                let count = (word & 0xFF) as usize + 1;
                let len = frame.stack.len();
                if count > len {
                    return Err(error("dup with too few values on the stack".into()))
                }
                for i in len - count..len {
                    let value = frame.stack[i].clone();
                    frame.push(value);
                }
            },
            op::CONV => {
                let value = frame.pop()?;
                frame.push(match (bytecode::type2(word), value) {
                    (data_type::BOOLEAN, value) => Var::from(value.truthy()),
                    (data_type::INT32 | data_type::INT64 | data_type::INT16, Var::Real(r)) => Var::Real(r.trunc()),
                    (_, value) => value,
                });
            },
            op::ADD | op::SUB | op::MUL | op::DIV | op::REM | op::MOD | op::AND | op::OR | op::XOR | op::SHL | op::SHR => {
                let right = frame.pop()?;
                let left = frame.pop()?;
                frame.push(arithmetic(bytecode::opcode(word), left, right)?);
            },
            op::NEG => {
                let value = frame.pop()?.real()?;
                frame.push(Var::Real(-value));
            },
            op::NOT => {
                let value = frame.pop()?;
                frame.push(match bytecode::type1(word) {
                    data_type::BOOLEAN => Var::from(!value.truthy()),
                    _ => Var::Real(!value.int()? as f64),
                });
            },
            op::CMP => {
                let right = frame.pop()?;
                let left = frame.pop()?;
                frame.push(Var::from(compare(((word >> 8) & 0xFF) as u8, &left, &right)?));
            },
            op::B => return jump(),
            op::BT => {
                if frame.pop()?.truthy() {
                    return jump()
                }
            },
            op::BF => {
                if !frame.pop()?.truthy() {
                    return jump()
                }
            },
            op::RET => return Ok(Step::Return(frame.pop()?)),
            op::EXIT => return Ok(Step::Return(Var::Real(0.0))),
            op::CALL => {
                let argc = (word & 0xFFFF) as usize;
                let index = bytecode::reference_index(operand(1)?);
                let function = program.funcs.get(index).ok_or_else(|| error(format!("function {} doesn't exist", index)))?;
                if frame.stack.len() < argc {
                    return Err(error("a call with too few values on the stack".into()))
                }
                // The first argument is on top
                let mut args = Vec::with_capacity(argc);
                for _ in 0..argc {
                    args.push(frame.pop()?);
                }
                let traced = crate::devtest::trace_names()
                    .and_then(|names| program.data.functions.get(index).filter(|f| names.contains(&f.name)))
                    .map(|f| (f.name.clone(), args.clone()));
                let result = self.gms_call_function(function, context, args);
                if let Some((name, args)) = traced {
                    crate::devtest::trace_gms_call(&name, &args, &result);
                }
                frame.push(result?);
            },
            op::PUSHENV => {
                let target = frame.pop()?.instance()?;
                let list = self.gms_with_list(target, context);
                let first = list.first().copied();
                frame.envs.push(Env { list, position: 0, this: context.this, other: context.other });
                match first {
                    Some(first) => {
                        context.other = context.this;
                        context.this = first;
                    },
                    // Nothing to run it for: go to the popenv, which ends it
                    None => return jump(),
                }
            },
            op::POPENV => {
                if word & 0xFF_FFFF == bytecode::POPENV_EXIT {
                    // Leaving the statement early (break, exit)
                    let env = frame.envs.pop().ok_or_else(|| error("popenv outside a with statement".into()))?;
                    context.this = env.this;
                    context.other = env.other;
                } else {
                    let env = frame.envs.last_mut().ok_or_else(|| error("popenv outside a with statement".into()))?;
                    let list = &self.room.instance_list;
                    // The next instance that's still there
                    while let Some(&next) = env.list.get(env.position + 1) {
                        env.position += 1;
                        if list.get(next).state.get() == InstanceState::Active {
                            context.this = next;
                            return jump()
                        }
                    }
                    let env = frame.envs.pop().unwrap();
                    context.this = env.this;
                    context.other = env.other;
                }
            },
            // Checks of array indices
            op::BREAK => (),
            o => return Err(error(format!("unknown instruction {:#04x}", o))),
        }
        Ok(Step::Next(pc + bytecode::length(word)))
    }

    fn gms_call_function(&mut self, function: &FuncRef, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
        match function {
            FuncRef::Script(code) => self.gms_call(*code, context, args),
            FuncRef::Gms(f) => f.0(self, context, args),
            FuncRef::Opengmk(f) => {
                let values: Vec<Value> = args.iter().map(Var::to_value).collect();
                f.invoke(self, context, &values).map(|v| Var::from_value(&v))
            },
            FuncRef::Unknown(name) => Err(gml::Error::UnknownFunction(name.clone())),
        }
    }

    /// Reads a variable for a push instruction
    fn gms_read(
        &mut self,
        program: &Program,
        frame: &mut Frame,
        context: &mut Context,
        word: u32,
        reference: u32,
    ) -> gml::Result<Var> {
        let var = program.var(reference)?;
        match bytecode::reference_access(reference) {
            access::NORMAL => self.gms_get(program, frame, context, var, i32::from(bytecode::short(word)), None),
            access::STACK_TOP => {
                let target = frame.pop()?.instance()?;
                self.gms_get(program, frame, context, var, target, None)
            },
            access::ARRAY => {
                let index = frame.pop()?.int()?;
                let target = frame.pop()?.instance()?;
                self.gms_get(program, frame, context, var, target, Some(index))
            },
            a => Err(error(format!("unknown variable access {:#x}", a))),
        }
    }

    /// Sets a variable for a pop instruction
    fn gms_write(
        &mut self,
        program: &Program,
        frame: &mut Frame,
        context: &mut Context,
        word: u32,
        reference: u32,
    ) -> gml::Result<()> {
        let var = program.var(reference)?;
        // After a dup (as in `a[i] += 1`), the value is on top of the instance and index
        let value_on_top = bytecode::type1(word) == data_type::INT32;
        match bytecode::reference_access(reference) {
            access::NORMAL => {
                let value = frame.pop()?;
                self.gms_set(program, frame, context, var, i32::from(bytecode::short(word)), None, value)
            },
            access::STACK_TOP => {
                let (target, value) = if value_on_top {
                    let value = frame.pop()?;
                    (frame.pop()?.instance()?, value)
                } else {
                    let target = frame.pop()?.instance()?;
                    (target, frame.pop()?)
                };
                self.gms_set(program, frame, context, var, target, None, value)
            },
            access::ARRAY => {
                let (target, index, value) = if value_on_top {
                    let value = frame.pop()?;
                    let index = frame.pop()?.int()?;
                    (frame.pop()?.instance()?, index, value)
                } else {
                    let index = frame.pop()?.int()?;
                    let target = frame.pop()?.instance()?;
                    (target, index, frame.pop()?)
                };
                self.gms_set(program, frame, context, var, target, Some(index), value)
            },
            a => Err(error(format!("unknown variable access {:#x}", a))),
        }
    }

    fn gms_get(
        &mut self,
        program: &Program,
        frame: &mut Frame,
        context: &mut Context,
        var: VarRef,
        target: i32,
        index: Option<i64>,
    ) -> gml::Result<Var> {
        match var {
            VarRef::Builtin(builtin) => self.gms_get_builtin(program, frame, context, builtin, target, index),
            VarRef::User(id) => {
                let value = match target {
                    gml::LOCAL => frame.locals.get(&id).cloned(),
                    gml::GLOBAL => self.gms.as_ref().and_then(|r| r.globals.get(&id).cloned()),
                    _ => {
                        let handle = self.gms_read_target(target, context)?;
                        self.room.instance_list.get(handle).gms_vars.borrow().get(&id).cloned()
                    },
                };
                let value = value.ok_or_else(|| error(format!("variable {} isn't set", program.name(id))))?;
                match (value, index) {
                    (value, None) => Ok(value),
                    (Var::Array(array), Some(i)) => array.get(i),
                    // Like GM8, a variable that isn't an array is its own first element
                    (value, Some(0)) => Ok(value),
                    (_, Some(i)) => Err(error(format!("{}[{}]: the variable isn't an array", program.name(id), i))),
                }
            },
        }
    }

    fn gms_set(
        &mut self,
        program: &Program,
        frame: &mut Frame,
        context: &mut Context,
        var: VarRef,
        target: i32,
        index: Option<i64>,
        value: Var,
    ) -> gml::Result<()> {
        match var {
            VarRef::Builtin(builtin) => self.gms_set_builtin(program, frame, context, builtin, target, index, value),
            VarRef::User(id) => match target {
                gml::LOCAL => store(frame.locals.entry(id), index, value),
                gml::GLOBAL => match self.gms.as_mut() {
                    Some(runner) => store(runner.globals.entry(id), index, value),
                    None => Ok(()),
                },
                _ => {
                    for handle in self.gms_write_targets(target, context)? {
                        let instance = self.room.instance_list.get(handle);
                        store(instance.gms_vars.borrow_mut().entry(id), index, value.clone())?;
                    }
                    Ok(())
                },
            },
        }
    }

    fn gms_get_builtin(
        &mut self,
        program: &Program,
        frame: &mut Frame,
        context: &mut Context,
        builtin: Builtin,
        target: i32,
        index: Option<i64>,
    ) -> gml::Result<Var> {
        match builtin {
            Builtin::Argument(n) => Ok(frame.args.get(n).cloned().unwrap_or_default()),
            Builtin::Arguments => {
                let n = index.unwrap_or(0);
                usize::try_from(n)
                    .ok()
                    .and_then(|n| frame.args.get(n))
                    .cloned()
                    .ok_or_else(|| error(format!("argument[{}] wasn't given", n)))
            },
            Builtin::ArgumentCount => Ok(Var::Real(frame.args.len() as f64)),
            Builtin::ApplicationSurface => Ok(Var::Real(f64::from(kernel::application_surface(self)))),
            Builtin::DeltaTime => Ok(Var::Real(1_000_000.0 / f64::from(self.room.speed.max(1)))),
            Builtin::FpsReal => Ok(Var::Real(f64::from(self.fps))),
            Builtin::AsyncLoad => {
                let map = self.gms.as_ref().and_then(|runner| runner.state.web.event_map);
                Ok(Var::Real(map.unwrap_or(-1).into()))
            },
            Builtin::GameSaveId => {
                let folder = std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                let folder = folder.trim_start_matches("\\\\?\\");
                Ok(Var::from(format!("{}{}", folder, std::path::MAIN_SEPARATOR).as_str()))
            },
            Builtin::Undefined => Ok(Var::Undefined),
            Builtin::Opengmk(var) => {
                let handle = self.gms_read_target(target, context)?;
                let array_index = index.map_or(0, |i| i.clamp(0, i64::from(u32::MAX)) as u32);
                self.get_instance_var(handle, &var, array_index, context).map(|v| Var::from_value(&v))
            },
            Builtin::Unknown(id) => Err(error(format!("the built-in variable {} isn't supported yet", program.name(id)))),
        }
    }

    fn gms_set_builtin(
        &mut self,
        program: &Program,
        frame: &mut Frame,
        context: &mut Context,
        builtin: Builtin,
        target: i32,
        index: Option<i64>,
        value: Var,
    ) -> gml::Result<()> {
        let mut set_argument = |n: usize, value: Var| {
            if frame.args.len() <= n {
                frame.args.resize(n + 1, Var::Real(0.0));
            }
            frame.args[n] = value;
            Ok(())
        };
        match builtin {
            Builtin::Argument(n) => set_argument(n, value),
            Builtin::Arguments => match usize::try_from(index.unwrap_or(0)) {
                Ok(n) if n < 16 => set_argument(n, value),
                _ => Err(error(format!("argument[{}] can't be set", index.unwrap_or(0)))),
            },
            Builtin::ArgumentCount
            | Builtin::ApplicationSurface
            | Builtin::DeltaTime
            | Builtin::FpsReal
            | Builtin::AsyncLoad
            | Builtin::GameSaveId
            | Builtin::Undefined => {
                Err(error("this built-in variable is read-only".into()))
            },
            Builtin::Opengmk(var) => {
                let array_index = index.map_or(0, |i| i.clamp(0, i64::from(u32::MAX)) as u32);
                let value = value.to_value();
                for handle in self.gms_write_targets(target, context)? {
                    self.set_instance_var(handle, &var, array_index, value.clone())?;
                }
                Ok(())
            },
            Builtin::Unknown(id) => Err(error(format!("the built-in variable {} isn't supported yet", program.name(id)))),
        }
    }

    /// A variable by name (variable_global_get, variable_instance_get and friends), or None if it isn't set or the
    /// instance doesn't exist
    pub fn gms_named_var(&mut self, context: &mut Context, target: i32, name: &str) -> gml::Result<Option<Var>> {
        let program = self.gms_program()?;
        if target == gml::GLOBAL {
            return Ok(program.named(name).and_then(|id| self.gms.as_ref()?.globals.get(&id).cloned()))
        }
        let Ok(handle) = self.gms_read_target(target, context) else { return Ok(None) };
        if let Some(var) = mappings::get_instance_variable_by_name(name.as_bytes()).copied() {
            return self.get_instance_var(handle, &var, 0, context).map(|v| Some(Var::from_value(&v)))
        }
        Ok(program.named(name).and_then(|id| self.room.instance_list.get(handle).gms_vars.borrow().get(&id).cloned()))
    }

    /// Sets a variable by name (variable_global_set, variable_instance_set)
    pub fn gms_set_named_var(&mut self, context: &mut Context, target: i32, name: &str, value: Var) -> gml::Result<()> {
        let program = self.gms_program()?;
        if target != gml::GLOBAL {
            if let Some(var) = mappings::get_instance_variable_by_name(name.as_bytes()).copied() {
                let value = value.to_value();
                for handle in self.gms_write_targets(target, context)? {
                    self.set_instance_var(handle, &var, 0, value.clone())?;
                }
                return Ok(())
            }
        }
        let id = program.named_or_add(name);
        if target == gml::GLOBAL {
            if let Some(runner) = self.gms.as_mut() {
                runner.globals.insert(id, value);
            }
            return Ok(())
        }
        for handle in self.gms_write_targets(target, context)? {
            self.room.instance_list.get(handle).gms_vars.borrow_mut().insert(id, value.clone());
        }
        Ok(())
    }

    /// The instance to read a variable from
    fn gms_read_target(&self, target: i32, context: &Context) -> gml::Result<usize> {
        let list = &self.room.instance_list;
        match target {
            gml::SELF | gml::UNSPECIFIED => Ok(context.this),
            gml::OTHER => Ok(context.other),
            gml::ALL => list.iter_by_drawing().next(list).ok_or_else(|| error("there are no instances".into())),
            id if id >= 100_000 => list.get_by_instid(id).ok_or_else(|| error(format!("instance {} doesn't exist", id))),
            // The one that joined the object's list first
            object if object >= 0 => list
                .gms_find(object, 0)
                .ok_or_else(|| error(format!("there's no instance of object {}", object))),
            t => Err(error(format!("can't read a variable of {}", t))),
        }
    }

    /// The instances to set a variable on
    fn gms_write_targets(&self, target: i32, context: &Context) -> gml::Result<Vec<usize>> {
        match target {
            gml::NOONE => Ok(Vec::new()),
            id if id >= 100_000 => match self.room.instance_list.get_by_instid(id) {
                Some(handle) => Ok(vec![handle]),
                None => Err(error(format!("instance {} doesn't exist", id))),
            },
            t if t < 0 && t != gml::SELF && t != gml::OTHER && t != gml::ALL && t != gml::UNSPECIFIED => {
                Err(error(format!("can't set a variable of {}", t)))
            },
            _ => Ok(self.gms_with_list(target, context)),
        }
    }

    /// The instances a `with` statement runs for
    pub fn gms_with_list(&self, target: i32, context: &Context) -> Vec<usize> {
        let list = &self.room.instance_list;
        let mut out = Vec::new();
        match target {
            gml::SELF | gml::UNSPECIFIED => out.push(context.this),
            gml::OTHER => out.push(context.other),
            gml::ALL => {
                let mut iter = list.iter_by_drawing();
                while let Some(handle) = iter.next(list) {
                    out.push(handle);
                }
            },
            id if id >= 100_000 => out.extend(list.get_by_instid(id)),
            object if object >= 0 => out = list.gms_with_order(object),
            _ => (),
        }
        out
    }
}

/// Sets a variable, or an element of it
fn store(entry: Entry<u32, Var>, index: Option<i64>, value: Var) -> gml::Result<()> {
    match index {
        None => {
            match entry {
                Entry::Occupied(mut e) => {
                    e.insert(value);
                },
                Entry::Vacant(e) => {
                    e.insert(value);
                },
            }
            Ok(())
        },
        Some(i) => {
            let slot = entry.or_insert(Var::Undefined);
            if let Var::Array(array) = slot {
                Rc::make_mut(array).set(i, value)
            } else {
                let mut array = Array::default();
                array.set(i, value)?;
                *slot = Var::Array(Rc::new(array));
                Ok(())
            }
        },
    }
}

fn arithmetic(opcode: u8, left: Var, right: Var) -> gml::Result<Var> {
    let integers = |f: fn(i64, i64) -> i64, x: f64, y: f64| Ok(Var::Real(f(x as i64, y as i64) as f64));
    match (opcode, left, right) {
        (op::ADD, Var::Real(x), Var::Real(y)) => Ok(Var::Real(x + y)),
        (op::ADD, Var::Str(x), Var::Str(y)) => {
            let mut joined = x.as_ref().to_vec();
            joined.extend_from_slice(y.as_ref());
            Ok(Var::Str(joined.into()))
        },
        (op::SUB, Var::Real(x), Var::Real(y)) => Ok(Var::Real(x - y)),
        (op::MUL, Var::Real(x), Var::Real(y)) => Ok(Var::Real(x * y)),
        (op::DIV | op::REM | op::MOD, Var::Real(_), Var::Real(y)) if y == 0.0 => Err(error("division by zero".into())),
        (op::DIV, Var::Real(x), Var::Real(y)) => Ok(Var::Real(x / y)),
        // The `div` operator, which divides the numbers made integers (7.9 div 2.9 is 3; gmsref/reference.txt)
        (op::REM, Var::Real(_), Var::Real(y)) if y as i64 == 0 => Err(error("division by zero".into())),
        (op::REM, Var::Real(x), Var::Real(y)) => integers(|a, b| a.wrapping_div(b), x, y),
        (op::MOD, Var::Real(x), Var::Real(y)) => Ok(Var::Real(x % y)),
        (op::AND, Var::Real(x), Var::Real(y)) => integers(|a, b| a & b, x, y),
        (op::OR, Var::Real(x), Var::Real(y)) => integers(|a, b| a | b, x, y),
        (op::XOR, Var::Real(x), Var::Real(y)) => integers(|a, b| a ^ b, x, y),
        // Shifts go by the low byte of the count, and one by 64 or more shifts every bit out. A right shift keeps the
        // sign and gives an unsigned result: -8 >> 1 is 2^64 - 4. (gmsref/reference.txt)
        (op::SHL, Var::Real(x), Var::Real(y)) => {
            let count = y as i64 as u8;
            Ok(Var::Real(if count >= 64 { 0.0 } else { ((x as i64) << count) as f64 }))
        },
        (op::SHR, Var::Real(x), Var::Real(y)) => {
            let count = (y as i64 as u8).min(63);
            Ok(Var::Real(((x as i64) >> count) as u64 as f64))
        },
        (opcode, left, right) => Err(error(format!(
            "can't use operator {:#04x} on {} and {}",
            opcode,
            left.type_name(),
            right.type_name()
        ))),
    }
}

fn compare(kind: u8, left: &Var, right: &Var) -> gml::Result<bool> {
    let ordering = match (left, right) {
        (Var::Real(x), Var::Real(y)) => {
            if (x - y).abs() <= EPSILON {
                Ordering::Equal
            } else if x < y {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        },
        (Var::Str(x), Var::Str(y)) => x.as_ref().cmp(y.as_ref()),
        (Var::Undefined, Var::Undefined) => Ordering::Equal,
        // Arrays are only equal to themselves
        (Var::Array(x), Var::Array(y)) => (Rc::as_ptr(x) as usize).cmp(&(Rc::as_ptr(y) as usize)),
        // Different kinds of value are never equal, and GameMaker: Studio 1.4 doesn't stop the game when they're
        // ordered: Escape The Manor checks whether "?" is less than 10 when it draws a door, every frame. They're
        // ordered by kind, numbers first.
        _ => kind_rank(left).cmp(&kind_rank(right)),
    };
    Ok(match kind {
        cmp::LT => ordering == Ordering::Less,
        cmp::LE => ordering != Ordering::Greater,
        cmp::EQ => ordering == Ordering::Equal,
        cmp::NE => ordering != Ordering::Equal,
        cmp::GE => ordering != Ordering::Less,
        cmp::GT => ordering == Ordering::Greater,
        k => return Err(error(format!("unknown comparison {}", k))),
    })
}

/// Where a kind of value comes when values of different kinds are compared
fn kind_rank(value: &Var) -> u8 {
    match value {
        Var::Real(_) => 0,
        Var::Str(_) => 1,
        Var::Array(_) => 2,
        Var::Undefined => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::{cmp, compare, Array, Var};
    use std::rc::Rc;

    #[test]
    fn values_of_different_kinds_are_ordered_by_kind() {
        let (question, ten) = (Var::from("?"), Var::from(10.0));
        assert!(!compare(cmp::LT, &question, &ten).unwrap());
        assert!(compare(cmp::GT, &question, &ten).unwrap());
        assert!(!compare(cmp::EQ, &question, &ten).unwrap());
        assert!(compare(cmp::NE, &question, &ten).unwrap());
        assert!(compare(cmp::LT, &ten, &Var::Undefined).unwrap());
        assert!(compare(cmp::EQ, &Var::Undefined, &Var::Undefined).unwrap());
    }

    #[test]
    fn arrays_are_only_equal_to_themselves() {
        let a = Rc::new(Array::from_row(vec![Var::from(1.0)]));
        let b = Rc::new(Array::from_row(vec![Var::from(1.0)]));
        assert!(compare(cmp::EQ, &Var::Array(a.clone()), &Var::Array(a.clone())).unwrap());
        assert!(!compare(cmp::EQ, &Var::Array(a), &Var::Array(b)).unwrap());
    }

    #[test]
    fn writing_into_a_shared_array_is_seen_by_every_holder() {
        let a = Rc::new(Array::from_row(vec![Var::from(1.0), Var::from(2.0)]));
        let shared = Var::Array(a.clone());
        // array_copy(dest, 3, src, 0, 2) makes dest longer, padding with 0
        a.put_shared(0, 3, vec![Var::from("x"), Var::from("y")]);
        let Var::Array(seen) = shared else { unreachable!() };
        assert_eq!(seen.len(0), 5);
        assert!(matches!(seen.get(2).unwrap(), Var::Real(r) if r == 0.0));
        assert!(matches!(seen.get(4).unwrap(), Var::Str(s) if s.as_ref() == b"y"));
        // A copy made by writing to it doesn't change the original
        let mut copy = (*seen).clone();
        copy.set(0, Var::from(9.0)).unwrap();
        assert!(matches!(seen.get(0).unwrap(), Var::Real(r) if r == 1.0));
        assert_eq!(seen.part(0, 3, 10).len(), 2);
    }
}
