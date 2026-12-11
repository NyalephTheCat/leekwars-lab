//! Tunable constants: discovery from `@tune` annotations and substitution into new bundles.
//!
//! # Grammar
//!
//! A tunable constant is a **top-level** `global` or `var` declaration of a single variable,
//! or a **static field** of a top-level class, initialised with a number literal, followed
//! **on the same line** by a line comment whose text starts with `@tune`:
//!
//! ```text
//! declaration := ("global" | "var") [type] NAME "=" ["-"] NUMBER [";"]   (one item on the line)
//!              | [access] "static" ["final"] [type] NAME "=" ["-"] NUMBER [";"]   (in a class)
//! annotation  := "//" "@tune" MIN MAX { OPTION }
//! OPTION      := "int" | "real" | "log" | "step=" NUMBER
//! ```
//!
//! A static field's parameter is named `Class.FIELD` (the way the AI reads it), a global's by
//! its own name. An instance field cannot be tuned (each object would carry its own value).
//!
//! - `MIN MAX`: the range searched (inclusive, `MIN < MAX`); the current value may lie outside
//!   it (the search then starts from the nearest bound).
//! - The kind is **integer** when the literal and both bounds are written as integers (and the
//!   step, if any, is a whole number), else **real**; `int` / `real` force it.
//! - `step=S`: values are multiples of `S` from `MIN` (`MIN + k·S`); reals are written with as
//!   many decimals as `S` has (default 4).
//! - `log`: searched on a logarithmic scale (`MIN > 0`), for weights whose order of magnitude
//!   is unknown.
//!
//! Anything else in the comment is an error, and so is a `@tune` comment that follows no such
//! declaration: a typo never silently drops a parameter. Comments that merely mention `@tune`
//! (not as their first word) are ignored. Names must be unique across the AI's files.
//!
//! # Substitution
//!
//! [`Tunables::apply`] rewrites only the literal's bytes (its span in the syntax tree, the sign
//! included) and keeps every other byte of every file, so a candidate is a new
//! content-addressed bundle that differs from the original by its literals alone. A value
//! equal to the original one keeps the original text: the original point gives back the
//! original bundle.

use std::collections::BTreeMap;

use lab_ledger::AiBundle;
use leekscript_syntax::ast::{CommentKind, Expr, ExprKind, MemberKind, Stmt, StmtKind, UnaryOp};
use leekscript_syntax::{ParseOptions, Version};
use serde::{Deserialize, Serialize};

use crate::Error;

/// Integer or real.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Written as an integer literal.
    Integer,
    /// Written as a real literal (always with a decimal point).
    Real,
}

/// How the range maps to the search space `[0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scale {
    /// `u = (v − min) / (max − min)`.
    Linear,
    /// `u = ln(v / min) / ln(max / min)`.
    Log,
}

/// A tunable constant of an AI.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Param {
    /// Variable name (`Class.FIELD` for a static field).
    pub name: String,
    /// File of the bundle.
    pub file: String,
    /// 1-based line.
    pub line: u32,
    /// Byte range of the literal (sign included) in the file.
    pub span: (u32, u32),
    /// The literal as written.
    pub text: String,
    /// Its value.
    pub initial: f64,
    /// Integer or real.
    pub kind: Kind,
    /// Lower bound.
    pub min: f64,
    /// Upper bound.
    pub max: f64,
    /// Grid step, if any.
    pub step: Option<f64>,
    /// Decimals written for a real.
    pub decimals: u32,
    /// Search scale.
    pub scale: Scale,
}

impl Param {
    /// The nearest admissible value: clamped to the range, on the step grid, whole for an
    /// integer.
    pub fn quantize(&self, v: f64) -> f64 {
        let mut v = if v.is_finite() { v } else { self.min };
        v = v.clamp(self.min, self.max);
        if let Some(step) = self.step {
            let k = ((v - self.min) / step).round();
            v = self.min + k * step;
            if v > self.max + 1e-9 {
                v -= step;
            }
        }
        if self.kind == Kind::Integer {
            v = v.round();
        } else {
            let p = 10f64.powi(self.decimals as i32);
            v = (v * p).round() / p;
        }
        v.clamp(self.min, self.max)
    }

    /// The point of value `v` in `[0, 1]` (clamped).
    pub fn normalize(&self, v: f64) -> f64 {
        let u = match self.scale {
            Scale::Linear => (v - self.min) / (self.max - self.min),
            Scale::Log => (v.max(self.min) / self.min).ln() / (self.max / self.min).ln(),
        };
        if u.is_finite() {
            u.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The value at point `u` of `[0, 1]`, quantized.
    pub fn denormalize(&self, u: f64) -> f64 {
        let u = u.clamp(0.0, 1.0);
        let v = match self.scale {
            Scale::Linear => self.min + u * (self.max - self.min),
            Scale::Log => self.min * (self.max / self.min).powf(u),
        };
        self.quantize(v)
    }

    /// The literal written for value `v` (the original text when `v` is the original value).
    pub fn format(&self, v: f64) -> String {
        if v == self.initial {
            return self.text.clone();
        }
        match self.kind {
            Kind::Integer => format!("{}", v.round() as i64),
            Kind::Real => {
                let mut s = format!("{:.*}", self.decimals.max(1) as usize, v);
                while s.ends_with('0') && !s.ends_with(".0") {
                    s.pop();
                }
                if s == "-0.0" {
                    s = "0.0".into();
                }
                s
            }
        }
    }
}

/// The tunable constants of a bundle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tunables {
    /// In (file, position) order.
    pub params: Vec<Param>,
}

/// Leading `@tune` of a line comment: the rest of its text.
fn tune_text(comment: &str) -> Option<&str> {
    let body = comment.strip_prefix("//")?.trim_start();
    let rest = body.strip_prefix("@tune")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some(rest)
}

fn is_integer_text(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn decimals_of(s: &str) -> u32 {
    s.split_once('.').map_or(0, |(_, d)| {
        d.bytes().take_while(u8::is_ascii_digit).count() as u32
    })
}

/// A number literal initialiser: (value, is an integer literal).
fn literal(init: &Expr) -> Option<(f64, bool)> {
    let (lit, negate) = match &init.kind {
        ExprKind::Number(n) => (n, false),
        ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } => match &operand.kind {
            ExprKind::Number(n) => (n, true),
            _ => return None,
        },
        _ => return None,
    };
    use leekscript_syntax::ast::NumberValue;
    let (v, int) = match &lit.value {
        NumberValue::Integer(i) => (*i as f64, true),
        NumberValue::Real(r) => (*r, false),
        NumberValue::BigInteger(_) => return None,
    };
    if lit.raw == "∞" || lit.raw == "π" {
        return None;
    }
    Some((if negate { -v } else { v }, int))
}

struct Line {
    starts: Vec<usize>,
}

impl Line {
    fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Line { starts }
    }

    /// 1-based line of a byte offset.
    fn of(&self, offset: usize) -> u32 {
        self.starts.partition_point(|&s| s <= offset) as u32
    }
}

/// A declaration with an initialiser a `@tune` comment can follow.
struct Decl<'a> {
    /// The parameter's name: the variable's, or `Class.FIELD`.
    name: String,
    init: &'a Expr,
    /// An instance field (reported: only static fields can be tuned).
    instance: bool,
}

/// The initialised declarations of a top-level statement: its global or `var` items, or its
/// class's fields.
fn declarations(stmt: &Stmt) -> Vec<Decl<'_>> {
    let items = match &stmt.kind {
        StmtKind::Global(g) => &g.items,
        StmtKind::Var(v) => &v.items,
        StmtKind::Class(class) => {
            return class
                .members
                .iter()
                .filter_map(|m| match &m.kind {
                    MemberKind::Field {
                        name,
                        init: Some(init),
                        ..
                    } => Some(Decl {
                        name: format!("{}.{}", class.name.name, name.name),
                        init,
                        instance: m.static_span.is_none(),
                    }),
                    _ => None,
                })
                .collect();
        }
        _ => return Vec::new(),
    };
    items
        .iter()
        .filter_map(|item| {
            item.init.as_ref().map(|init| Decl {
                name: item.name.name.clone(),
                init,
                instance: false,
            })
        })
        .collect()
}

/// What a `@tune` comment says.
struct Annotation {
    kind: Kind,
    min: f64,
    max: f64,
    step: Option<f64>,
    decimals: u32,
    scale: Scale,
}

fn parse_annotation(rest: &str, is_int_literal: bool, at: &str) -> Result<Annotation, Error> {
    let bad = |why: String| Error::Annotation(format!("{at}: {why}"));
    let mut words = rest.split_whitespace();
    let (Some(min_s), Some(max_s)) = (words.next(), words.next()) else {
        return Err(bad(
            "expected `@tune MIN MAX [int|real] [log] [step=S]`".into()
        ));
    };
    let num = |s: &str| {
        s.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| bad(format!("`{s}` is not a number")))
    };
    let (min, max) = (num(min_s)?, num(max_s)?);
    if min >= max {
        return Err(bad(format!("empty range {min_s}..{max_s}")));
    }
    let mut forced = None;
    let mut scale = Scale::Linear;
    let mut step = None;
    let mut step_text = None;
    for w in words {
        match w {
            "int" | "integer" => forced = Some(Kind::Integer),
            "real" => forced = Some(Kind::Real),
            "log" => scale = Scale::Log,
            _ => match w.strip_prefix("step=") {
                Some(s) => {
                    let v = num(s)?;
                    if v <= 0.0 {
                        return Err(bad(format!("step {s} is not positive")));
                    }
                    step = Some(v);
                    step_text = Some(s);
                }
                None => return Err(bad(format!("unknown option `{w}`"))),
            },
        }
    }
    if scale == Scale::Log && min <= 0.0 {
        return Err(bad("a log scale needs MIN > 0".into()));
    }
    let whole_step = step.is_none_or(|s: f64| s.fract() == 0.0);
    let kind = forced.unwrap_or(
        if is_int_literal && is_integer_text(min_s) && is_integer_text(max_s) && whole_step {
            Kind::Integer
        } else {
            Kind::Real
        },
    );
    let decimals = step_text.map_or(4, decimals_of);
    Ok(Annotation {
        kind,
        min,
        max,
        step,
        decimals,
        scale,
    })
}

impl Tunables {
    /// Finds every `@tune` constant of a bundle (files containing `@tune` only). Fails on a
    /// malformed or unattached annotation and on duplicate names.
    pub fn discover(bundle: &AiBundle) -> Result<Self, Error> {
        let version = Version::from_number(u32::from(bundle.version)).unwrap_or(Version::V4);
        let mut params: Vec<Param> = Vec::new();
        for (file, text) in &bundle.files {
            if !text.contains("@tune") {
                continue;
            }
            let parsed = leekscript_syntax::parse(text, &ParseOptions::new(version));
            let lines = Line::new(text);
            // Tunable declarations by the line their initialiser ends on.
            let mut by_line: BTreeMap<u32, Vec<Decl<'_>>> = BTreeMap::new();
            for stmt in &parsed.program.statements {
                for decl in declarations(stmt) {
                    by_line
                        .entry(lines.of(decl.init.span.end as usize))
                        .or_default()
                        .push(decl);
                }
            }
            for c in &parsed.program.comments {
                if c.kind != CommentKind::Line {
                    continue;
                }
                let ctext = &text[c.span.range()];
                let Some(rest) = tune_text(ctext) else {
                    continue;
                };
                let line = lines.of(c.span.start as usize);
                let at = format!("{file}:{line}");
                let decls: Vec<&Decl<'_>> = by_line
                    .get(&line)
                    .into_iter()
                    .flatten()
                    .filter(|d| d.init.span.end <= c.span.start)
                    .collect();
                let decl = match decls[..] {
                    [decl] => decl,
                    [] => {
                        return Err(Error::Annotation(format!(
                            "{at}: `@tune` must follow a top-level `global` or `var` \
                             declaration, or a static class field, on the same line"
                        )));
                    }
                    _ => {
                        return Err(Error::Annotation(format!(
                            "{at}: several variables declared on a `@tune` line"
                        )));
                    }
                };
                if decl.instance {
                    return Err(Error::Annotation(format!(
                        "{at}: `{}` is an instance field: only static fields can be tuned",
                        decl.name
                    )));
                }
                let Some((initial, is_int)) = literal(decl.init) else {
                    return Err(Error::Annotation(format!(
                        "{at}: `{}` is not initialised with a number literal",
                        decl.name
                    )));
                };
                let Annotation {
                    kind,
                    min,
                    max,
                    step,
                    decimals,
                    scale,
                } = parse_annotation(rest, is_int, &at)?;
                let span = decl.init.span;
                if let Some(other) = params.iter().find(|p| p.name == decl.name) {
                    return Err(Error::Annotation(format!(
                        "{at}: `{}` is already tuned at {}:{}",
                        decl.name, other.file, other.line
                    )));
                }
                params.push(Param {
                    name: decl.name.clone(),
                    file: file.clone(),
                    line,
                    span: (span.start, span.end),
                    text: text[span.range()].to_owned(),
                    initial,
                    kind,
                    min,
                    max,
                    step,
                    decimals,
                    scale,
                });
            }
        }
        Ok(Tunables { params })
    }

    /// Keeps the parameters named in `names` (in the bundle's order); an unknown name fails.
    pub fn select(self, names: &[String]) -> Result<Self, Error> {
        if names.is_empty() {
            return Ok(self);
        }
        for n in names {
            if !self.params.iter().any(|p| &p.name == n) {
                return Err(Error::Annotation(format!(
                    "no `@tune` parameter `{n}` (have: {})",
                    self.names().join(", ")
                )));
            }
        }
        Ok(Tunables {
            params: self
                .params
                .into_iter()
                .filter(|p| names.contains(&p.name))
                .collect(),
        })
    }

    /// Parameter names.
    pub fn names(&self) -> Vec<String> {
        self.params.iter().map(|p| p.name.clone()).collect()
    }

    /// Number of parameters.
    pub fn len(&self) -> usize {
        self.params.len()
    }

    /// No parameter.
    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }

    /// The original point (each initial value, normalized and clamped).
    pub fn initial_point(&self) -> Vec<f64> {
        self.params.iter().map(|p| p.normalize(p.initial)).collect()
    }

    /// The values at a point of `[0, 1]^n`, quantized.
    pub fn values(&self, point: &[f64]) -> Vec<f64> {
        self.params
            .iter()
            .zip(point)
            .map(|(p, &u)| p.denormalize(u))
            .collect()
    }

    /// The point of quantized values (what a candidate really plays).
    pub fn quantized_point(&self, point: &[f64]) -> Vec<f64> {
        self.params
            .iter()
            .zip(self.values(point))
            .map(|(p, v)| p.normalize(v))
            .collect()
    }

    /// Values by name, as JSON.
    pub fn values_json(&self, values: &[f64]) -> serde_json::Value {
        serde_json::Value::Object(
            self.params
                .iter()
                .zip(values)
                .map(|(p, &v)| {
                    let n = match p.kind {
                        Kind::Integer => serde_json::Value::from(v.round() as i64),
                        Kind::Real => serde_json::Value::from(v),
                    };
                    (p.name.clone(), n)
                })
                .collect(),
        )
    }

    /// `bundle` with each parameter's literal replaced by its value (every other byte kept).
    /// Fails if the bundle is not the one the parameters were found in.
    pub fn apply(&self, bundle: &AiBundle, values: &[f64]) -> Result<AiBundle, Error> {
        let mut out = bundle.clone();
        let mut by_file: BTreeMap<&str, Vec<(&Param, f64)>> = BTreeMap::new();
        for (p, &v) in self.params.iter().zip(values) {
            by_file.entry(&p.file).or_default().push((p, v));
        }
        for (file, mut edits) in by_file {
            let text = out
                .files
                .get_mut(file)
                .ok_or_else(|| Error::Annotation(format!("{file}: not in the bundle")))?;
            edits.sort_by_key(|(p, _)| std::cmp::Reverse(p.span.0));
            for (p, v) in edits {
                let range = p.span.0 as usize..p.span.1 as usize;
                if text.get(range.clone()) != Some(p.text.as_str()) {
                    return Err(Error::Annotation(format!(
                        "{}:{}: `{}` is not where it was found (another bundle?)",
                        p.file, p.line, p.name
                    )));
                }
                text.replace_range(range, &p.format(p.quantize(v)));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(files: &[(&str, &str)]) -> AiBundle {
        AiBundle {
            files: files
                .iter()
                .map(|(p, t)| ((*p).to_owned(), (*t).to_owned()))
                .collect(),
            entry: "main.ls".into(),
            version: 4,
            strict: false,
        }
    }

    const SRC: &str = "// @version:4\n\
        // Weights carry `@tune MIN MAX` (mentioned, not an annotation).\n\
        global W_A = 0.5 // @tune 0 1\n\
        global W_B = 10 // @tune 0 100\n\
        var c = 3\n\
        global W_C = -2;  // @tune -5 5 step=0.25\n\
        global integer W_D = 300 // @tune 10 10000 log\n\
        global W_E = 1 // @tune 0 3 real\n\
        function f() { return W_A * W_B }\n";

    #[test]
    fn discovers_the_grammar() {
        let t = Tunables::discover(&bundle(&[("main.ls", SRC)])).unwrap();
        assert_eq!(t.names(), ["W_A", "W_B", "W_C", "W_D", "W_E"]);
        let p = &t.params;
        assert_eq!(
            (p[0].kind, p[0].min, p[0].max, p[0].line),
            (Kind::Real, 0.0, 1.0, 3)
        );
        assert_eq!((p[1].kind, p[1].initial), (Kind::Integer, 10.0));
        assert_eq!(
            (p[2].kind, p[2].initial, p[2].step, p[2].text.as_str()),
            (Kind::Real, -2.0, Some(0.25), "-2")
        );
        assert_eq!((p[3].kind, p[3].scale), (Kind::Integer, Scale::Log));
        assert_eq!(p[4].kind, Kind::Real);
    }

    #[test]
    fn substitution_rewrites_literals_only() {
        let b = bundle(&[("main.ls", SRC), ("other.ls", "var x = 1")]);
        let t = Tunables::discover(&b).unwrap();
        // The original values give back the original bundle.
        let same = t.apply(&b, &t.values(&t.initial_point())).unwrap();
        assert_eq!(same.hash(), b.hash());
        let out = t.apply(&b, &[0.25, 42.4, 1.1, 1000.0, 2.0]).unwrap();
        assert_eq!(
            out.files["main.ls"],
            SRC.replace("W_A = 0.5", "W_A = 0.25")
                .replace("W_B = 10", "W_B = 42")
                .replace("W_C = -2", "W_C = 1.0")
                .replace("W_D = 300", "W_D = 1000")
                .replace("W_E = 1 ", "W_E = 2.0 ")
        );
        assert_eq!(out.files["other.ls"], "var x = 1");
        assert_ne!(out.hash(), b.hash());
        // The result still parses and is tunable the same way.
        let again = Tunables::discover(&out).unwrap();
        assert_eq!(again.names(), t.names());
        assert_eq!(again.params[0].initial, 0.25);
    }

    #[test]
    fn scales_and_quantization() {
        let t = Tunables::discover(&bundle(&[("main.ls", SRC)])).unwrap();
        let d = &t.params[3];
        assert!((d.normalize(100.0) - 1.0 / 3.0).abs() < 1e-12);
        assert_eq!(d.denormalize(2.0 / 3.0), 1000.0);
        let c = &t.params[2];
        assert_eq!(c.quantize(1.13), 1.25);
        assert_eq!(c.quantize(99.0), 5.0);
        assert_eq!(c.format(-0.5), "-0.5");
        let a = &t.params[0];
        assert_eq!(a.format(1.0 / 3.0), "0.3333");
        assert_eq!(a.format(1.0), "1.0");
    }

    const CLASSES: &str = "// @version:4\n\
        global W_A = 0.5 // @tune 0 1\n\
        class Race {\n\
        \tstatic real HORIZON = 3.0 // @tune 1 6\n\
        \tstatic integer DEPTH = 4 // @tune 1 10\n\
        \tstatic final real W_A = -0.25 // @tune -1 1 step=0.05\n\
        \tstatic UNTYPED = 2 // @tune 0 5 real\n\
        \tstatic real OTHER = 1.5\n\
        \tinteger count = 0\n\
        \tstatic value() { return HORIZON * DEPTH }\n\
        }\n\
        class Team { private static real FEAR = 1.5 // @tune 0.5 3\n}\n";

    #[test]
    fn discovers_static_fields() {
        let t = Tunables::discover(&bundle(&[("main.ls", CLASSES)])).unwrap();
        assert_eq!(
            t.names(),
            [
                "W_A",
                "Race.HORIZON",
                "Race.DEPTH",
                "Race.W_A",
                "Race.UNTYPED",
                "Team.FEAR"
            ]
        );
        let p = &t.params;
        assert_eq!(
            (p[1].kind, p[1].initial, p[1].line, p[1].text.as_str()),
            (Kind::Real, 3.0, 4, "3.0")
        );
        assert_eq!((p[2].kind, p[2].initial), (Kind::Integer, 4.0));
        assert_eq!(
            (p[3].kind, p[3].initial, p[3].step),
            (Kind::Real, -0.25, Some(0.05))
        );
        assert_eq!(p[4].kind, Kind::Real);
        assert_eq!((p[5].min, p[5].max, p[5].line), (0.5, 3.0, 12));
        let b = bundle(&[("main.ls", CLASSES)]);
        let same = t.apply(&b, &t.values(&t.initial_point())).unwrap();
        assert_eq!(same.hash(), b.hash());
        let out = t.apply(&b, &[0.5, 4.5, 7.0, 0.3, 3.0, 2.0]).unwrap();
        assert_eq!(
            out.files["main.ls"],
            CLASSES
                .replace("HORIZON = 3.0", "HORIZON = 4.5")
                .replace("DEPTH = 4", "DEPTH = 7")
                .replace("W_A = -0.25", "W_A = 0.3")
                .replace("UNTYPED = 2", "UNTYPED = 3.0")
                .replace("FEAR = 1.5", "FEAR = 2.0")
        );
        let again = Tunables::discover(&out).unwrap();
        assert_eq!(again.names(), t.names());
        assert_eq!(again.params[1].initial, 4.5);
        // Selection by the qualified name.
        assert_eq!(
            t.select(&["Team.FEAR".into()]).unwrap().names(),
            ["Team.FEAR"]
        );
    }

    #[test]
    fn rejects_bad_static_fields() {
        for (src, why) in [
            (
                "class C { integer x = 1 // @tune 0 2\n}\n",
                "instance field",
            ),
            ("class C { static x = y // @tune 0 2\n}\n", "number literal"),
            (
                "class C { static f() { var a = 1 // @tune 0 2\n} }\n",
                "static class field",
            ),
        ] {
            let e = Tunables::discover(&bundle(&[("main.ls", src)])).unwrap_err();
            assert!(e.to_string().contains(why), "{src}: {e}");
        }
        // The same static field tuned in two files.
        let twice = "class C { static X = 1 // @tune 0 2\n}\n";
        let e = Tunables::discover(&bundle(&[("a.ls", twice), ("b.ls", twice)])).unwrap_err();
        assert!(e.to_string().contains("already"), "{e}");
    }

    #[test]
    fn rejects_bad_annotations() {
        for (src, why) in [
            ("global A = 1 // @tune 1 0\n", "empty range"),
            ("global A = 1 // @tune 0 2 stpe=1\n", "unknown option"),
            ("global A = B // @tune 0 2\n", "number literal"),
            ("global A = 1, B = 2 // @tune 0 2\n", "several"),
            ("function f() { var a = 1 // @tune 0 2\n}\n", "top-level"),
            ("// @tune 0 1\nglobal A = 1\n", "top-level"),
            (
                "global A = 1 // @tune 0 2 log\nglobal A = 1 // @tune 0 2\n",
                "log",
            ),
            (
                "global A = 1 // @tune 0 2\nglobal A = 1 // @tune 0 2\n",
                "already",
            ),
        ] {
            let e = Tunables::discover(&bundle(&[("main.ls", src)])).unwrap_err();
            assert!(e.to_string().contains(why), "{src}: {e}");
        }
        let t = Tunables::discover(&bundle(&[("main.ls", SRC)])).unwrap();
        assert!(t.clone().select(&["W_Z".into()]).is_err());
        assert_eq!(
            t.select(&["W_E".into(), "W_A".into()]).unwrap().names(),
            ["W_A", "W_E"]
        );
    }
}
