//! APL text DSL parser, formatter, default APL synthesis, and rule compiler.

use std::collections::BTreeMap;

use pob2_data::Diagnostic;

use super::{AplAction, AplRule, ComboSkill, ComboState, CAP08, MIN_ACTION_S};

/// Condition expression.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Expr {
    Num(f64),
    Var(Vec<String>),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Cmp(Box<Expr>, CmpOp, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum CmpOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Str(String),
    Op(String),
    LParen,
    RParen,
    Dot,
}

/// Tokenize one DSL line.
// @spec CAP-08#6.10
fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '#' {
            break;
        } else if ch == '"' {
            let start = i + 1;
            i += 1;
            while i < c.len() && c[i] != '"' {
                i += 1;
            }
            if i >= c.len() {
                return Err("unterminated string".into());
            }
            out.push(Tok::Str(c[start..i].iter().collect()));
            i += 1;
        } else if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit())) || (ch == '-' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit() || *d == '.') && !matches!(out.last(), Some(Tok::Num(_) | Tok::Ident(_) | Tok::RParen))) {
            let start = i;
            i += 1;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            let s: String = c[start..i].iter().collect();
            out.push(Tok::Num(s.parse().map_err(|_| format!("bad number {s}"))?));
        } else if ch.is_alphabetic() || ch == '_' {
            let start = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(Tok::Ident(c[start..i].iter().collect::<String>().to_lowercase()));
        } else if ch == '(' {
            out.push(Tok::LParen);
            i += 1;
        } else if ch == ')' {
            out.push(Tok::RParen);
            i += 1;
        } else if ch == '.' {
            out.push(Tok::Dot);
            i += 1;
        } else if "<>=!&|".contains(ch) {
            let two: String = c[i..(i + 2).min(c.len())].iter().collect();
            let op = match two.as_str() {
                "<=" | ">=" | "==" | "!=" | "&&" | "||" => {
                    i += 2;
                    two
                }
                _ => {
                    i += 1;
                    ch.to_string()
                }
            };
            out.push(Tok::Op(op));
        } else {
            return Err(format!("unexpected character '{ch}'"));
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    // @spec CAP-08#6.10
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    // @spec CAP-08#6.10
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }
    // @spec CAP-08#6.10
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(s)) if s == w)
    }
    // @spec CAP-08#6.10
    fn expr(&mut self) -> Result<Expr, String> {
        let mut l = self.and()?;
        while self.is_word("or") || matches!(self.peek(), Some(Tok::Op(o)) if o == "||") {
            self.next();
            l = Expr::Or(Box::new(l), Box::new(self.and()?));
        }
        Ok(l)
    }
    // @spec CAP-08#6.10
    fn and(&mut self) -> Result<Expr, String> {
        let mut l = self.not()?;
        while self.is_word("and") || matches!(self.peek(), Some(Tok::Op(o)) if o == "&&") {
            self.next();
            l = Expr::And(Box::new(l), Box::new(self.not()?));
        }
        Ok(l)
    }
    // @spec CAP-08#6.10
    fn not(&mut self) -> Result<Expr, String> {
        if self.is_word("not") || matches!(self.peek(), Some(Tok::Op(o)) if o == "!") {
            self.next();
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        self.cmp()
    }
    // @spec CAP-08#6.10
    fn cmp(&mut self) -> Result<Expr, String> {
        let l = self.atom()?;
        let op = match self.peek() {
            Some(Tok::Op(o)) => match o.as_str() {
                "<" => Some(CmpOp::Lt),
                "<=" => Some(CmpOp::Le),
                ">" => Some(CmpOp::Gt),
                ">=" => Some(CmpOp::Ge),
                "==" | "=" => Some(CmpOp::Eq),
                "!=" => Some(CmpOp::Ne),
                _ => None,
            },
            _ => None,
        };
        match op {
            Some(op) => {
                self.next();
                Ok(Expr::Cmp(Box::new(l), op, Box::new(self.atom()?)))
            }
            None => Ok(l),
        }
    }
    // @spec CAP-08#6.10
    fn atom(&mut self) -> Result<Expr, String> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Expr::Num(n)),
            Some(Tok::Ident(s)) if s == "true" => Ok(Expr::Num(1.0)),
            Some(Tok::Ident(s)) if s == "false" => Ok(Expr::Num(0.0)),
            Some(Tok::Ident(s)) => {
                let mut path = vec![s];
                while matches!(self.peek(), Some(Tok::Dot)) {
                    self.next();
                    match self.next() {
                        Some(Tok::Ident(p)) => path.push(p),
                        t => return Err(format!("expected a name after '.', got {t:?}")),
                    }
                }
                Ok(Expr::Var(path))
            }
            Some(Tok::Str(s)) => Ok(Expr::Var(vec![slug(&s)])),
            Some(Tok::LParen) => {
                let e = self.expr()?;
                match self.next() {
                    Some(Tok::RParen) => Ok(e),
                    t => Err(format!("expected ')', got {t:?}")),
                }
            }
            t => Err(format!("expected a value, got {t:?}")),
        }
    }
}

/// Parse a condition expression.
// @spec CAP-08#6.10
fn parse_cond(src: &str) -> Result<Expr, String> {
    let mut p = Parser { toks: lex(src)?, pos: 0 };
    let e = p.expr()?;
    if p.pos < p.toks.len() {
        return Err(format!("unexpected {:?}", p.toks[p.pos]));
    }
    Ok(e)
}

/// Parse the APL text DSL, one rule per line (`#` comments, blank lines ignored):
///
/// ```text
/// cast "Frost Bomb" if exposure.remaining < 1.0
/// cast "Armour Breaker" gain broken_armour 1
/// cast "Consume" spend broken_armour all if broken_armour >= 1
/// swap 2 if not elemental_weakness.active
/// wait 0.25
/// ```
///
/// Conditions: `and` / `or` / `not` (or `&&` `||` `!`), parentheses, `< <= > >= == !=`, numbers
/// and variables: `<state>.remaining|active|duration`, `<skill>.cooldown|charges|remaining|
/// active|casts`, rule-local `cooldown.remaining|charges`, `weapon_set`, `time`, and counters
/// (`combo`, `charges`, `infusions`, `seals`, `broken_armour`, or `<counter>.stacks`).
// @spec CAP-08#6.10
pub fn parse_apl(text: &str) -> Result<Vec<AplRule>, Diagnostic> {
    let mut rules = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let bad = |m: String| Diagnostic::error("combo.apl_parse", CAP08, format!("line {}", n + 1), format!("APL line {}: {m}: {line}", n + 1));
        let (head, cond) = match find_if(line) {
            Some(i) => (line[..i].trim(), Some(line[i + 2..].trim().to_string())),
            None => (line, None),
        };
        if let Some(c) = &cond {
            parse_cond(c).map_err(bad)?;
        }
        let toks = lex(head).map_err(bad)?;
        let mut it = toks.into_iter().peekable();
        let verb = match it.next() {
            Some(Tok::Ident(v)) => v,
            t => return Err(bad(format!("expected cast / swap / wait, got {t:?}"))),
        };
        let action = match verb.as_str() {
            "cast" | "use" => match it.next() {
                Some(Tok::Str(s)) => AplAction::Cast(s),
                Some(Tok::Ident(s)) => AplAction::Cast(s),
                t => return Err(bad(format!("cast needs a skill name, got {t:?}"))),
            },
            "swap" => match it.next() {
                Some(Tok::Num(n)) if n == 1.0 || n == 2.0 => AplAction::Swap(n as u8),
                t => return Err(bad(format!("swap needs 1 or 2, got {t:?}"))),
            },
            "wait" => match it.next() {
                Some(Tok::Num(n)) if n > 0.0 => AplAction::Wait(n),
                t => return Err(bad(format!("wait needs seconds > 0, got {t:?}"))),
            },
            v => return Err(bad(format!("unknown action {v}"))),
        };
        let mut gain = BTreeMap::new();
        let mut spend = BTreeMap::new();
        while let Some(t) = it.next() {
            let kw = match t {
                Tok::Ident(k) if k == "gain" || k == "spend" => k,
                t => return Err(bad(format!("unexpected {t:?}"))),
            };
            let counter = match it.next() {
                Some(Tok::Ident(c)) => c,
                t => return Err(bad(format!("{kw} needs a counter name, got {t:?}"))),
            };
            let amount = match it.next() {
                Some(Tok::Num(v)) if v > 0.0 => v,
                Some(Tok::Ident(a)) if a == "all" && kw == "spend" => -1.0,
                t => return Err(bad(format!("{kw} {counter} needs an amount, got {t:?}"))),
            };
            if kw == "gain" {
                gain.insert(counter, amount);
            } else {
                spend.insert(counter, amount);
            }
        }
        rules.push(AplRule { action, cond, gain, spend });
    }
    Ok(rules)
}

/// Byte offset of the ` if ` keyword outside quotes.
// @spec CAP-08#6.10
fn find_if(line: &str) -> Option<usize> {
    let b = line.as_bytes();
    let mut quoted = false;
    for i in 0..b.len() {
        if b[i] == b'"' {
            quoted = !quoted;
        }
        if !quoted && i > 0 && b[i - 1].is_ascii_whitespace() && line[i..].starts_with("if") && b.get(i + 2).is_some_and(|c| c.is_ascii_whitespace()) {
            return Some(i);
        }
    }
    None
}

/// The APL rules in DSL form (round-trips through [`parse_apl`]).
// @spec CAP-08#6.10
pub fn apl_to_text(rules: &[AplRule]) -> String {
    let mut out = String::new();
    for r in rules {
        match &r.action {
            AplAction::Cast(s) => out.push_str(&format!("cast \"{s}\"")),
            AplAction::Swap(n) => out.push_str(&format!("swap {n}")),
            AplAction::Wait(s) => out.push_str(&format!("wait {}", fmt_num(*s))),
        }
        for (c, v) in &r.gain {
            out.push_str(&format!(" gain {c} {}", fmt_num(*v)));
        }
        for (c, v) in &r.spend {
            out.push_str(&format!(" spend {c} {}", if *v < 0.0 { "all".to_string() } else { fmt_num(*v) }));
        }
        if let Some(c) = &r.cond {
            out.push_str(&format!(" if {c}"));
        }
        out.push('\n');
    }
    out
}

/// Compact number formatting for the DSL (`1`, `0.25`, `1.142`).
// @spec CAP-08#6.10
fn fmt_num(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".into()
    } else {
        s.to_string()
    }
}

/// `Frost Bomb` → `frost_bomb`.
// @spec CAP-08#6.10
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    let mut gap = false;
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() {
            if gap && !s.is_empty() {
                s.push('_');
            }
            s.extend(ch.to_lowercase());
            gap = false;
        } else if ch != '\'' {
            gap = true;
        }
    }
    s
}

/// Default APL: refresh each timed producer just before its state expires (strongest measured
/// enabled DPS first; curse delay included; producers that enable nothing are left out), then
/// player payoff skills by damage per action second; persistent skills need no action.
// @spec CAP-08#6.10
pub fn default_apl(skills: &[ComboSkill], states: &[ComboState]) -> Vec<AplRule> {
    let mut prod: Vec<&ComboState> = states.iter().filter(|s| !s.persistent && s.enabled_dps_static > 0.0).collect();
    prod.sort_by(|a, b| b.enabled_dps_static.total_cmp(&a.enabled_dps_static).then(a.group.cmp(&b.group)).then(a.index.cmp(&b.index)));
    let mut rules = Vec::new();
    for st in prod {
        let Some(sk) = skills.iter().find(|s| s.group == st.group && s.index == st.index) else { continue };
        let lead = sk.action_time + st.delay;
        rules.push(AplRule { action: AplAction::Cast(sk.name.clone()), cond: Some(format!("{}.remaining <= {}", st.id, fmt_num(lead.max(0.0)))), gain: BTreeMap::new(), spend: BTreeMap::new() });
    }
    let mut pay: Vec<&ComboSkill> = skills.iter().filter(|s| !s.persistent && s.state.is_none() && s.damage_per_use > 0.0).collect();
    pay.sort_by(|a, b| {
        let r = |s: &ComboSkill| s.damage_per_use / s.action_time.max(MIN_ACTION_S);
        r(b).total_cmp(&r(a)).then(a.group.cmp(&b.group)).then(a.index.cmp(&b.index))
    });
    for s in pay {
        rules.push(AplRule { action: AplAction::Cast(s.name.clone()), cond: None, gain: BTreeMap::new(), spend: BTreeMap::new() });
    }
    rules
}

/// A rule bound to the inventory.
pub(super) struct Compiled {
    pub(super) action: CAction,
    pub(super) cond: Option<Expr>,
    /// Numeric constants of the condition (threshold-crossing event times).
    pub(super) consts: Vec<f64>,
    pub(super) gain: BTreeMap<String, f64>,
    pub(super) spend: BTreeMap<String, f64>,
}

pub(super) enum CAction {
    Cast(usize),
    Swap(u8),
    Wait(f64),
}

/// Resolve skill names and parse conditions.
// @spec CAP-08#6.10
pub(super) fn compile_apl(rules: &[AplRule], skills: &[ComboSkill]) -> Result<Vec<Compiled>, Diagnostic> {
    let mut out = Vec::new();
    for (i, r) in rules.iter().enumerate() {
        let bad = |m: String| Diagnostic::error("combo.apl_invalid", CAP08, format!("rule {}", i + 1), format!("APL rule {}: {m}", i + 1));
        let action = match &r.action {
            AplAction::Cast(name) => {
                let key = slug(name);
                let k = skills.iter().position(|s| s.slug == key || s.name.eq_ignore_ascii_case(name.trim())).ok_or_else(|| bad(format!("no enabled skill named \"{name}\"")))?;
                CAction::Cast(k)
            }
            AplAction::Swap(n) if *n == 1 || *n == 2 => CAction::Swap(*n),
            AplAction::Swap(n) => return Err(bad(format!("swap {n}: weapon set must be 1 or 2"))),
            AplAction::Wait(s) if *s > 0.0 && s.is_finite() => CAction::Wait(*s),
            AplAction::Wait(s) => return Err(bad(format!("wait {s}: seconds must be > 0"))),
        };
        let cond = match &r.cond {
            Some(c) if !c.trim().is_empty() => Some(parse_cond(c).map_err(bad)?),
            _ => None,
        };
        let mut consts = Vec::new();
        if let Some(e) = &cond {
            collect_consts(e, &mut consts);
        }
        out.push(Compiled { action, cond, consts, gain: r.gain.clone(), spend: r.spend.clone() });
    }
    Ok(out)
}

// @spec CAP-08#6.10
fn collect_consts(e: &Expr, out: &mut Vec<f64>) {
    match e {
        Expr::Num(v) => out.push(*v),
        Expr::Var(_) => {}
        Expr::Not(a) => collect_consts(a, out),
        Expr::And(a, b) | Expr::Or(a, b) | Expr::Cmp(a, _, b) => {
            collect_consts(a, out);
            collect_consts(b, out);
        }
    }
}
