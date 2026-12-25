//! Compiles the part of GML the reference tests are written in to GameMaker: Studio 1.4's bytecode (version 16).
//!
//! The instructions are the ones GameMaker: Studio's own compiler emits for the same code, as seen in real games,
//! but simpler: every operand of arithmetic and comparisons is turned into a variable value first, so only the "v.v"
//! forms of those instructions are used (the same as for code working on variables, which is most code).

use crate::write::{Code, Strings, Variable};
use std::collections::HashMap;

/// What names mean outside the code: assets and constants
#[derive(Default)]
pub struct Names {
    pub constants: HashMap<String, f64>,
    pub objects: HashMap<String, i32>,
    pub scripts: Vec<String>,
}

/// The variable and function tables, shared by all the code
#[derive(Default)]
pub struct Tables {
    pub variables: Vec<Variable>,
    index: HashMap<(String, i32), usize>,
    next_id: i32,
    pub functions: Vec<String>,
    function_index: HashMap<String, usize>,
}

impl Tables {
    pub fn new() -> Self {
        let mut t = Self::default();
        // GameMaker: Studio 1.4.1804 always has these two first
        for name in ["prototype", "@@array@@"] {
            t.slot(name, -1);
        }
        t
    }

    /// An instance or global variable, which has a slot
    fn slot(&mut self, name: &str, instance_type: i32) -> usize {
        if let Some(&i) = self.index.get(&(name.to_string(), instance_type)) {
            return i
        }
        let id = self.next_id;
        self.next_id += 1;
        self.add(name, instance_type, id)
    }

    fn builtin(&mut self, name: &str) -> usize {
        if let Some(&i) = self.index.get(&(name.to_string(), -6)) {
            return i
        }
        let i = self.variables.len();
        self.variables.push(Variable { name: name.into(), instance_type: -1, id: -6 });
        self.index.insert((name.to_string(), -6), i);
        i
    }

    fn add(&mut self, name: &str, instance_type: i32, id: i32) -> usize {
        let i = self.variables.len();
        self.variables.push(Variable { name: name.into(), instance_type, id });
        self.index.insert((name.to_string(), instance_type), i);
        i
    }

    fn local(&mut self, name: &str, id: i32) -> usize {
        if let Some(&i) = self.index.get(&(format!("{}#{}", name, id), -7)) {
            return i
        }
        let i = self.variables.len();
        self.variables.push(Variable { name: name.into(), instance_type: -7, id });
        self.index.insert((format!("{}#{}", name, id), -7), i);
        i
    }

    fn function(&mut self, name: &str) -> usize {
        if let Some(&i) = self.function_index.get(name) {
            return i
        }
        let i = self.functions.len();
        self.functions.push(name.into());
        self.function_index.insert(name.into(), i);
        i
    }

    pub fn slots(&self) -> u32 {
        self.next_id as u32
    }
}

/// Built-in variables that belong to the game rather than an instance: read with `pushbltn`
const GAME_BUILTINS: &[&str] = &[
    "room", "room_first", "room_last", "room_width", "room_height", "room_speed", "room_persistent", "room_caption",
    "argument0", "argument1", "argument2", "argument3", "argument4", "argument5", "argument6", "argument7",
    "argument_count", "mouse_x", "mouse_y", "mouse_button", "mouse_lastbutton", "keyboard_key", "keyboard_lastkey",
    "keyboard_lastchar", "keyboard_string", "current_time", "fps", "fps_real", "instance_count", "score", "lives",
    "health", "working_directory", "game_id", "delta_time", "current_year", "current_month", "current_day",
    "application_surface", "view_enabled", "view_visible", "view_xview", "view_yview", "view_wview", "view_hview",
    "view_xport", "view_yport", "view_wport", "view_hport", "view_angle", "background_visible", "background_index",
    "background_x", "background_y", "background_htiled", "background_vtiled", "background_xscale", "background_yscale",
    "background_foreground", "background_hspeed", "background_vspeed", "background_alpha", "background_blend",
    "view_object", "view_hborder", "view_vborder", "view_hspeed", "view_vspeed",
    "async_load", "game_save_id",
];

/// Built-in variables of instances: read with `push`, like the instance's own variables
const INSTANCE_BUILTINS: &[&str] = &[
    "x", "y", "xprevious", "yprevious", "xstart", "ystart", "hspeed", "vspeed", "direction", "speed", "friction",
    "gravity", "gravity_direction", "object_index", "id", "solid", "persistent", "mask_index", "visible",
    "sprite_index", "sprite_width", "sprite_height", "image_index", "image_speed", "image_number", "image_xscale",
    "image_yscale", "image_angle", "image_alpha", "image_blend", "depth", "alarm", "bbox_left", "bbox_right",
    "bbox_top", "bbox_bottom", "path_index", "path_position", "path_positionprevious", "path_speed", "path_scale",
    "path_orientation", "path_endaction", "timeline_index", "timeline_position",
    "timeline_speed", "timeline_running", "argument",
];

// Instruction encoding (see gmsdata::bytecode)
mod op {
    pub const CONV: u32 = 0x07;
    pub const MUL: u32 = 0x08;
    pub const DIV: u32 = 0x09;
    pub const REM: u32 = 0x0A;
    pub const MOD: u32 = 0x0B;
    pub const ADD: u32 = 0x0C;
    pub const SUB: u32 = 0x0D;
    pub const AND: u32 = 0x0E;
    pub const OR: u32 = 0x0F;
    pub const XOR: u32 = 0x10;
    pub const NEG: u32 = 0x11;
    pub const NOT: u32 = 0x12;
    pub const SHL: u32 = 0x13;
    pub const SHR: u32 = 0x14;
    pub const CMP: u32 = 0x15;
    pub const POP: u32 = 0x45;
    pub const PUSHI: u32 = 0x84;
    pub const RET: u32 = 0x9C;
    pub const EXIT: u32 = 0x9D;
    pub const POPZ: u32 = 0x9E;
    pub const B: u32 = 0xB6;
    pub const BT: u32 = 0xB7;
    pub const BF: u32 = 0xB8;
    pub const PUSHENV: u32 = 0xBA;
    pub const POPENV: u32 = 0xBB;
    pub const PUSH: u32 = 0xC0;
    pub const PUSHLOC: u32 = 0xC1;
    pub const PUSHGLB: u32 = 0xC2;
    pub const PUSHBLTN: u32 = 0xC3;
    pub const CALL: u32 = 0xD9;
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    D = 0,
    I = 2,
    B = 4,
    V = 5,
    S = 6,
}

const INT16: u32 = 15;
const ACCESS_ARRAY: u32 = 0x00;
const ACCESS_STACK_TOP: u32 = 0x80;
const ACCESS_NORMAL: u32 = 0xA0;

// Parsing

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Int(i64),
    Str(String),
    Ident(String),
    Punct(&'static str),
    End,
}

const PUNCTS: &[&str] = &[
    "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "^^", "+=", "-=", "*=", "/=", "++", "--", "{", "}", "(", ")",
    "[", "]", ";", ",", ".", "=", "<", ">", "+", "-", "*", "/", "%", "!", "&", "|", "^", "~", "?", ":",
];

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    'outer: while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).map_or(false, |d| d.is_ascii_digit())) {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                i += 1;
                if i < chars.len() && (chars[i] == '-' || chars[i] == '+') {
                    i += 1;
                }
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let text: String = chars[start..i].iter().collect();
            if text.contains(['.', 'e', 'E']) {
                toks.push(Tok::Num(text.parse().map_err(|_| format!("bad number {}", text))?));
            } else {
                toks.push(Tok::Int(text.parse().map_err(|_| format!("bad number {}", text))?));
            }
        } else if c == '$' {
            let start = i + 1;
            i += 1;
            while i < chars.len() && chars[i].is_ascii_hexdigit() {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            toks.push(Tok::Int(i64::from_str_radix(&text, 16).map_err(|_| format!("bad number ${}", text))?));
        } else if c == '"' || c == '\'' {
            let start = i + 1;
            i += 1;
            while i < chars.len() && chars[i] != c {
                i += 1;
            }
            toks.push(Tok::Str(chars[start..i].iter().collect()));
            i += 1;
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            toks.push(Tok::Ident(chars[start..i].iter().collect()));
        } else {
            for p in PUNCTS {
                let pc: Vec<char> = p.chars().collect();
                if chars[i..].starts_with(&pc) {
                    toks.push(Tok::Punct(p));
                    i += pc.len();
                    continue 'outer
                }
            }
            return Err(format!("unexpected character {:?}", c))
        }
    }
    toks.push(Tok::End);
    Ok(toks)
}

#[derive(Clone, Debug)]
enum Base {
    /// By name: a local, a built-in or the instance's own variable
    Plain,
    Global,
    Myself,
    Other,
    Object(i32),
    /// An instance id worked out at run time
    Instance(Box<Expr>),
}

#[derive(Clone, Debug)]
struct Target {
    base: Base,
    name: String,
    index: Option<Box<Expr>>,
}

#[derive(Clone, Debug)]
enum Expr {
    Num(f64),
    Int(i64),
    Str(String),
    Var(Target),
    Call(String, Vec<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

#[derive(Debug)]
enum Stmt {
    Block(Vec<Stmt>),
    Var(Vec<(String, Option<Expr>)>),
    Assign(Target, Option<&'static str>, Expr),
    Call(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    For(Box<Stmt>, Expr, Box<Stmt>, Box<Stmt>),
    Repeat(Expr, Box<Stmt>),
    With(Expr, Box<Stmt>),
    Exit,
    Return(Expr),
    Break,
    Continue,
    Nothing,
}

struct Parser<'a> {
    toks: Vec<Tok>,
    at: usize,
    names: &'a Names,
}

impl Parser<'_> {
    fn peek(&self) -> &Tok {
        &self.toks[self.at]
    }

    fn next(&mut self) -> Tok {
        let t = self.toks[self.at].clone();
        if self.at + 1 < self.toks.len() {
            self.at += 1;
        }
        t
    }

    fn is(&self, p: &str) -> bool {
        matches!(self.peek(), Tok::Punct(q) if *q == p)
    }

    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Ident(q) if q == w)
    }

    fn eat(&mut self, p: &str) -> bool {
        if self.is(p) {
            self.next();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, p: &str) -> Result<(), String> {
        if self.eat(p) {
            Ok(())
        } else {
            Err(format!("expected {:?}, found {:?}", p, self.peek()))
        }
    }

    fn ident(&mut self) -> Result<String, String> {
        match self.next() {
            Tok::Ident(s) => Ok(s),
            t => Err(format!("expected a name, found {:?}", t)),
        }
    }

    fn statements(&mut self) -> Result<Vec<Stmt>, String> {
        let mut list = Vec::new();
        while *self.peek() != Tok::End {
            list.push(self.statement()?);
        }
        Ok(list)
    }

    fn statement(&mut self) -> Result<Stmt, String> {
        if self.eat(";") {
            return Ok(Stmt::Nothing)
        }
        if self.eat("{") {
            let mut list = Vec::new();
            while !self.eat("}") {
                list.push(self.statement()?);
            }
            return Ok(Stmt::Block(list))
        }
        if let Tok::Ident(word) = self.peek().clone() {
            match word.as_str() {
                "var" => {
                    self.next();
                    let mut names = Vec::new();
                    loop {
                        let name = self.ident()?;
                        let init = if self.eat("=") { Some(self.expr()?) } else { None };
                        names.push((name, init));
                        if !self.eat(",") {
                            break
                        }
                    }
                    self.eat(";");
                    return Ok(Stmt::Var(names))
                },
                "if" => {
                    self.next();
                    let cond = self.expr()?;
                    let then = self.statement()?;
                    let other = if self.is_word("else") {
                        self.next();
                        Some(Box::new(self.statement()?))
                    } else {
                        None
                    };
                    return Ok(Stmt::If(cond, Box::new(then), other))
                },
                "while" => {
                    self.next();
                    let cond = self.expr()?;
                    return Ok(Stmt::While(cond, Box::new(self.statement()?)))
                },
                "repeat" => {
                    self.next();
                    let count = self.expr()?;
                    return Ok(Stmt::Repeat(count, Box::new(self.statement()?)))
                },
                "with" => {
                    self.next();
                    let what = self.expr()?;
                    return Ok(Stmt::With(what, Box::new(self.statement()?)))
                },
                "for" => {
                    self.next();
                    self.expect("(")?;
                    let init = if self.is(";") { Stmt::Nothing } else { self.simple()? };
                    self.expect(";")?;
                    let cond = if self.is(";") { Expr::Int(1) } else { self.expr()? };
                    self.expect(";")?;
                    let step = if self.is(")") { Stmt::Nothing } else { self.simple()? };
                    self.expect(")")?;
                    let body = self.statement()?;
                    return Ok(Stmt::For(Box::new(init), cond, Box::new(step), Box::new(body)))
                },
                "exit" => {
                    self.next();
                    self.eat(";");
                    return Ok(Stmt::Exit)
                },
                "return" => {
                    self.next();
                    let e = self.expr()?;
                    self.eat(";");
                    return Ok(Stmt::Return(e))
                },
                "break" => {
                    self.next();
                    self.eat(";");
                    return Ok(Stmt::Break)
                },
                "continue" => {
                    self.next();
                    self.eat(";");
                    return Ok(Stmt::Continue)
                },
                _ => (),
            }
        }
        let s = self.simple()?;
        self.eat(";");
        Ok(s)
    }

    /// An assignment or a call
    fn simple(&mut self) -> Result<Stmt, String> {
        let e = self.postfix()?;
        let op = match self.peek() {
            Tok::Punct("=") => None,
            Tok::Punct("+=") => Some("+"),
            Tok::Punct("-=") => Some("-"),
            Tok::Punct("*=") => Some("*"),
            Tok::Punct("/=") => Some("/"),
            Tok::Punct("++") => {
                self.next();
                return match e {
                    Expr::Var(t) => Ok(Stmt::Assign(t, Some("+"), Expr::Int(1))),
                    _ => Err("++ needs a variable".into()),
                }
            },
            Tok::Punct("--") => {
                self.next();
                return match e {
                    Expr::Var(t) => Ok(Stmt::Assign(t, Some("-"), Expr::Int(1))),
                    _ => Err("-- needs a variable".into()),
                }
            },
            _ => {
                return match e {
                    Expr::Call(..) => Ok(Stmt::Call(e)),
                    _ => Err(format!("expected an assignment or a call, found {:?}", self.peek())),
                }
            },
        };
        self.next();
        let value = self.expr()?;
        match e {
            Expr::Var(t) => Ok(Stmt::Assign(t, op, value)),
            _ => Err("can only assign to a variable".into()),
        }
    }

    fn expr(&mut self) -> Result<Expr, String> {
        self.or()
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut e = self.and()?;
        while self.eat("||") || self.is_word("or") && { self.next(); true } {
            e = Expr::Or(Box::new(e), Box::new(self.and()?));
        }
        Ok(e)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut e = self.xor()?;
        while self.eat("&&") || self.is_word("and") && { self.next(); true } {
            e = Expr::And(Box::new(e), Box::new(self.xor()?));
        }
        Ok(e)
    }

    fn xor(&mut self) -> Result<Expr, String> {
        let mut e = self.comparison()?;
        while self.eat("^^") {
            e = Expr::Binary("^^", Box::new(e), Box::new(self.comparison()?));
        }
        Ok(e)
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let mut e = self.bits()?;
        loop {
            let op = match self.peek() {
                Tok::Punct(p @ ("==" | "!=" | "<" | "<=" | ">" | ">=")) => *p,
                _ => break,
            };
            self.next();
            e = Expr::Binary(op, Box::new(e), Box::new(self.bits()?));
        }
        Ok(e)
    }

    fn bits(&mut self) -> Result<Expr, String> {
        let mut e = self.shift()?;
        loop {
            let op = match self.peek() {
                Tok::Punct(p @ ("&" | "|" | "^")) => *p,
                _ => break,
            };
            self.next();
            e = Expr::Binary(op, Box::new(e), Box::new(self.shift()?));
        }
        Ok(e)
    }

    fn shift(&mut self) -> Result<Expr, String> {
        let mut e = self.sum()?;
        loop {
            let op = match self.peek() {
                Tok::Punct(p @ ("<<" | ">>")) => *p,
                _ => break,
            };
            self.next();
            e = Expr::Binary(op, Box::new(e), Box::new(self.sum()?));
        }
        Ok(e)
    }

    fn sum(&mut self) -> Result<Expr, String> {
        let mut e = self.product()?;
        loop {
            let op = match self.peek() {
                Tok::Punct(p @ ("+" | "-")) => *p,
                _ => break,
            };
            self.next();
            e = Expr::Binary(op, Box::new(e), Box::new(self.product()?));
        }
        Ok(e)
    }

    fn product(&mut self) -> Result<Expr, String> {
        let mut e = self.unary()?;
        loop {
            let op = match self.peek() {
                Tok::Punct(p @ ("*" | "/" | "%")) => *p,
                Tok::Ident(w) if w == "div" => "div",
                Tok::Ident(w) if w == "mod" => "mod",
                _ => break,
            };
            self.next();
            e = Expr::Binary(if op == "%" { "mod" } else { op }, Box::new(e), Box::new(self.unary()?));
        }
        Ok(e)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.eat("-") {
            return Ok(match self.unary()? {
                Expr::Int(n) => Expr::Int(-n),
                Expr::Num(n) => Expr::Num(-n),
                e => Expr::Neg(Box::new(e)),
            })
        }
        if self.eat("!") || self.is_word("not") && { self.next(); true } {
            return Ok(Expr::Not(Box::new(self.unary()?)))
        }
        if self.eat("+") {
            return self.unary()
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let mut e = match self.next() {
            Tok::Num(n) => Expr::Num(n),
            Tok::Int(n) => Expr::Int(n),
            Tok::Str(s) => Expr::Str(s),
            Tok::Punct("(") => {
                let e = self.expr()?;
                self.expect(")")?;
                e
            },
            Tok::Ident(name) => {
                if self.eat("(") {
                    let mut args = Vec::new();
                    if !self.eat(")") {
                        loop {
                            args.push(self.expr()?);
                            if self.eat(")") {
                                break
                            }
                            self.expect(",")?;
                        }
                    }
                    Expr::Call(name, args)
                } else {
                    match name.as_str() {
                        "true" => Expr::Int(1),
                        "false" => Expr::Int(0),
                        _ => Expr::Var(Target { base: Base::Plain, name, index: None }),
                    }
                }
            },
            t => return Err(format!("unexpected {:?}", t)),
        };
        loop {
            if self.eat("[") {
                let index = self.expr()?;
                self.expect("]")?;
                match &mut e {
                    Expr::Var(t) if t.index.is_none() => t.index = Some(Box::new(index)),
                    _ => return Err("only variables can be indexed".into()),
                }
            } else if self.is(".") {
                self.next();
                let field = self.ident()?;
                let base = match &e {
                    Expr::Var(Target { base: Base::Plain, name, index: None }) => match name.as_str() {
                        "global" => Base::Global,
                        "self" => Base::Myself,
                        "other" => Base::Other,
                        n => match self.names.objects.get(n) {
                            Some(&o) => Base::Object(o),
                            None => Base::Instance(Box::new(e.clone())),
                        },
                    },
                    _ => Base::Instance(Box::new(e.clone())),
                };
                e = Expr::Var(Target { base, name: field, index: None });
            } else {
                break
            }
        }
        Ok(e)
    }
}

// Code generation

struct Gen<'a> {
    tables: &'a mut Tables,
    names: &'a Names,
    words: Vec<u32>,
    var_refs: Vec<(usize, usize)>,
    func_refs: Vec<(usize, usize)>,
    locals: Vec<String>,
    /// For each loop: where `continue` goes (if known yet), and the branches to fill in for `break` and `continue`
    loops: Vec<(Vec<usize>, Vec<usize>)>,
    /// The code's own local variables' entries in the variable table
    local_vars: HashMap<String, usize>,
    strings: &'a mut Strings,
}

fn word(op: u32, t1: u32, t2: u32, low: u32) -> u32 {
    (op << 24) | (t2 << 20) | (t1 << 16) | (low & 0xFFFF)
}

impl Gen<'_> {
    fn emit(&mut self, w: u32) -> usize {
        self.words.push(w);
        self.words.len() - 1
    }

    fn branch(&mut self, op: u32) -> usize {
        self.emit(op << 24)
    }

    /// Points the branch at `at` to `target` (word indices)
    fn land(&mut self, at: usize, target: usize) {
        let offset = target as i32 - at as i32;
        self.words[at] = (self.words[at] & 0xFF80_0000) | (offset as u32 & 0x007F_FFFF);
    }

    fn here(&self) -> usize {
        self.words.len()
    }

    fn conv(&mut self, from: Ty, to: Ty) {
        if from != to {
            self.emit(word(op::CONV, from as u32, to as u32, 0));
        }
    }

    fn push_int(&mut self, n: i64) -> Ty {
        if (-32768..=32767).contains(&n) {
            self.emit(word(op::PUSHI, INT16, 0, n as u32));
        } else if (i32::MIN as i64..=i32::MAX as i64).contains(&n) {
            self.emit(word(op::PUSH, Ty::I as u32, 0, 0));
            self.emit(n as i32 as u32);
        } else {
            return self.push_real(n as f64)
        }
        Ty::I
    }

    fn push_real(&mut self, n: f64) -> Ty {
        self.emit(word(op::PUSH, Ty::D as u32, 0, 0));
        let bits = n.to_bits();
        self.emit(bits as u32);
        self.emit((bits >> 32) as u32);
        Ty::D
    }

    fn local(&mut self, name: &str) -> usize {
        if let Some(&v) = self.local_vars.get(name) {
            return v
        }
        self.locals.push(name.into());
        // Locals are numbered in each piece of code, and pieces share an entry for the same name and number
        let v = self.tables.local(name, self.locals.len() as i32);
        self.local_vars.insert(name.into(), v);
        v
    }

    /// What kind of variable a plain name is: (opcode to read it, instance type, variable)
    fn plain(&mut self, name: &str) -> (u32, i32, usize) {
        if let Some(&v) = self.local_vars.get(name) {
            (op::PUSHLOC, -7, v)
        } else if GAME_BUILTINS.contains(&name) {
            (op::PUSHBLTN, -1, self.tables.builtin(name))
        } else if INSTANCE_BUILTINS.contains(&name) {
            (op::PUSH, -1, self.tables.builtin(name))
        } else {
            (op::PUSH, -1, self.tables.slot(name, -1))
        }
    }

    /// The variable a field of an instance refers to
    fn field(&mut self, name: &str) -> usize {
        if GAME_BUILTINS.contains(&name) || INSTANCE_BUILTINS.contains(&name) {
            self.tables.builtin(name)
        } else {
            self.tables.slot(name, -1)
        }
    }

    fn reference(&mut self, w: u32, var: usize, access: u32) {
        let at = self.emit(w);
        self.emit(access << 24);
        self.var_refs.push((at, var));
    }

    /// Pushes the instance type and index of an array element
    fn element(&mut self, instance_type: i32, index: &Expr) -> Result<(), String> {
        self.push_int(instance_type as i64);
        let t = self.expr(index)?;
        self.conv(t, Ty::I);
        Ok(())
    }

    fn read(&mut self, t: &Target) -> Result<Ty, String> {
        // A constant (an asset or a built-in constant)
        if let (Base::Plain, None) = (&t.base, &t.index) {
            if !self.local_vars.contains_key(&t.name) {
                if let Some(&n) = self.names.objects.get(&t.name) {
                    return Ok(self.push_int(n as i64))
                }
                if let Some(i) = self.names.scripts.iter().position(|s| *s == t.name) {
                    return Ok(self.push_int(i as i64))
                }
                if let Some(&n) = self.names.constants.get(&t.name) {
                    return Ok(if n.fract() == 0.0 { self.push_int(n as i64) } else { self.push_real(n) })
                }
            }
        }
        match (&t.base, &t.index) {
            (Base::Plain, None) => {
                let (opcode, inst, var) = self.plain(&t.name);
                self.reference(word(opcode, Ty::V as u32, 0, inst as u32), var, ACCESS_NORMAL);
            },
            (Base::Plain, Some(index)) => {
                let (_, inst, var) = self.plain(&t.name);
                self.element(inst, index)?;
                self.reference(word(op::PUSH, Ty::V as u32, 0, 0), var, ACCESS_ARRAY);
            },
            (Base::Global, None) => {
                let var = self.tables.slot(&t.name, -5);
                self.reference(word(op::PUSHGLB, Ty::V as u32, 0, (-5i32) as u32), var, ACCESS_NORMAL);
            },
            (Base::Global, Some(index)) => {
                let var = self.tables.slot(&t.name, -5);
                self.element(-5, index)?;
                self.reference(word(op::PUSH, Ty::V as u32, 0, 0), var, ACCESS_ARRAY);
            },
            (Base::Myself, None) | (Base::Other, None) | (Base::Object(_), None) => {
                let inst = match t.base {
                    Base::Myself => -1,
                    Base::Other => -2,
                    Base::Object(o) => o,
                    _ => unreachable!(),
                };
                let var = self.field(&t.name);
                self.reference(word(op::PUSH, Ty::V as u32, 0, inst as u32), var, ACCESS_NORMAL);
            },
            (Base::Instance(e), None) => {
                let ty = self.expr(e)?;
                self.conv(ty, Ty::I);
                let var = self.field(&t.name);
                self.reference(word(op::PUSH, Ty::V as u32, 0, 0), var, ACCESS_STACK_TOP);
            },
            _ => return Err(format!("indexing {} that way isn't supported", t.name)),
        }
        Ok(Ty::V)
    }

    /// Stores the value on the stack (of type `ty`) in the target
    fn write(&mut self, t: &Target, ty: Ty) -> Result<(), String> {
        let pop = |t1: Ty| word(op::POP, Ty::V as u32, t1 as u32, 0);
        match (&t.base, &t.index) {
            (Base::Plain, None) => {
                let (opcode, inst, var) = self.plain(&t.name);
                let inst = if opcode == op::PUSHLOC { -7 } else { inst };
                self.reference(pop(ty) | (inst as u32 & 0xFFFF), var, ACCESS_NORMAL);
            },
            (Base::Plain, Some(index)) => {
                let (_, inst, var) = self.plain(&t.name);
                self.element(inst, index)?;
                self.reference(pop(ty), var, ACCESS_ARRAY);
            },
            (Base::Global, None) => {
                let var = self.tables.slot(&t.name, -5);
                self.reference(pop(ty) | ((-5i32) as u32 & 0xFFFF), var, ACCESS_NORMAL);
            },
            (Base::Global, Some(index)) => {
                let var = self.tables.slot(&t.name, -5);
                self.element(-5, index)?;
                self.reference(pop(ty), var, ACCESS_ARRAY);
            },
            (Base::Myself, None) | (Base::Other, None) | (Base::Object(_), None) => {
                let inst = match t.base {
                    Base::Myself => -1,
                    Base::Other => -2,
                    Base::Object(o) => o,
                    _ => unreachable!(),
                };
                let var = self.field(&t.name);
                self.reference(pop(ty) | (inst as u32 & 0xFFFF), var, ACCESS_NORMAL);
            },
            (Base::Instance(e), None) => {
                let it = self.expr(e)?;
                self.conv(it, Ty::I);
                let var = self.field(&t.name);
                self.reference(pop(ty), var, ACCESS_STACK_TOP);
            },
            _ => return Err(format!("assigning to {} that way isn't supported", t.name)),
        }
        Ok(())
    }

    fn value(&mut self, e: &Expr) -> Result<(), String> {
        let t = self.expr(e)?;
        self.conv(t, Ty::V);
        Ok(())
    }

    fn condition(&mut self, e: &Expr) -> Result<(), String> {
        let t = self.expr(e)?;
        self.conv(t, Ty::B);
        Ok(())
    }

    fn expr(&mut self, e: &Expr) -> Result<Ty, String> {
        Ok(match e {
            Expr::Int(n) => self.push_int(*n),
            Expr::Num(n) => self.push_real(*n),
            Expr::Str(s) => {
                self.emit(word(op::PUSH, Ty::S as u32, 0, 0));
                let id = self.strings.id(s);
                self.emit(id);
                Ty::S
            },
            Expr::Var(t) => self.read(t)?,
            Expr::Call(name, args) => {
                for a in args.iter().rev() {
                    self.value(a)?;
                }
                let f = self.tables.function(name);
                let at = self.emit(word(op::CALL, Ty::I as u32, 0, args.len() as u32));
                self.emit(0);
                self.func_refs.push((at, f));
                Ty::V
            },
            Expr::Neg(a) => {
                self.value(a)?;
                self.emit(word(op::NEG, Ty::V as u32, 0, 0));
                Ty::V
            },
            Expr::Not(a) => {
                self.condition(a)?;
                self.emit(word(op::NOT, Ty::B as u32, 0, 0));
                Ty::B
            },
            Expr::And(a, b) | Expr::Or(a, b) => {
                let and = matches!(e, Expr::And(..));
                self.condition(a)?;
                let skip = self.branch(if and { op::BF } else { op::BT });
                self.condition(b)?;
                let end = self.branch(op::B);
                let short = self.here();
                self.emit(word(op::PUSH, INT16, 0, if and { 0 } else { 1 }));
                self.land(skip, short);
                let after = self.here();
                self.land(end, after);
                Ty::B
            },
            Expr::Binary("^^", a, b) => {
                self.condition(a)?;
                self.condition(b)?;
                self.emit(word(op::XOR, Ty::B as u32, Ty::B as u32, 0));
                Ty::B
            },
            Expr::Binary(o, a, b) => {
                self.value(a)?;
                self.value(b)?;
                let v = Ty::V as u32;
                let cmp = |kind: u32| word(op::CMP, v, v, kind << 8);
                let (w, ty) = match *o {
                    "+" => (word(op::ADD, v, v, 0), Ty::V),
                    "-" => (word(op::SUB, v, v, 0), Ty::V),
                    "*" => (word(op::MUL, v, v, 0), Ty::V),
                    "/" => (word(op::DIV, v, v, 0), Ty::V),
                    "div" => (word(op::REM, v, v, 0), Ty::V),
                    "mod" => (word(op::MOD, v, v, 0), Ty::V),
                    "&" => (word(op::AND, v, v, 0), Ty::V),
                    "|" => (word(op::OR, v, v, 0), Ty::V),
                    "^" => (word(op::XOR, v, v, 0), Ty::V),
                    "<<" => (word(op::SHL, v, v, 0), Ty::V),
                    ">>" => (word(op::SHR, v, v, 0), Ty::V),
                    "<" => (cmp(1), Ty::B),
                    "<=" => (cmp(2), Ty::B),
                    "==" => (cmp(3), Ty::B),
                    "!=" => (cmp(4), Ty::B),
                    ">=" => (cmp(5), Ty::B),
                    ">" => (cmp(6), Ty::B),
                    other => return Err(format!("operator {} isn't supported", other)),
                };
                self.emit(w);
                ty
            },
        })
    }

    fn stmt(&mut self, s: &Stmt) -> Result<(), String> {
        match s {
            Stmt::Nothing => (),
            Stmt::Block(list) => {
                for s in list {
                    self.stmt(s)?;
                }
            },
            Stmt::Var(names) => {
                for (name, init) in names {
                    self.local(name);
                    if let Some(e) = init {
                        let t = Target { base: Base::Plain, name: name.clone(), index: None };
                        let ty = self.expr(e)?;
                        self.write(&t, ty)?;
                    }
                }
            },
            Stmt::Assign(t, None, e) => {
                // An array element's value goes first, then where it goes (see `write`)
                let ty = self.expr(e)?;
                self.write(t, ty)?;
            },
            Stmt::Assign(t, Some(o), e) => {
                let sum = Expr::Binary(o, Box::new(Expr::Var(t.clone())), Box::new(e.clone()));
                self.value(&sum)?;
                self.write(t, Ty::V)?;
            },
            Stmt::Call(e) => {
                self.expr(e)?;
                self.emit(word(op::POPZ, Ty::V as u32, 0, 0));
            },
            Stmt::If(cond, then, other) => {
                self.condition(cond)?;
                let to_else = self.branch(op::BF);
                self.stmt(then)?;
                match other {
                    Some(other) => {
                        let to_end = self.branch(op::B);
                        let at = self.here();
                        self.land(to_else, at);
                        self.stmt(other)?;
                        let at = self.here();
                        self.land(to_end, at);
                    },
                    None => {
                        let at = self.here();
                        self.land(to_else, at);
                    },
                }
            },
            Stmt::While(cond, body) => {
                let top = self.here();
                self.condition(cond)?;
                let out = self.branch(op::BF);
                self.loops.push((Vec::new(), Vec::new()));
                self.stmt(body)?;
                let back = self.branch(op::B);
                self.land(back, top);
                self.finish_loop(top, out)?;
            },
            Stmt::For(init, cond, step, body) => {
                self.stmt(init)?;
                let top = self.here();
                self.condition(cond)?;
                let out = self.branch(op::BF);
                self.loops.push((Vec::new(), Vec::new()));
                self.stmt(body)?;
                let cont = self.here();
                self.stmt(step)?;
                let back = self.branch(op::B);
                self.land(back, top);
                self.finish_loop(cont, out)?;
            },
            Stmt::Repeat(count, body) => {
                // A hidden counter, counted down
                let name = format!("__repeat{}", self.locals.len());
                self.local(&name);
                let counter = Target { base: Base::Plain, name: name.clone(), index: None };
                let ty = self.expr(count)?;
                self.write(&counter, ty)?;
                let cond = Expr::Binary(">", Box::new(Expr::Var(counter.clone())), Box::new(Expr::Int(0)));
                let top = self.here();
                self.condition(&cond)?;
                let out = self.branch(op::BF);
                self.stmt(&Stmt::Assign(counter.clone(), Some("-"), Expr::Int(1)))?;
                self.loops.push((Vec::new(), Vec::new()));
                self.stmt(body)?;
                let back = self.branch(op::B);
                self.land(back, top);
                self.finish_loop(top, out)?;
            },
            Stmt::With(what, body) => {
                let ty = self.expr(what)?;
                self.conv(ty, Ty::I);
                let push = self.branch(op::PUSHENV);
                let start = self.here();
                self.stmt(body)?;
                let pop = self.branch(op::POPENV);
                self.land(pop, start);
                self.land(push, pop);
            },
            Stmt::Exit => {
                self.emit(word(op::EXIT, Ty::I as u32, 0, 0));
            },
            Stmt::Return(e) => {
                self.value(e)?;
                self.emit(word(op::RET, Ty::V as u32, 0, 0));
            },
            Stmt::Break => {
                let at = self.branch(op::B);
                self.loops.last_mut().ok_or("break outside a loop")?.0.push(at);
            },
            Stmt::Continue => {
                let at = self.branch(op::B);
                self.loops.last_mut().ok_or("continue outside a loop")?.1.push(at);
            },
        }
        Ok(())
    }

    fn finish_loop(&mut self, cont: usize, out: usize) -> Result<(), String> {
        let end = self.here();
        self.land(out, end);
        let (breaks, conts) = self.loops.pop().ok_or("loop")?;
        for b in breaks {
            self.land(b, end);
        }
        for c in conts {
            self.land(c, cont);
        }
        Ok(())
    }
}


/// Compiles one piece of code
pub fn compile(tables: &mut Tables, strings: &mut Strings, names: &Names, name: &str, source: &str) -> Result<Code, String> {
    let toks = lex(source).map_err(|e| format!("{}: {}", name, e))?;
    let mut parser = Parser { toks, at: 0, names };
    let list = parser.statements().map_err(|e| format!("{}: {}", name, e))?;
    // Every piece of code has "arguments" as its first local
    tables.variables.push(Variable { name: "arguments".into(), instance_type: -7, id: 0 });
    let mut gen = Gen {
        tables,
        names,
        words: Vec::new(),
        var_refs: Vec::new(),
        func_refs: Vec::new(),
        locals: Vec::new(),
        loops: Vec::new(),
        local_vars: HashMap::new(),
        strings,
    };
    for s in &list {
        gen.stmt(s).map_err(|e| format!("{}: {}", name, e))?;
    }
    Ok(Code { name: name.into(), words: gen.words, locals: gen.locals, var_refs: gen.var_refs, func_refs: gen.func_refs })
}
