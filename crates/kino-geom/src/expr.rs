//! Safe recursive-descent math expression parser and evaluator.
//!
//! Ports `engine/expression.js` with constant folding, depth/step limits, seeded hash and value noise.

use std::collections::{HashMap, HashSet};

use crate::GeomError;
use crate::prng::{expr_seed_state, hash_f64, mix32, quintic_fade};

pub const MAX_SOURCE: usize = 4_000;
pub const MAX_DEPTH: usize = 64;
pub const MAX_INPUTS: usize = 32;
pub const MAX_STEPS: usize = 4_096;

const TO_UNIT: f64 = 1.0 / 4_294_967_296.0;

/// Standard timeline/layer expression variable names.
pub const STANDARD_EXPR_INPUTS: [&str; 8] = [
    "t", "frame", "fps", "duration", "width", "height", "index", "count",
];

/// Convenient typed context for standard kino timeline expressions.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ExprContext {
    pub t: f64,
    pub frame: f64,
    pub fps: f64,
    pub duration: f64,
    pub width: f64,
    pub height: f64,
    pub index: f64,
    pub count: f64,
}

impl ExprContext {
    pub const fn to_env(&self) -> [f64; 8] {
        [
            self.t,
            self.frame,
            self.fps,
            self.duration,
            self.width,
            self.height,
            self.index,
            self.count,
        ]
    }
}

fn lookup_constant(name: &str) -> Option<f64> {
    match name {
        "pi" => Some(std::f64::consts::PI),
        "tau" => Some(std::f64::consts::TAU),
        "e" => Some(std::f64::consts::E),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FuncId {
    Abs,
    Atan2,
    Ceil,
    Clamp,
    Cos,
    Exp,
    Floor,
    Fract,
    Hash,
    Length,
    Lerp,
    Log,
    Max,
    Min,
    Mix,
    Mod,
    Noise,
    Noise2d,
    Noise3d,
    Pow,
    Round,
    Sin,
    Smoothstep,
    Sqrt,
    Step,
    Tan,
}

fn lookup_function(name: &str) -> Option<(FuncId, usize, usize)> {
    Some(match name {
        "abs" => (FuncId::Abs, 1, 1),
        "atan2" => (FuncId::Atan2, 2, 2),
        "ceil" => (FuncId::Ceil, 1, 1),
        "clamp" => (FuncId::Clamp, 3, 3),
        "cos" => (FuncId::Cos, 1, 1),
        "exp" => (FuncId::Exp, 1, 1),
        "floor" => (FuncId::Floor, 1, 1),
        "fract" => (FuncId::Fract, 1, 1),
        "hash" => (FuncId::Hash, 1, 4),
        "length" => (FuncId::Length, 1, 4),
        "lerp" => (FuncId::Lerp, 3, 3),
        "log" => (FuncId::Log, 1, 1),
        "max" => (FuncId::Max, 2, 8),
        "min" => (FuncId::Min, 2, 8),
        "mix" => (FuncId::Mix, 3, 3),
        "mod" => (FuncId::Mod, 2, 2),
        "noise" => (FuncId::Noise, 1, 3),
        "noise2d" => (FuncId::Noise2d, 2, 2),
        "noise3d" => (FuncId::Noise3d, 3, 3),
        "pow" => (FuncId::Pow, 2, 2),
        "round" => (FuncId::Round, 1, 1),
        "sin" => (FuncId::Sin, 1, 1),
        "smoothstep" => (FuncId::Smoothstep, 3, 3),
        "sqrt" => (FuncId::Sqrt, 1, 1),
        "step" => (FuncId::Step, 2, 2),
        "tan" => (FuncId::Tan, 1, 1),
        _ => return None,
    })
}

fn is_valid_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

// --- Seeded lattice noise matching expression.js ---

#[inline]
fn lattice(state: u32, ix: i32, iy: i32, iz: i32) -> f64 {
    let mut h = state ^ (ix as u32).wrapping_mul(0x8da6_b343);
    h = mix32(h.wrapping_add((iy as u32).wrapping_mul(0xd816_3841)));
    h = mix32(h ^ (iz as u32).wrapping_mul(0xcb1a_b31f));
    (h as f64) * TO_UNIT
}

/// 2D seeded value noise in `[0.0, 1.0)` matching `expression.js` `noise2`.
pub fn expr_noise2(state: u32, x: f64, y: f64) -> f64 {
    let fx_f = x.floor();
    let fy_f = y.floor();
    let fx = fx_f as i64 as i32;
    let fy = fy_f as i64 as i32;
    let tx = quintic_fade(x - fx_f);
    let ty = quintic_fade(y - fy_f);
    let a = lattice(state, fx, fy, 0);
    let b = lattice(state, fx.wrapping_add(1), fy, 0);
    let c = lattice(state, fx, fy.wrapping_add(1), 0);
    let d = lattice(state, fx.wrapping_add(1), fy.wrapping_add(1), 0);
    let top = a + (b - a) * tx;
    top + (c + (d - c) * tx - top) * ty
}

/// 3D seeded value noise in `[0.0, 1.0)` matching `expression.js` `noise3`.
pub fn expr_noise3(state: u32, x: f64, y: f64, z: f64) -> f64 {
    let fx_f = x.floor();
    let fy_f = y.floor();
    let fz_f = z.floor();
    let fx = fx_f as i64 as i32;
    let fy = fy_f as i64 as i32;
    let fz = fz_f as i64 as i32;
    let tx = quintic_fade(x - fx_f);
    let ty = quintic_fade(y - fy_f);
    let tz = quintic_fade(z - fz_f);
    let plane = |iz: i32| -> f64 {
        let a = lattice(state, fx, fy, iz);
        let b = lattice(state, fx.wrapping_add(1), fy, iz);
        let c = lattice(state, fx, fy.wrapping_add(1), iz);
        let d = lattice(state, fx.wrapping_add(1), fy.wrapping_add(1), iz);
        let top = a + (b - a) * tx;
        top + (c + (d - c) * tx - top) * ty
    };
    let near = plane(fz);
    near + (plane(fz.wrapping_add(1)) - near) * tz
}

// --- Tokenizer ---

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Num(f64),
    Name(String),
    Op(&'static str),
    End,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    at: usize,
}

impl Token {
    fn describe(&self) -> String {
        match &self.kind {
            TokenKind::End => "the end".to_string(),
            TokenKind::Num(n) => format!("\"{n}\""),
            TokenKind::Name(s) => format!("\"{s}\""),
            TokenKind::Op(op) => format!("\"{op}\""),
        }
    }
}

fn err_at(msg: impl Into<String>, at: usize) -> GeomError {
    GeomError::InvalidExpression(format!("{} (at character {})", msg.into(), at + 1))
}

fn tokenize(source: &str) -> Result<Vec<Token>, GeomError> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0;

    const OPS: [&str; 15] = [
        "<=", ">=", "==", "!=", "<", ">", "+", "-", "*", "/", "^", "%", "(", ")", ",",
    ];

    while i < len {
        let ch = source[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        // Number: \d+(?:\.\d*)?(?:[eE][+-]?\d+)? | \.\d+(?:[eE][+-]?\d+)?
        if bytes[i].is_ascii_digit()
            || (bytes[i] == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit())
        {
            let start = i;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < len && bytes[i] == b'.' {
                i += 1;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                let exp_mark = i;
                i += 1;
                if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                }
                let digits_start = i;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i == digits_start {
                    i = exp_mark;
                }
            }
            if i < len && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
                let raw = &source[start..i];
                let next_ch = bytes[i] as char;
                return Err(err_at(
                    format!("a name cannot follow a number directly; write {raw} * {next_ch}"),
                    i,
                ));
            }
            let val: f64 = source[start..i]
                .parse()
                .map_err(|_| err_at("invalid number", start))?;
            tokens.push(Token {
                kind: TokenKind::Num(val),
                at: start,
            });
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Name(source[start..i].to_string()),
                at: start,
            });
            continue;
        }
        if matches!(ch, '"' | '\'' | '`') {
            return Err(err_at("strings are not allowed; use numbers and names", i));
        }
        if matches!(ch, '[' | ']' | '{' | '}') {
            return Err(err_at("brackets [ ] { } are not allowed; use ( )", i));
        }
        if ch == '.' {
            return Err(err_at("property access with . is not allowed", i));
        }
        if let Some(&op) = OPS.iter().find(|&&cand| source[i..].starts_with(cand)) {
            tokens.push(Token {
                kind: TokenKind::Op(op),
                at: i,
            });
            i += op.len();
            continue;
        }
        return Err(err_at(
            format!(
                "\"{ch}\" is not allowed; use numbers, names, + - * / ^ %, ( ), comparisons and commas"
            ),
            i,
        ));
    }
    tokens.push(Token {
        kind: TokenKind::End,
        at: len,
    });
    Ok(tokens)
}

// --- AST & Parser ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Debug, Clone)]
enum ExprNode {
    Num(f64),
    Var(usize),
    Neg(Box<ExprNode>),
    Bin {
        op: BinOp,
        a: Box<ExprNode>,
        b: Box<ExprNode>,
    },
    Call {
        func: FuncId,
        args: Vec<ExprNode>,
    },
}

struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    nodes: usize,
    input_index: &'a HashMap<String, usize>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek().kind, TokenKind::Op(v) if v == op)
    }

    fn expect_op(&mut self, op: &str) -> Result<(), GeomError> {
        if !self.is_op(op) {
            return Err(err_at(
                format!("expected \"{op}\" but found {}", self.peek().describe()),
                self.peek().at,
            ));
        }
        self.pos += 1;
        Ok(())
    }

    fn enter(&mut self) -> Result<(), GeomError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(err_at(
                format!("nested deeper than {MAX_DEPTH} levels"),
                self.peek().at,
            ));
        }
        Ok(())
    }

    fn count_node(&mut self, at: usize) -> Result<(), GeomError> {
        self.nodes += 1;
        if self.nodes > MAX_STEPS {
            return Err(err_at(
                format!("expression exceeds the {MAX_STEPS}-step complexity limit"),
                at,
            ));
        }
        Ok(())
    }

    fn parse_compare(&mut self) -> Result<ExprNode, GeomError> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Op("<") => BinOp::Lt,
                TokenKind::Op("<=") => BinOp::Le,
                TokenKind::Op(">") => BinOp::Gt,
                TokenKind::Op(">=") => BinOp::Ge,
                TokenKind::Op("==") => BinOp::Eq,
                TokenKind::Op("!=") => BinOp::Ne,
                _ => break,
            };
            let at = self.peek().at;
            self.pos += 1;
            self.count_node(at)?;
            let right = self.parse_additive()?;
            left = ExprNode::Bin {
                op,
                a: Box::new(left),
                b: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<ExprNode, GeomError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Op("+") => BinOp::Add,
                TokenKind::Op("-") => BinOp::Sub,
                _ => break,
            };
            let at = self.peek().at;
            self.pos += 1;
            self.count_node(at)?;
            let right = self.parse_multiplicative()?;
            left = ExprNode::Bin {
                op,
                a: Box::new(left),
                b: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<ExprNode, GeomError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Op("*") => BinOp::Mul,
                TokenKind::Op("/") => BinOp::Div,
                TokenKind::Op("%") => BinOp::Mod,
                _ => break,
            };
            let at = self.peek().at;
            self.pos += 1;
            self.count_node(at)?;
            let right = self.parse_unary()?;
            left = ExprNode::Bin {
                op,
                a: Box::new(left),
                b: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<ExprNode, GeomError> {
        self.enter()?;
        let res = if self.is_op("-") {
            let at = self.peek().at;
            self.pos += 1;
            self.count_node(at)?;
            Ok(ExprNode::Neg(Box::new(self.parse_unary()?)))
        } else if self.is_op("+") {
            self.pos += 1;
            self.parse_unary()
        } else {
            self.parse_power()
        };
        self.depth -= 1;
        res
    }

    fn parse_power(&mut self) -> Result<ExprNode, GeomError> {
        let base = self.parse_primary()?;
        if !self.is_op("^") {
            return Ok(base);
        }
        let at = self.peek().at;
        self.pos += 1;
        self.count_node(at)?;
        let exp = self.parse_unary()?;
        Ok(ExprNode::Bin {
            op: BinOp::Pow,
            a: Box::new(base),
            b: Box::new(exp),
        })
    }

    fn parse_primary(&mut self) -> Result<ExprNode, GeomError> {
        let token = self.peek().clone();
        match token.kind {
            TokenKind::Num(v) => {
                self.pos += 1;
                self.count_node(token.at)?;
                Ok(ExprNode::Num(v))
            }
            TokenKind::Op("(") => {
                self.pos += 1;
                self.enter()?;
                let inner = self.parse_compare();
                self.depth -= 1;
                let node = inner?;
                self.expect_op(")")?;
                Ok(node)
            }
            TokenKind::Name(name) => {
                self.pos += 1;
                if self.is_op("(") {
                    let Some((func, lo, hi)) = lookup_function(&name) else {
                        return Err(err_at(format!("\"{name}\" is not a function"), token.at));
                    };
                    self.pos += 1;
                    let mut args = Vec::new();
                    if !self.is_op(")") {
                        loop {
                            args.push(self.parse_compare()?);
                            if !self.is_op(",") {
                                break;
                            }
                            self.pos += 1;
                        }
                    }
                    self.expect_op(")")?;
                    if args.len() < lo || args.len() > hi {
                        let want = if lo == hi {
                            format!("{lo}")
                        } else {
                            format!("{lo} to {hi}")
                        };
                        return Err(err_at(
                            format!("{name} takes {want} values, got {}", args.len()),
                            token.at,
                        ));
                    }
                    self.count_node(token.at)?;
                    return Ok(ExprNode::Call { func, args });
                }
                if let Some(&idx) = self.input_index.get(&name) {
                    self.count_node(token.at)?;
                    return Ok(ExprNode::Var(idx));
                }
                if let Some(c) = lookup_constant(&name) {
                    self.count_node(token.at)?;
                    return Ok(ExprNode::Num(c));
                }
                if lookup_function(&name).is_some() {
                    return Err(err_at(
                        format!("{name} is a function; call it as {name}( )"),
                        token.at,
                    ));
                }
                Err(err_at(format!("unknown name \"{name}\""), token.at))
            }
            _ => Err(err_at(
                format!(
                    "expected a number, name or ( but found {}",
                    token.describe()
                ),
                token.at,
            )),
        }
    }
}

fn eval_bin(op: BinOp, a: f64, b: f64) -> f64 {
    match op {
        BinOp::Add => a + b,
        BinOp::Sub => a - b,
        BinOp::Mul => a * b,
        BinOp::Div => a / b,
        BinOp::Mod => a - b * (a / b).floor(),
        BinOp::Pow => a.powf(b),
        BinOp::Lt => {
            if a < b {
                1.0
            } else {
                0.0
            }
        }
        BinOp::Le => {
            if a <= b {
                1.0
            } else {
                0.0
            }
        }
        BinOp::Gt => {
            if a > b {
                1.0
            } else {
                0.0
            }
        }
        BinOp::Ge => {
            if a >= b {
                1.0
            } else {
                0.0
            }
        }
        BinOp::Eq => {
            if a == b {
                1.0
            } else {
                0.0
            }
        }
        BinOp::Ne => {
            if a != b {
                1.0
            } else {
                0.0
            }
        }
    }
}

fn eval_func(func: FuncId, args: &[f64], seed_state: u32) -> f64 {
    match func {
        FuncId::Abs => args[0].abs(),
        FuncId::Atan2 => args[0].atan2(args[1]),
        FuncId::Ceil => args[0].ceil(),
        FuncId::Clamp => args[0].max(args[1]).min(args[2]),
        FuncId::Cos => args[0].cos(),
        FuncId::Exp => args[0].exp(),
        FuncId::Floor => args[0].floor(),
        FuncId::Fract => args[0] - args[0].floor(),
        FuncId::Hash => {
            let mut h = seed_state;
            for &x in args {
                h = hash_f64(h, x);
            }
            (h as f64) * TO_UNIT
        }
        FuncId::Length => args.iter().map(|x| x * x).sum::<f64>().sqrt(),
        FuncId::Lerp | FuncId::Mix => args[0] + (args[1] - args[0]) * args[2],
        FuncId::Log => args[0].ln(),
        FuncId::Max => {
            let mut m = args[0];
            for &x in &args[1..] {
                if x.is_nan() || x > m {
                    m = x;
                }
            }
            m
        }
        FuncId::Min => {
            let mut m = args[0];
            for &x in &args[1..] {
                if x.is_nan() || x < m {
                    m = x;
                }
            }
            m
        }
        FuncId::Mod => args[0] - args[1] * (args[0] / args[1]).floor(),
        FuncId::Noise => match args.len() {
            1 => expr_noise2(seed_state, args[0], 0.0),
            2 => expr_noise2(seed_state, args[0], args[1]),
            _ => expr_noise3(seed_state, args[0], args[1], args[2]),
        },
        FuncId::Noise2d => expr_noise2(seed_state, args[0], args[1]),
        FuncId::Noise3d => expr_noise3(seed_state, args[0], args[1], args[2]),
        FuncId::Pow => args[0].powf(args[1]),
        FuncId::Round => (args[0] + 0.5).floor(),
        FuncId::Sin => args[0].sin(),
        FuncId::Smoothstep => {
            let (e0, e1, x) = (args[0], args[1], args[2]);
            if e0 == e1 {
                if x < e0 { 0.0 } else { 1.0 }
            } else {
                let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            }
        }
        FuncId::Sqrt => args[0].sqrt(),
        FuncId::Step => {
            if args[1] < args[0] {
                0.0
            } else {
                1.0
            }
        }
        FuncId::Tan => args[0].tan(),
    }
}

fn fold_constants(node: ExprNode, seed_state: u32) -> ExprNode {
    match node {
        ExprNode::Num(v) => ExprNode::Num(v),
        ExprNode::Var(i) => ExprNode::Var(i),
        ExprNode::Neg(a) => match fold_constants(*a, seed_state) {
            ExprNode::Num(v) => ExprNode::Num(-v),
            other => ExprNode::Neg(Box::new(other)),
        },
        ExprNode::Bin { op, a, b } => {
            let fa = fold_constants(*a, seed_state);
            let fb = fold_constants(*b, seed_state);
            match (fa, fb) {
                (ExprNode::Num(va), ExprNode::Num(vb)) => ExprNode::Num(eval_bin(op, va, vb)),
                (fa, fb) => ExprNode::Bin {
                    op,
                    a: Box::new(fa),
                    b: Box::new(fb),
                },
            }
        }
        ExprNode::Call { func, args } => {
            let folded: Vec<ExprNode> = args
                .into_iter()
                .map(|arg| fold_constants(arg, seed_state))
                .collect();
            if folded.iter().all(|n| matches!(n, ExprNode::Num(_))) {
                let vals: Vec<f64> = folded
                    .iter()
                    .map(|n| match n {
                        ExprNode::Num(v) => *v,
                        _ => 0.0,
                    })
                    .collect();
                ExprNode::Num(eval_func(func, &vals, seed_state))
            } else {
                ExprNode::Call { func, args: folded }
            }
        }
    }
}

fn collect_used_vars(node: &ExprNode, used: &mut HashSet<usize>) {
    match node {
        ExprNode::Num(_) => {}
        ExprNode::Var(i) => {
            used.insert(*i);
        }
        ExprNode::Neg(a) => collect_used_vars(a, used),
        ExprNode::Bin { a, b, .. } => {
            collect_used_vars(a, used);
            collect_used_vars(b, used);
        }
        ExprNode::Call { args, .. } => {
            for arg in args {
                collect_used_vars(arg, used);
            }
        }
    }
}

fn eval_node(node: &ExprNode, env: &[f64], seed_state: u32, steps: &mut usize) -> f64 {
    *steps += 1;
    if *steps > MAX_STEPS {
        return f64::NAN;
    }
    match node {
        ExprNode::Num(v) => *v,
        ExprNode::Var(i) => env.get(*i).copied().unwrap_or(0.0),
        ExprNode::Neg(a) => -eval_node(a, env, seed_state, steps),
        ExprNode::Bin { op, a, b } => {
            let va = eval_node(a, env, seed_state, steps);
            let vb = eval_node(b, env, seed_state, steps);
            eval_bin(*op, va, vb)
        }
        ExprNode::Call { func, args } => {
            let mut vals = [0.0_f64; 8];
            let count = args.len().min(8);
            for (slot, arg) in vals.iter_mut().take(count).zip(args.iter()) {
                *slot = eval_node(arg, env, seed_state, steps);
            }
            eval_func(*func, &vals[..count], seed_state)
        }
    }
}

/// A compiled, constant-folded safe math expression.
#[derive(Debug, Clone)]
pub struct CompiledExpression {
    source: String,
    inputs: Vec<String>,
    used: Vec<String>,
    constant: bool,
    seed_state: u32,
    root: ExprNode,
}

impl CompiledExpression {
    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn inputs(&self) -> &[String] {
        &self.inputs
    }

    pub fn used(&self) -> &[String] {
        &self.used
    }

    pub fn is_constant(&self) -> bool {
        self.constant
    }

    /// Evaluates using positional values in `inputs()` order. Non-finite results return `0.0`.
    pub fn run(&self, env: &[f64]) -> f64 {
        let mut steps = 0;
        let value = eval_node(&self.root, env, self.seed_state, &mut steps);
        if value.is_finite() { value } else { 0.0 }
    }

    /// Evaluates using named values; missing or non-finite inputs default to `0.0`.
    pub fn evaluate(&self, values: &HashMap<&str, f64>) -> f64 {
        let mut env = [0.0_f64; MAX_INPUTS];
        for (i, name) in self.inputs.iter().enumerate() {
            let v = values.get(name.as_str()).copied().unwrap_or(0.0);
            env[i] = if v.is_finite() { v } else { 0.0 };
        }
        self.run(&env[..self.inputs.len()])
    }

    /// Evaluates using `ExprContext` (for expressions compiled with `STANDARD_EXPR_INPUTS`).
    pub fn evaluate_context(&self, ctx: &ExprContext) -> f64 {
        let mut map = HashMap::with_capacity(8);
        map.insert("t", ctx.t);
        map.insert("frame", ctx.frame);
        map.insert("fps", ctx.fps);
        map.insert("duration", ctx.duration);
        map.insert("width", ctx.width);
        map.insert("height", ctx.height);
        map.insert("index", ctx.index);
        map.insert("count", ctx.count);
        self.evaluate(&map)
    }
}

/// Compiles a safe math expression with the given allowed `inputs` and noise/hash `seed`,
/// matching `engine/expression.js` `compileExpression`.
pub fn compile_expression(
    source: &str,
    inputs: &[&str],
    seed: f64,
) -> Result<CompiledExpression, GeomError> {
    if source.len() > MAX_SOURCE {
        return Err(GeomError::InvalidExpression(format!(
            "the expression is longer than {MAX_SOURCE} characters"
        )));
    }
    if inputs.len() > MAX_INPUTS {
        return Err(GeomError::InvalidExpression(format!(
            "inputs must be a list of at most {MAX_INPUTS} names"
        )));
    }
    let mut input_index = HashMap::with_capacity(inputs.len());
    let mut names = Vec::with_capacity(inputs.len());
    for (index, &name) in inputs.iter().enumerate() {
        if !is_valid_ident(name) {
            return Err(GeomError::InvalidExpression(format!(
                "input name \"{name}\" must be letters, digits or _"
            )));
        }
        if lookup_function(name).is_some() || lookup_constant(name).is_some() {
            return Err(GeomError::InvalidExpression(format!(
                "input name \"{name}\" is taken by a function or constant"
            )));
        }
        if input_index.insert(name.to_string(), index).is_some() {
            return Err(GeomError::InvalidExpression(format!(
                "input name \"{name}\" is listed twice"
            )));
        }
        names.push(name.to_string());
    }

    let tokens = tokenize(source)?;
    if matches!(tokens[0].kind, TokenKind::End) {
        return Err(GeomError::InvalidExpression(
            "the expression is empty".to_string(),
        ));
    }

    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        nodes: 0,
        input_index: &input_index,
    };
    let tree = parser.parse_compare()?;
    if !matches!(parser.peek().kind, TokenKind::End) {
        return Err(err_at(
            format!(
                "unexpected {}; expected an operator",
                parser.peek().describe()
            ),
            parser.peek().at,
        ));
    }

    let mut used_indices = HashSet::new();
    collect_used_vars(&tree, &mut used_indices);
    let used: Vec<String> = names
        .iter()
        .enumerate()
        .filter(|(i, _)| used_indices.contains(i))
        .map(|(_, n)| n.clone())
        .collect();

    let seed_state = expr_seed_state(seed);
    let folded = fold_constants(tree, seed_state);
    let constant = matches!(folded, ExprNode::Num(_));

    Ok(CompiledExpression {
        source: source.to_string(),
        inputs: names,
        used,
        constant,
        seed_state,
        root: folded,
    })
}

/// Compiles an expression using `STANDARD_EXPR_INPUTS` (`t, frame, fps, duration, width, height, index, count`).
pub fn compile_standard_expression(
    source: &str,
    seed: f64,
) -> Result<CompiledExpression, GeomError> {
    compile_expression(source, &STANDARD_EXPR_INPUTS, seed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_power_unary_and_floored_mod() {
        let e1 = compile_expression("-2^2", &[], 0.0).unwrap();
        assert!(e1.is_constant());
        assert_eq!(e1.run(&[]), -4.0);

        let e2 = compile_expression("2^3^2", &[], 0.0).unwrap();
        assert_eq!(e2.run(&[]), 512.0);

        let e3 = compile_expression("-1 % 3", &[], 0.0).unwrap();
        assert_eq!(e3.run(&[]), 2.0);

        let e4 = compile_expression("mod(-1, 3)", &[], 0.0).unwrap();
        assert_eq!(e4.run(&[]), 2.0);
    }

    #[test]
    fn standard_variables_constants_and_functions() {
        let expr = compile_standard_expression(
            "lerp(0, width, smoothstep(0, duration, t)) + sin(pi / 2) + (e > 2.7)",
            42.0,
        )
        .unwrap();
        assert!(!expr.is_constant());
        assert_eq!(expr.used(), &["t", "duration", "width"]);
        let ctx = ExprContext {
            t: 1.0,
            duration: 2.0,
            width: 100.0,
            ..Default::default()
        };
        assert!((expr.evaluate_context(&ctx) - 52.0).abs() < 1e-6);
    }

    #[test]
    fn noise_and_hash_are_deterministic_and_zero_normalized() {
        let h_pos = compile_expression("hash(0)", &[], 5.0).unwrap().run(&[]);
        let h_neg = compile_expression("hash(-0)", &[], 5.0).unwrap().run(&[]);
        assert_eq!(h_pos, h_neg);

        let n2 = compile_expression("noise(1.25, 2.5)", &[], 7.0)
            .unwrap()
            .run(&[]);
        let n2d = compile_expression("noise2d(1.25, 2.5)", &[], 7.0)
            .unwrap()
            .run(&[]);
        assert_eq!(n2, n2d);
        assert!((0.0..1.0).contains(&n2));

        let n3 = compile_expression("noise(1.25, 2.5, 3.75)", &[], 7.0)
            .unwrap()
            .run(&[]);
        let n3d = compile_expression("noise3d(1.25, 2.5, 3.75)", &[], 7.0)
            .unwrap()
            .run(&[]);
        assert_eq!(n3, n3d);
        assert!((0.0..1.0).contains(&n3));
    }

    #[test]
    fn rejects_unsafe_syntax_and_deep_nesting() {
        assert!(compile_expression("a.b", &["a"], 0.0).is_err());
        assert!(compile_expression("\"hi\"", &[], 0.0).is_err());
        assert!(compile_expression("a[0]", &["a"], 0.0).is_err());
        let deep = format!("{}1{}", "(".repeat(70), ")".repeat(70));
        assert!(compile_expression(&deep, &[], 0.0).is_err());
    }

    #[test]
    fn js_parity_noise3_and_hash() {
        let expr = compile_expression(
            "noise(u * 3.5, v * 2.5, t) + hash(u, -0, v)",
            &["u", "v", "t"],
            13.0,
        )
        .unwrap();
        let mut vals = HashMap::new();
        vals.insert("u", 1.25);
        vals.insert("v", -0.75);
        vals.insert("t", 0.5);
        assert!((expr.evaluate(&vals) - 0.9304672617298646).abs() < 1e-12);
    }
}
