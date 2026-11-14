//! Bambu Studio's placeholder language (libslic3r `PlaceholderParser`), as
//! used by the start, end, layer-change, timelapse and filament-change
//! G-code templates.
//!
//! Supported, following the C++ grammar:
//! - legacy expansions `[var]`, `[var_N]` and `[var[index_var]]`, which print
//!   the option as Bambu serializes it;
//! - `{expr}`: `+ - * / %`, unary `- + ! not`, comparisons
//!   (`== != <> < > <= >=`), `&& || and or`, the ternary `?:`, parentheses,
//!   literals (integers, reals with a decimal point, `true`/`false`, `"strings"`),
//!   variables and `var[expr]` indexing, and the functions `min`, `max`, `int`,
//!   `round`, `floor`, `ceil`, `digits` and `zdigits`;
//! - `{if}`, `{elsif}`, `{else}`, `{endif}`, nested.
//!
//! Not supported (the A1 templates do not use them): regular expressions
//! (`=~`, `!~`), `random()` and `filament_change()`.
//!
//! Values follow the C++ types: integer arithmetic stays integer (so `24/20`
//! is 1), reals print like C++ `ostream <<` (6 significant digits, no trailing
//! zeros). Option values come in as Bambu's strings; their type is inferred
//! from the text (`"1"` is an integer, `"0.4"` a real, `"15%"` the real 15).
//! Because a Bambu boolean option is stored as `"0"`/`"1"`, conditions and
//! logic operators accept integers and reals as truth values (non-zero is
//! true), where the C++ parser knows the option is a bool.
//!
//! A template is parsed once into a [`Template`] and can be rendered many
//! times (the layer-change G-code runs once per layer).

use std::collections::HashMap;
use std::fmt;

use nudl_profile::RawConfig;
use serde_json::Value as Json;

/// A typed value of the expression language.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl Value {
    /// Infers the type of a Bambu option string.
    #[must_use]
    pub fn infer(s: &str) -> Value {
        match s {
            "true" => return Value::Bool(true),
            "false" => return Value::Bool(false),
            _ => {}
        }
        let bytes = s.as_bytes();
        let digits = |b: &[u8]| !b.is_empty() && b.iter().all(u8::is_ascii_digit);
        let body = bytes.strip_prefix(b"-").unwrap_or(bytes);
        if digits(body)
            && let Ok(i) = s.parse::<i64>()
        {
            return Value::Int(i);
        }
        let num = s.strip_suffix('%').unwrap_or(s);
        if num.bytes().any(|c| c.is_ascii_digit())
            && num
                .bytes()
                .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'+' | b'e' | b'E'))
            && let Ok(f) = num.parse::<f64>()
        {
            return Value::Float(f);
        }
        Value::Str(s.to_owned())
    }

    fn type_name(&self) -> &'static str {
        match self {
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "real",
            Value::Str(_) => "string",
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    fn truth(&self) -> Result<bool, String> {
        match self {
            Value::Bool(b) => Ok(*b),
            Value::Int(i) => Ok(*i != 0),
            Value::Float(f) => Ok(*f != 0.0),
            Value::Str(s) => Err(format!("not a boolean expression: string {s:?}")),
        }
    }

    /// The text this value prints as, like the C++ `expr::to_string`.
    pub fn write_to(&self, out: &mut String) {
        match self {
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(i) => {
                let mut buf = itoa::Buffer::new();
                out.push_str(buf.format(*i));
            }
            Value::Float(f) => format_g(*f, out),
            Value::Str(s) => out.push_str(s),
        }
    }

    fn to_text(&self) -> String {
        let mut s = String::new();
        self.write_to(&mut s);
        s
    }
}

/// Formats like C++ `std::ostream << double` with the default precision of 6
/// (the `%g` conversion): 6 significant digits, trailing zeros removed,
/// scientific notation below 1e-4 and from 1e6.
pub fn format_g(v: f64, out: &mut String) {
    use std::fmt::Write as _;
    if v == 0.0 {
        out.push_str(if v.is_sign_negative() { "-0" } else { "0" });
        return;
    }
    if !v.is_finite() {
        out.push_str(if v.is_nan() {
            "nan"
        } else if v > 0.0 {
            "inf"
        } else {
            "-inf"
        });
        return;
    }
    // Round to 6 significant digits first; the exponent after rounding picks
    // the notation, as printf does.
    let sci = format!("{v:.5e}");
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..6).contains(&exp) {
        let mant = trim_fraction(mant);
        let _ = write!(out, "{mant}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    } else {
        let decimals = (5 - exp).max(0) as usize;
        let fixed = format!("{v:.decimals$}");
        out.push_str(trim_fraction(&fixed));
    }
}

fn trim_fraction(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

/// A variable: a scalar or a vector (one entry per extruder or filament),
/// with both its serialized text (for `[legacy]` expansion) and its typed values.
#[derive(Clone, Debug, PartialEq)]
pub struct Var {
    vector: bool,
    raw: Vec<String>,
    typed: Vec<Value>,
}

impl Var {
    fn scalar_text(raw: String) -> Var {
        let typed = vec![Value::infer(&raw)];
        Var {
            vector: false,
            raw: vec![raw],
            typed,
        }
    }

    fn vector_text(raw: Vec<String>) -> Var {
        let typed = raw.iter().map(|s| Value::infer(s)).collect();
        Var {
            vector: true,
            raw,
            typed,
        }
    }
}

/// The variables a template sees: the print options plus values the G-code
/// generator computes (layer number, first-layer bounds, ...).
#[derive(Clone, Debug, Default)]
pub struct Vars {
    map: HashMap<String, Var>,
    current_extruder: usize,
}

impl Vars {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// All options of `config`. Strings become scalars and arrays vectors.
    #[must_use]
    pub fn from_config(config: &RawConfig) -> Self {
        let mut vars = Self::new();
        for (k, v) in config.iter() {
            match v {
                Json::String(s) => {
                    vars.map.insert(k.clone(), Var::scalar_text(s.clone()));
                }
                Json::Array(a) => {
                    let raw = a
                        .iter()
                        .map(|e| match e {
                            Json::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                        .collect();
                    vars.map.insert(k.clone(), Var::vector_text(raw));
                }
                Json::Number(n) => {
                    vars.map.insert(k.clone(), Var::scalar_text(n.to_string()));
                }
                Json::Bool(b) => {
                    vars.map.insert(
                        k.clone(),
                        Var::scalar_text(if *b { "1" } else { "0" }.to_owned()),
                    );
                }
                _ => {}
            }
        }
        vars
    }

    /// The extruder used by scalar references to vector options and by
    /// `[legacy]` expansion of vectors.
    pub fn set_current_extruder(&mut self, idx: usize) {
        self.current_extruder = idx;
    }

    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    fn put(&mut self, key: &str, vector: bool, raw: Vec<String>, typed: Vec<Value>) {
        self.map.insert(key.to_owned(), Var { vector, raw, typed });
    }

    pub fn set_int(&mut self, key: &str, v: i64) {
        self.put(key, false, vec![v.to_string()], vec![Value::Int(v)]);
    }

    pub fn set_float(&mut self, key: &str, v: f64) {
        self.put(key, false, vec![g(v)], vec![Value::Float(v)]);
    }

    /// A bool prints as `1`/`0` in `[legacy]` expansion and `true`/`false` in `{}`.
    pub fn set_bool(&mut self, key: &str, v: bool) {
        self.put(key, false, vec![if v { "1" } else { "0" }.to_owned()], vec![Value::Bool(v)]);
    }

    pub fn set_str(&mut self, key: &str, v: &str) {
        self.put(key, false, vec![v.to_owned()], vec![Value::Str(v.to_owned())]);
    }

    pub fn set_ints(&mut self, key: &str, v: &[i64]) {
        self.put(
            key,
            true,
            v.iter().map(ToString::to_string).collect(),
            v.iter().map(|&i| Value::Int(i)).collect(),
        );
    }

    pub fn set_floats(&mut self, key: &str, v: &[f64]) {
        self.put(
            key,
            true,
            v.iter().map(|&f| g(f)).collect(),
            v.iter().map(|&f| Value::Float(f)).collect(),
        );
    }

    pub fn set_bools(&mut self, key: &str, v: &[bool]) {
        self.put(
            key,
            true,
            v.iter().map(|&b| if b { "1" } else { "0" }.to_owned()).collect(),
            v.iter().map(|&b| Value::Bool(b)).collect(),
        );
    }

    pub fn set_strs(&mut self, key: &str, v: &[&str]) {
        self.put(
            key,
            true,
            v.iter().map(|s| (*s).to_owned()).collect(),
            v.iter().map(|s| Value::Str((*s).to_owned())).collect(),
        );
    }

    /// Sets `key` only when it is not set yet (for defaults).
    pub fn default_str(&mut self, key: &str, v: &str) {
        if !self.contains(key) {
            self.set_str(key, v);
        }
    }

    fn get(&self, key: &str) -> Option<&Var> {
        self.map.get(key)
    }
}

fn g(v: f64) -> String {
    let mut s = String::new();
    format_g(v, &mut s);
    s
}

/// A parse or evaluation error, with the byte offset in the template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateError {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "template error at byte {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for TemplateError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Func {
    Min,
    Max,
    Int,
    Round,
    Floor,
    Ceil,
    Digits,
    ZDigits,
}

#[derive(Clone, Debug, PartialEq)]
enum Expr {
    Lit(Value),
    Var(String, usize),
    Index(String, Box<Expr>, usize),
    Neg(Box<Expr>, usize),
    Not(Box<Expr>, usize),
    Bin(BinOp, Box<Expr>, Box<Expr>, usize),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>, usize),
    Call(Func, Vec<Expr>, usize),
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Text(String),
    /// `[name]` or `[name_N]`.
    Legacy(String, usize),
    /// `[name[index_var]]`.
    Legacy2(String, String, usize),
    Expr(Expr),
    If(Vec<(Expr, Vec<Node>)>, Option<Vec<Node>>),
}

/// A parsed template.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Template {
    nodes: Vec<Node>,
}

/// Parses and renders `src` once.
///
/// # Errors
///
/// Syntax errors, unknown variables and type errors.
pub fn render(src: &str, vars: &Vars) -> Result<String, TemplateError> {
    Template::parse(src)?.render(vars)
}

impl Template {
    /// Parses a template.
    ///
    /// # Errors
    ///
    /// Syntax errors.
    pub fn parse(src: &str) -> Result<Self, TemplateError> {
        let mut p = Parser {
            s: src.as_bytes(),
            src,
            pos: 0,
        };
        let (nodes, end) = p.block()?;
        if let Some(kw) = end {
            return Err(p.err(&format!("{{{kw}}} without {{if}}")));
        }
        Ok(Template { nodes })
    }

    /// Renders the template into a new string.
    ///
    /// # Errors
    ///
    /// Unknown variables and type errors.
    pub fn render(&self, vars: &Vars) -> Result<String, TemplateError> {
        let mut out = String::new();
        self.render_into(vars, &mut out)?;
        Ok(out)
    }

    /// Renders the template, appending to `out`.
    ///
    /// # Errors
    ///
    /// Unknown variables and type errors.
    pub fn render_into(&self, vars: &Vars, out: &mut String) -> Result<(), TemplateError> {
        render_nodes(&self.nodes, vars, out)
    }
}

struct Parser<'a> {
    s: &'a [u8],
    src: &'a str,
    pos: usize,
}

const BRANCH_KEYWORDS: [&str; 3] = ["elsif", "else", "endif"];

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

impl Parser<'_> {
    fn err(&self, msg: &str) -> TemplateError {
        TemplateError {
            offset: self.pos,
            message: msg.to_owned(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_ascii_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect(&mut self, c: u8) -> Result<(), TemplateError> {
        self.skip_ws();
        if self.peek() == Some(c) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(&format!("expected '{}'", c as char)))
        }
    }

    /// The keyword `kw` at the cursor (after spaces), as a whole word.
    fn at_keyword(&self, kw: &str) -> bool {
        let mut p = self.pos;
        while p < self.s.len() && self.s[p].is_ascii_whitespace() {
            p += 1;
        }
        let end = p + kw.len();
        end <= self.s.len()
            && &self.s[p..end] == kw.as_bytes()
            && !self.s.get(end).copied().is_some_and(is_ident)
    }

    fn eat_keyword(&mut self, kw: &str) -> bool {
        if self.at_keyword(kw) {
            self.skip_ws();
            self.pos += kw.len();
            true
        } else {
            false
        }
    }

    fn ident(&mut self) -> Option<String> {
        self.skip_ws();
        let start = self.pos;
        if !self.peek().is_some_and(is_ident_start) {
            return None;
        }
        while self.peek().is_some_and(is_ident) {
            self.pos += 1;
        }
        Some(self.src[start..self.pos].to_owned())
    }

    /// Text and macros up to the end of input or a `{elsif}`/`{else}`/`{endif}`,
    /// which is consumed up to (not including) its closing brace for `elsif`,
    /// and including it for `else`/`endif`.
    fn block(&mut self) -> Result<(Vec<Node>, Option<&'static str>), TemplateError> {
        let mut nodes = Vec::new();
        loop {
            let start = self.pos;
            while let Some(c) = self.peek() {
                if c == b'[' || c == b'{' {
                    break;
                }
                self.pos += 1;
            }
            if self.pos > start {
                nodes.push(Node::Text(self.src[start..self.pos].to_owned()));
            }
            match self.peek() {
                None => return Ok((nodes, None)),
                Some(b'[') => {
                    let at = self.pos;
                    self.pos += 1;
                    let name = self
                        .ident()
                        .ok_or_else(|| self.err("expected a variable name after '['"))?;
                    if self.peek() == Some(b'[') {
                        self.pos += 1;
                        let idx = self
                            .ident()
                            .ok_or_else(|| self.err("expected an index variable"))?;
                        self.expect(b']')?;
                        self.expect(b']')?;
                        nodes.push(Node::Legacy2(name, idx, at));
                    } else {
                        self.expect(b']')?;
                        nodes.push(Node::Legacy(name, at));
                    }
                }
                Some(_) => {
                    // '{'
                    self.pos += 1;
                    for kw in BRANCH_KEYWORDS {
                        if self.at_keyword(kw) {
                            self.eat_keyword(kw);
                            if kw != "elsif" {
                                self.expect(b'}')?;
                            }
                            return Ok((nodes, Some(kw)));
                        }
                    }
                    if self.eat_keyword("if") {
                        nodes.push(self.if_chain()?);
                    } else {
                        let e = self.additive()?;
                        self.expect(b'}')?;
                        nodes.push(Node::Expr(e));
                    }
                }
            }
        }
    }

    fn if_chain(&mut self) -> Result<Node, TemplateError> {
        let mut branches = Vec::new();
        let mut cond = self.conditional()?;
        self.expect(b'}')?;
        loop {
            let (body, end) = self.block()?;
            branches.push((cond, body));
            match end {
                Some("elsif") => {
                    cond = self.conditional()?;
                    self.expect(b'}')?;
                }
                Some("else") => {
                    let (body, end) = self.block()?;
                    if end != Some("endif") {
                        return Err(self.err("{else} without {endif}"));
                    }
                    return Ok(Node::If(branches, Some(body)));
                }
                Some(_) => return Ok(Node::If(branches, None)),
                None => return Err(self.err("{if} without {endif}")),
            }
        }
    }

    fn conditional(&mut self) -> Result<Expr, TemplateError> {
        let at = self.pos;
        let c = self.logical_or()?;
        self.skip_ws();
        if self.peek() == Some(b'?') {
            self.pos += 1;
            let a = self.conditional()?;
            self.expect(b':')?;
            let b = self.conditional()?;
            return Ok(Expr::Ternary(Box::new(c), Box::new(a), Box::new(b), at));
        }
        Ok(c)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        self.skip_ws();
        if self.s[self.pos..].starts_with(op.as_bytes()) {
            self.pos += op.len();
            true
        } else {
            false
        }
    }

    fn logical_or(&mut self) -> Result<Expr, TemplateError> {
        let mut l = self.logical_and()?;
        loop {
            let at = self.pos;
            if self.eat_op("||") || self.eat_keyword("or") {
                let r = self.logical_and()?;
                l = Expr::Bin(BinOp::Or, Box::new(l), Box::new(r), at);
            } else {
                return Ok(l);
            }
        }
    }

    fn logical_and(&mut self) -> Result<Expr, TemplateError> {
        let mut l = self.equality()?;
        loop {
            let at = self.pos;
            if self.eat_op("&&") || self.eat_keyword("and") {
                let r = self.equality()?;
                l = Expr::Bin(BinOp::And, Box::new(l), Box::new(r), at);
            } else {
                return Ok(l);
            }
        }
    }

    fn equality(&mut self) -> Result<Expr, TemplateError> {
        let mut l = self.relational()?;
        loop {
            let at = self.pos;
            let op = if self.eat_op("==") {
                BinOp::Eq
            } else if self.eat_op("!=") || self.eat_op("<>") {
                BinOp::Ne
            } else if self.eat_op("=~") || self.eat_op("!~") {
                return Err(self.err("regular expressions are not supported"));
            } else {
                return Ok(l);
            };
            let r = self.relational()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r), at);
        }
    }

    fn relational(&mut self) -> Result<Expr, TemplateError> {
        let mut l = self.additive()?;
        loop {
            let at = self.pos;
            let op = if self.eat_op("<=") {
                BinOp::Le
            } else if self.eat_op(">=") {
                BinOp::Ge
            } else if self.peek_op("<") && !self.peek_op("<>") {
                self.pos += 1;
                BinOp::Lt
            } else if self.peek_op(">") {
                self.pos += 1;
                BinOp::Gt
            } else {
                return Ok(l);
            };
            let r = self.additive()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r), at);
        }
    }

    fn peek_op(&mut self, op: &str) -> bool {
        self.skip_ws();
        self.s[self.pos..].starts_with(op.as_bytes())
    }

    fn additive(&mut self) -> Result<Expr, TemplateError> {
        let mut l = self.multiplicative()?;
        loop {
            let at = self.pos;
            let op = if self.eat_op("+") {
                BinOp::Add
            } else if self.eat_op("-") {
                BinOp::Sub
            } else {
                return Ok(l);
            };
            let r = self.multiplicative()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r), at);
        }
    }

    fn multiplicative(&mut self) -> Result<Expr, TemplateError> {
        let mut l = self.unary()?;
        loop {
            let at = self.pos;
            let op = if self.eat_op("*") {
                BinOp::Mul
            } else if self.eat_op("/") {
                BinOp::Div
            } else if self.eat_op("%") {
                BinOp::Mod
            } else {
                return Ok(l);
            };
            let r = self.unary()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r), at);
        }
    }

    fn unary(&mut self) -> Result<Expr, TemplateError> {
        self.skip_ws();
        let at = self.pos;
        let Some(c) = self.peek() else {
            return Err(self.err("unexpected end of template"));
        };
        match c {
            b'(' => {
                self.pos += 1;
                let e = self.conditional()?;
                self.expect(b')')?;
                Ok(e)
            }
            b'-' => {
                self.pos += 1;
                Ok(Expr::Neg(Box::new(self.unary()?), at))
            }
            b'+' => {
                self.pos += 1;
                self.unary()
            }
            b'!' => {
                self.pos += 1;
                Ok(Expr::Not(Box::new(self.unary()?), at))
            }
            b'"' => self.string_lit(),
            b'0'..=b'9' | b'.' => self.number(),
            _ if is_ident_start(c) => {
                let name = self.ident().unwrap_or_default();
                if name == "not" {
                    return Ok(Expr::Not(Box::new(self.unary()?), at));
                }
                if name == "true" || name == "false" {
                    return Ok(Expr::Lit(Value::Bool(name == "true")));
                }
                let func = match name.as_str() {
                    "min" => Some(Func::Min),
                    "max" => Some(Func::Max),
                    "int" => Some(Func::Int),
                    "round" => Some(Func::Round),
                    "floor" => Some(Func::Floor),
                    "ceil" => Some(Func::Ceil),
                    "digits" => Some(Func::Digits),
                    "zdigits" => Some(Func::ZDigits),
                    "random" | "filament_change" => {
                        return Err(self.err(&format!("function {name}() is not supported")));
                    }
                    _ => None,
                };
                self.skip_ws();
                if let Some(f) = func
                    && self.peek() == Some(b'(')
                {
                    {
                        self.pos += 1;
                        let mut args = vec![self.conditional()?];
                        loop {
                            self.skip_ws();
                            match self.peek() {
                                Some(b',') => {
                                    self.pos += 1;
                                    args.push(self.conditional()?);
                                }
                                Some(b')') => {
                                    self.pos += 1;
                                    break;
                                }
                                _ => return Err(self.err("expected ',' or ')'")),
                            }
                        }
                        return Ok(Expr::Call(f, args, at));
                    }
                }
                if self.peek() == Some(b'[') {
                    self.pos += 1;
                    let idx = self.additive()?;
                    self.expect(b']')?;
                    Ok(Expr::Index(name, Box::new(idx), at))
                } else {
                    Ok(Expr::Var(name, at))
                }
            }
            _ => Err(self.err(&format!("unexpected '{}'", c as char))),
        }
    }

    fn string_lit(&mut self) -> Result<Expr, TemplateError> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return Err(self.err("unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(Expr::Lit(Value::Str(out)));
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let rest = &self.src[self.pos..];
                    let ch = rest.chars().next().ok_or_else(|| self.err("bad escape"))?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
                Some(_) => {
                    let rest = &self.src[self.pos..];
                    let ch = rest.chars().next().unwrap_or('\0');
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    /// A real needs a decimal point or an exponent (Spirit's strict real
    /// policy); anything else is an integer.
    fn number(&mut self) -> Result<Expr, TemplateError> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        let mut real = false;
        if self.peek() == Some(b'.') {
            real = true;
            self.pos += 1;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let save = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                real = true;
                while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    self.pos += 1;
                }
            } else {
                self.pos = save;
            }
        }
        let text = &self.src[start..self.pos];
        if real {
            text.parse::<f64>()
                .map(|f| Expr::Lit(Value::Float(f)))
                .map_err(|_| self.err("bad number"))
        } else {
            text.parse::<i64>()
                .map(|i| Expr::Lit(Value::Int(i)))
                .map_err(|_| self.err("bad number"))
        }
    }
}

fn err_at(offset: usize, message: impl Into<String>) -> TemplateError {
    TemplateError {
        offset,
        message: message.into(),
    }
}

fn render_nodes(nodes: &[Node], vars: &Vars, out: &mut String) -> Result<(), TemplateError> {
    for n in nodes {
        match n {
            Node::Text(t) => out.push_str(t),
            Node::Legacy(name, at) => legacy(vars, name, *at, out)?,
            Node::Legacy2(name, idx, at) => {
                let var = vars
                    .get(name)
                    .or_else(|| vars.get(name.trim_end_matches('_')))
                    .ok_or_else(|| err_at(*at, format!("variable {name:?} does not exist")))?;
                let iv = vars
                    .get(idx)
                    .ok_or_else(|| err_at(*at, format!("variable {idx:?} does not exist")))?;
                let i = match iv.typed.first() {
                    Some(Value::Int(i)) if *i >= 0 => *i as usize,
                    _ => return Err(err_at(*at, "indexing variable has to be a non-negative integer")),
                };
                if var.raw.is_empty() {
                    return Err(err_at(*at, "indexing an empty vector variable"));
                }
                out.push_str(&var.raw[if i >= var.raw.len() { 0 } else { i }]);
            }
            Node::Expr(e) => eval(e, vars)?.write_to(out),
            Node::If(branches, else_) => {
                let mut done = false;
                for (cond, body) in branches {
                    let at = expr_pos(cond);
                    if eval(cond, vars)?.truth().map_err(|m| err_at(at, m))? {
                        render_nodes(body, vars, out)?;
                        done = true;
                        break;
                    }
                }
                if !done && let Some(body) = else_ {
                    render_nodes(body, vars, out)?;
                }
            }
        }
    }
    Ok(())
}

fn legacy(vars: &Vars, name: &str, at: usize, out: &mut String) -> Result<(), TemplateError> {
    let (var, idx) = match vars.get(name) {
        Some(v) => (v, vars.current_extruder),
        None => {
            let split = name
                .rfind('_')
                .and_then(|i| Some((vars.get(&name[..i])?, name[i + 1..].parse::<usize>().ok()?)));
            match split {
                Some((v, i)) if v.vector => (v, i),
                _ => return Err(err_at(at, format!("variable {name:?} does not exist"))),
            }
        }
    };
    if var.raw.is_empty() {
        return Err(err_at(at, "indexing an empty vector variable"));
    }
    if var.vector {
        out.push_str(&var.raw[if idx >= var.raw.len() { 0 } else { idx }]);
    } else {
        out.push_str(&var.raw[0]);
    }
    Ok(())
}

fn expr_pos(e: &Expr) -> usize {
    match e {
        Expr::Lit(_) => 0,
        Expr::Var(_, p)
        | Expr::Index(_, _, p)
        | Expr::Neg(_, p)
        | Expr::Not(_, p)
        | Expr::Bin(_, _, _, p)
        | Expr::Ternary(_, _, _, p)
        | Expr::Call(_, _, p) => *p,
    }
}

fn eval(e: &Expr, vars: &Vars) -> Result<Value, TemplateError> {
    match e {
        Expr::Lit(v) => Ok(v.clone()),
        Expr::Var(name, at) => {
            let var = vars
                .get(name)
                .ok_or_else(|| err_at(*at, format!("variable {name:?} does not exist")))?;
            let i = if var.vector && var.typed.len() > 1 {
                vars.current_extruder.min(var.typed.len() - 1)
            } else {
                0
            };
            var.typed
                .get(i)
                .cloned()
                .ok_or_else(|| err_at(*at, format!("variable {name:?} is empty")))
        }
        Expr::Index(name, idx, at) => {
            let var = vars
                .get(name)
                .ok_or_else(|| err_at(*at, format!("variable {name:?} does not exist")))?;
            if !var.vector {
                return Err(err_at(*at, format!("{name:?} is a scalar, it cannot be indexed")));
            }
            if var.typed.is_empty() {
                return Err(err_at(*at, format!("indexing the empty vector {name:?}")));
            }
            let i = match eval(idx, vars)? {
                Value::Int(i) => i,
                other => {
                    return Err(err_at(
                        *at,
                        format!("index of {name:?} must be an integer, not a {}", other.type_name()),
                    ));
                }
            };
            let i = if i < 0 || i as usize >= var.typed.len() { 0 } else { i as usize };
            Ok(var.typed[i].clone())
        }
        Expr::Neg(x, at) => match eval(x, vars)? {
            Value::Int(i) => Ok(Value::Int(-i)),
            Value::Float(f) => Ok(Value::Float(-f)),
            _ => Err(err_at(*at, "cannot apply unary minus")),
        },
        Expr::Not(x, at) => {
            let v = eval(x, vars)?;
            Ok(Value::Bool(!v.truth().map_err(|m| err_at(*at, m))?))
        }
        Expr::Ternary(c, a, b, at) => {
            if eval(c, vars)?.truth().map_err(|m| err_at(*at, m))? {
                eval(a, vars)
            } else {
                eval(b, vars)
            }
        }
        Expr::Bin(op, l, r, at) => {
            let l = eval(l, vars)?;
            // && and || evaluate both sides in the C++ parser too; no short
            // circuit needed for correctness.
            let r = eval(r, vars)?;
            binary(*op, l, r).map_err(|m| err_at(*at, m))
        }
        Expr::Call(f, args, at) => call(*f, args, vars).map_err(|m| err_at(*at, m)),
    }
}

fn numeric_pair(op: &str, l: &Value, r: &Value) -> Result<(), String> {
    if l.as_f64().is_none() || r.as_f64().is_none() {
        return Err(format!(
            "cannot {op} a {} and a {}",
            l.type_name(),
            r.type_name()
        ));
    }
    Ok(())
}

fn binary(op: BinOp, l: Value, r: Value) -> Result<Value, String> {
    use BinOp as B;
    match op {
        B::Add => match (&l, &r) {
            (Value::Str(a), _) => Ok(Value::Str(format!("{a}{}", r.to_text()))),
            (_, Value::Str(b)) => Ok(Value::Str(format!("{}{b}", l.to_text()))),
            (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a.wrapping_add(*b))),
            _ => {
                numeric_pair("add", &l, &r)?;
                Ok(Value::Float(l.as_f64().unwrap_or(0.0) + r.as_f64().unwrap_or(0.0)))
            }
        },
        B::Sub | B::Mul | B::Div | B::Mod => {
            numeric_pair("compute with", &l, &r)?;
            if let (Value::Int(a), Value::Int(b)) = (&l, &r) {
                let (a, b) = (*a, *b);
                return match op {
                    B::Sub => Ok(Value::Int(a.wrapping_sub(b))),
                    B::Mul => Ok(Value::Int(a.wrapping_mul(b))),
                    _ if b == 0 => Err("division by zero".to_owned()),
                    B::Div => Ok(Value::Int(a.wrapping_div(b))),
                    _ => Ok(Value::Int(a.wrapping_rem(b))),
                };
            }
            let (a, b) = (l.as_f64().unwrap_or(0.0), r.as_f64().unwrap_or(0.0));
            match op {
                B::Sub => Ok(Value::Float(a - b)),
                B::Mul => Ok(Value::Float(a * b)),
                _ if b == 0.0 => Err("division by zero".to_owned()),
                B::Div => Ok(Value::Float(a / b)),
                _ => Ok(Value::Float(a % b)),
            }
        }
        B::Eq | B::Ne | B::Lt | B::Gt | B::Le | B::Ge => {
            let ord = compare(&l, &r)?;
            let v = match op {
                B::Eq => ord == std::cmp::Ordering::Equal,
                B::Ne => ord != std::cmp::Ordering::Equal,
                B::Lt => ord == std::cmp::Ordering::Less,
                B::Gt => ord == std::cmp::Ordering::Greater,
                B::Le => ord != std::cmp::Ordering::Greater,
                _ => ord != std::cmp::Ordering::Less,
            };
            Ok(Value::Bool(v))
        }
        B::And => Ok(Value::Bool(l.truth()? && r.truth()?)),
        B::Or => Ok(Value::Bool(l.truth()? || r.truth()?)),
    }
}

/// Numbers compare numerically (reals equal within 1e-8, as in C++), a string
/// against anything compares as text, bools as numbers 0/1.
fn compare(l: &Value, r: &Value) -> Result<std::cmp::Ordering, String> {
    use std::cmp::Ordering;
    let num = |v: &Value| match v {
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => v.as_f64(),
    };
    if matches!(l, Value::Str(_)) || matches!(r, Value::Str(_)) {
        return Ok(l.to_text().cmp(&r.to_text()));
    }
    match (l, r) {
        (Value::Int(a), Value::Int(b)) => Ok(a.cmp(b)),
        _ => {
            let (a, b) = (num(l).unwrap_or(0.0), num(r).unwrap_or(0.0));
            if (a - b).abs() < 1e-8 {
                Ok(Ordering::Equal)
            } else if a < b {
                Ok(Ordering::Less)
            } else {
                Ok(Ordering::Greater)
            }
        }
    }
}

fn call(f: Func, args: &[Expr], vars: &Vars) -> Result<Value, String> {
    let vals = args
        .iter()
        .map(|a| eval(a, vars).map_err(|e| e.message))
        .collect::<Result<Vec<_>, _>>()?;
    let want = |n: usize| -> Result<(), String> {
        if vals.len() == n {
            Ok(())
        } else {
            Err(format!("{f:?} takes {n} arguments"))
        }
    };
    let num = |v: &Value| v.as_f64().ok_or_else(|| format!("{f:?}: not a number"));
    match f {
        Func::Min | Func::Max => {
            want(2)?;
            if let (Value::Int(a), Value::Int(b)) = (&vals[0], &vals[1]) {
                return Ok(Value::Int(if f == Func::Min { *a.min(b) } else { *a.max(b) }));
            }
            let (a, b) = (num(&vals[0])?, num(&vals[1])?);
            Ok(Value::Float(if f == Func::Min { a.min(b) } else { a.max(b) }))
        }
        Func::Int | Func::Round | Func::Floor | Func::Ceil => {
            want(1)?;
            match &vals[0] {
                Value::Int(i) => Ok(Value::Int(*i)),
                Value::Float(x) => Ok(Value::Int(match f {
                    Func::Int => x.trunc(),
                    Func::Round => x.round(),
                    Func::Floor => x.floor(),
                    _ => x.ceil(),
                } as i64)),
                _ => Err(format!("{f:?}: not a number")),
            }
        }
        Func::Digits | Func::ZDigits => {
            if !(2..=3).contains(&vals.len()) {
                return Err("digits() takes 2 or 3 arguments".to_owned());
            }
            let width = match vals[1] {
                Value::Int(w) => w.clamp(0, 64) as usize,
                _ => return Err("digits: second parameter must be integer".to_owned()),
            };
            let zero = f == Func::ZDigits;
            let s = if let Some(d) = vals.get(2) {
                let decimals = match d {
                    Value::Int(d) => (*d).clamp(0, 64) as usize,
                    _ => return Err("digits: third parameter must be integer".to_owned()),
                };
                let x = num(&vals[0])?;
                if zero {
                    format!("{x:0width$.decimals$}")
                } else {
                    format!("{x:width$.decimals$}")
                }
            } else {
                let x = match &vals[0] {
                    Value::Int(i) => *i,
                    v => num(v)?.round() as i64,
                };
                if zero {
                    format!("{x:0width$}")
                } else {
                    format!("{x:width$}")
                }
            };
            Ok(Value::Str(s))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vars {
        let mut v = Vars::new();
        v.set_int("layer_num", 1);
        v.set_float("max_layer_z", 0.2);
        v.set_strs("filament_type", &["PLA", "PETG"]);
        v.set_floats("nozzle_diameter", &[0.4]);
        v.set_ints("nozzle_temperature", &[220, 240]);
        v.set_int("current_extruder", 0);
        v.set_int("next_extruder", 1);
        v.set_str("curr_bed_type", "Textured PEI Plate");
        v.set_bool("spiral_mode", false);
        v.set_str("print_sequence", "by layer");
        v.set_floats("flush_volumetric_speeds", &[21.0]);
        v
    }

    #[test]
    fn formats_like_cpp_ostream() {
        for (v, s) in [
            (0.6, "0.6"),
            (3.2, "3.2"),
            (523.843_284, "523.843"),
            (6.284_66, "6.28466"),
            (97.999_5, "97.9995"),
            (60.001, "60.001"),
            (1e6, "1e+06"),
            (123_456.7, "123457"),
            (0.000_12, "0.00012"),
            (0.000_012, "1.2e-05"),
            (-0.02, "-0.02"),
            (2.0, "2"),
        ] {
            let mut out = String::new();
            format_g(v, &mut out);
            assert_eq!(out, s, "{v}");
        }
    }

    #[test]
    fn arithmetic_keeps_cpp_types() {
        let v = vars();
        assert_eq!(render("{24/20}", &v).unwrap(), "1");
        assert_eq!(render("{24/20.0}", &v).unwrap(), "1.2");
        assert_eq!(render("{max_layer_z + 0.4}", &v).unwrap(), "0.6");
        assert_eq!(render("{layer_num+1}", &v).unwrap(), "2");
        assert_eq!(render("{-0.02}", &v).unwrap(), "-0.02");
        assert_eq!(render("{nozzle_temperature[next_extruder]-50}", &v).unwrap(), "190");
        assert_eq!(
            render("F{flush_volumetric_speeds[current_extruder]/2.4053*60}", &v).unwrap(),
            "F523.843"
        );
    }

    #[test]
    fn legacy_expansion() {
        let v = vars();
        assert_eq!(render("[layer_num]/[nozzle_diameter]", &v).unwrap(), "1/0.4");
        assert_eq!(render("[nozzle_temperature_1]", &v).unwrap(), "240");
        assert_eq!(render("[nozzle_temperature[next_extruder]]", &v).unwrap(), "240");
        assert!(render("[nope]", &v).is_err());
    }

    #[test]
    fn conditionals_nest_and_chain() {
        let v = vars();
        let t = "{if layer_num == 2}two{elsif(layer_num > 0)&&(layer_num<2)}one{else}other{endif}";
        assert_eq!(render(t, &v).unwrap(), "one");
        let t = "{if !spiral_mode && print_sequence != \"by object\"}A{if curr_bed_type==\"Textured PEI Plate\"}B{endif}C{endif}";
        assert_eq!(render(t, &v).unwrap(), "ABC");
        let t = "{if  (filament_type[0] == \"PLA\") && (nozzle_diameter != 0.2)}\nx\n{else}\ny\n{endif}\n";
        assert_eq!(render(t, &v).unwrap(), "\nx\n\n");
    }

    #[test]
    fn functions() {
        let v = vars();
        assert_eq!(render("{min(3, 2.5)}{max(1,2)}{int(2.9)}{round(2.5)}", &v).unwrap(), "2.5223");
        assert_eq!(render("{digits(3.14159, 6, 2)}|{zdigits(7, 3)}", &v).unwrap(), "  3.14|007");
    }

    #[test]
    fn errors_point_at_the_problem() {
        let v = vars();
        assert!(render("{if layer_num}x", &v).is_err());
        assert!(render("{endif}", &v).is_err());
        assert!(render("{missing + 1}", &v).is_err());
    }
}
