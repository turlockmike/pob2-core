//! JavaScript scanner: a small lexer (strings, template literals, regex literals and comments
//! handled) feeding a token-level detector for function declarations, class methods, module-scope
//! arrow/function bindings and Node `test(...)` cases.

use crate::tags::{parse_tags, strip_comment_markers};
use crate::{FnRecord, Kind, Lang};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Word(String),
    Punct(String),
    Str(String),
    Other,
}

#[derive(Debug, Clone)]
struct Token {
    tok: Tok,
    line: usize,
}

#[derive(Debug, Clone)]
struct Comment {
    start: usize,
    end: usize,
    /// No token precedes the comment on its first line.
    own_line: bool,
    lines: Vec<(usize, String)>,
}

/// Keywords after which a `/` starts a regex literal rather than a division.
const REGEX_AFTER_WORDS: &[&str] = &[
    "return", "typeof", "instanceof", "in", "of", "new", "delete", "void", "throw", "case", "do", "else", "yield",
    "await",
];

struct Lexer {
    chars: Vec<char>,
    i: usize,
    line: usize,
    /// Line of the most recent token (to decide whether a comment is on its own line).
    last_tok_line: usize,
    braces: usize,
    /// Brace depths at which a template literal `${…}` substitution resumes the template.
    tmpl: Vec<usize>,
    toks: Vec<Token>,
    comments: Vec<Comment>,
}

impl Lexer {
    // @spec README#5.8.3, README#5.8.4
    fn peek(&self, k: usize) -> char {
        self.chars.get(self.i + k).copied().unwrap_or('\0')
    }

    // @spec README#5.8.3, README#5.8.4
    fn push(&mut self, tok: Tok, line: usize) {
        self.last_tok_line = line;
        self.toks.push(Token { tok, line });
    }

    // @spec README#5.8.3, README#5.8.4
    fn regex_allowed(&self) -> bool {
        match self.toks.last().map(|t| &t.tok) {
            None => true,
            Some(Tok::Punct(p)) => !matches!(p.as_str(), ")" | "]"),
            Some(Tok::Word(w)) => REGEX_AFTER_WORDS.contains(&w.as_str()),
            Some(_) => false,
        }
    }

    /// Read template text from the current position until the closing backtick or a `${`.
    // @spec README#5.8.3, README#5.8.4
    fn template_chunk(&mut self) {
        while self.i < self.chars.len() {
            let c = self.peek(0);
            if c == '\\' {
                if self.peek(1) == '\n' {
                    self.line += 1;
                }
                self.i += 2;
            } else if c == '`' {
                self.i += 1;
                return;
            } else if c == '$' && self.peek(1) == '{' {
                self.i += 2;
                self.tmpl.push(self.braces);
                self.braces += 1;
                return;
            } else {
                if c == '\n' {
                    self.line += 1;
                }
                self.i += 1;
            }
        }
    }

    // @spec README#5.8.3, README#5.8.4
    fn run(mut self) -> (Vec<Token>, Vec<Comment>) {
        while self.i < self.chars.len() {
            let c = self.peek(0);
            let line = self.line;
            if c == '\n' {
                self.line += 1;
                self.i += 1;
            } else if c.is_whitespace() {
                self.i += 1;
            } else if c == '/' && self.peek(1) == '/' {
                let own_line = self.last_tok_line != line || self.toks.is_empty();
                let begin = self.i;
                while self.i < self.chars.len() && self.peek(0) != '\n' {
                    self.i += 1;
                }
                let text: String = self.chars[begin..self.i].iter().collect();
                self.comments.push(Comment {
                    start: line,
                    end: line,
                    own_line,
                    lines: vec![(line, strip_comment_markers(&text))],
                });
            } else if c == '/' && self.peek(1) == '*' {
                let own_line = self.last_tok_line != line || self.toks.is_empty();
                let begin = self.i;
                self.i += 2;
                while self.i < self.chars.len() && !(self.peek(0) == '*' && self.peek(1) == '/') {
                    if self.peek(0) == '\n' {
                        self.line += 1;
                    }
                    self.i += 1;
                }
                self.i = (self.i + 2).min(self.chars.len());
                let text: String = self.chars[begin..self.i].iter().collect();
                let lines = text.split('\n').enumerate().map(|(k, l)| (line + k, strip_comment_markers(l))).collect();
                self.comments.push(Comment { start: line, end: self.line, own_line, lines });
            } else if c == '\'' || c == '"' {
                self.i += 1;
                let mut s = String::new();
                while self.i < self.chars.len() && self.peek(0) != c && self.peek(0) != '\n' {
                    if self.peek(0) == '\\' {
                        self.i += 1;
                    }
                    s.push(self.peek(0));
                    self.i += 1;
                }
                self.i += 1;
                self.push(Tok::Str(s), line);
            } else if c == '`' {
                self.i += 1;
                self.template_chunk();
                self.push(Tok::Other, line);
            } else if c == '/' && self.regex_allowed() {
                self.i += 1;
                let mut in_class = false;
                while self.i < self.chars.len() && self.peek(0) != '\n' {
                    let r = self.peek(0);
                    self.i += 1;
                    match r {
                        '\\' => self.i += 1,
                        '[' => in_class = true,
                        ']' => in_class = false,
                        '/' if !in_class => break,
                        _ => {}
                    }
                }
                while self.peek(0).is_alphanumeric() {
                    self.i += 1;
                }
                self.push(Tok::Other, line);
            } else if c.is_alphabetic() || c == '_' || c == '$' {
                let begin = self.i;
                while self.peek(0).is_alphanumeric() || self.peek(0) == '_' || self.peek(0) == '$' {
                    self.i += 1;
                }
                let w: String = self.chars[begin..self.i].iter().collect();
                self.push(Tok::Word(w), line);
            } else if c.is_ascii_digit() {
                while self.peek(0).is_alphanumeric() || self.peek(0) == '.' || self.peek(0) == '_' {
                    self.i += 1;
                }
                self.push(Tok::Other, line);
            } else if c == '=' && self.peek(1) == '>' {
                self.i += 2;
                self.push(Tok::Punct("=>".into()), line);
            } else {
                self.i += 1;
                if c == '{' {
                    self.braces += 1;
                } else if c == '}' {
                    self.braces = self.braces.saturating_sub(1);
                    if self.tmpl.last() == Some(&self.braces) {
                        self.tmpl.pop();
                        self.template_chunk();
                        self.push(Tok::Other, line);
                        continue;
                    }
                }
                self.push(Tok::Punct(c.to_string()), line);
            }
        }
        (self.toks, self.comments)
    }
}

// @spec README#5.8.3, README#5.8.4
fn lex(src: &str) -> (Vec<Token>, Vec<Comment>) {
    Lexer {
        chars: src.chars().collect(),
        i: 0,
        line: 1,
        last_tok_line: 0,
        braces: 0,
        tmpl: Vec::new(),
        toks: Vec::new(),
        comments: Vec::new(),
    }
    .run()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Class,
    Block,
}

/// Words that look like a method name in a class body but are statements.
const NOT_METHODS: &[&str] = &["if", "for", "while", "switch", "catch", "return", "function", "with"];

/// Test-only scope for JavaScript: a `test/` directory or a `*.test.js` file.
// @spec README#5.8.3, README#5.8.4
fn is_test_file(rel: &str) -> bool {
    rel.split('/').any(|c| c == "test" || c == "tests") || rel.contains(".test.")
}

/// Comment lines attached to a declaration starting on `line`: own-line comments ending on the
/// line above (chained upward while contiguous) or starting on the same line before the token.
// @spec README#5.8, README#5.8.3, README#5.8.4
fn attached(comments: &[Comment], line: usize) -> Vec<(usize, String)> {
    let mut picked: Vec<&Comment> = Vec::new();
    picked.extend(comments.iter().filter(|c| c.own_line && c.end == line));
    let mut want = line.saturating_sub(1);
    let mut top = line;
    while let Some(c) = comments.iter().rev().find(|c| c.own_line && c.end == want && c.end < top) {
        picked.push(c);
        top = c.start;
        want = c.start.saturating_sub(1);
    }
    picked.sort_by_key(|c| c.start);
    picked.iter().flat_map(|c| c.lines.iter().cloned()).collect()
}

/// Index of the token closing the bracket opened at `open`.
// @spec README#5.8.3
fn matching(toks: &[Token], open: usize, l: &str, r: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (k, t) in toks.iter().enumerate().skip(open) {
        if let Tok::Punct(p) = &t.tok {
            if p == l {
                depth += 1;
            } else if p == r {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
        }
    }
    None
}

/// Scan one JavaScript/ESM file.
// @spec README#5.8.3, README#5.8.4
pub fn scan(rel: &str, src: &str) -> Vec<FnRecord> {
    let (toks, comments) = lex(src);
    let helper_kind = if is_test_file(rel) { Kind::TestHelper } else { Kind::Code };
    let word = |k: usize| match toks.get(k).map(|t| &t.tok) {
        Some(Tok::Word(w)) => Some(w.as_str()),
        _ => None,
    };
    let punct = |k: usize, p: &str| matches!(toks.get(k).map(|t| &t.tok), Some(Tok::Punct(q)) if q == p);
    let mut out = Vec::new();
    let mut emit = |start: usize, name_tok: usize, name: String, kind: Kind| {
        let tags = parse_tags(&attached(&comments, toks[start].line));
        out.push(FnRecord { file: rel.to_string(), line: toks[name_tok].line, name, kind, lang: Lang::Js, tags });
    };

    let mut stack: Vec<Ctx> = Vec::new();
    let mut pending_class: Option<String> = None;
    let mut class_names: Vec<String> = Vec::new();
    let mut consumed_function: Option<usize> = None;
    let mut i = 0;
    while i < toks.len() {
        let prev_punct = |p: &str| i > 0 && punct(i - 1, p);
        match &toks[i].tok {
            Tok::Punct(p) if p == "{" => {
                if let Some(name) = pending_class.take() {
                    stack.push(Ctx::Class);
                    class_names.push(name);
                } else {
                    stack.push(Ctx::Block);
                }
            }
            Tok::Punct(p) if p == "}" => {
                if stack.pop() == Some(Ctx::Class) {
                    class_names.pop();
                }
            }
            Tok::Word(w) => {
                let w = w.as_str();
                // A private member `#name` starts at its `#`.
                let j = if prev_punct("#") { i - 1 } else { i };
                let member_start = stack.last() == Some(&Ctx::Class)
                    && j > 0
                    && (punct(j - 1, "{") || punct(j - 1, "}") || punct(j - 1, ";"));
                // `class` as an object key (`{ class: "x" }`) is a property name, not a declaration.
                if w == "class" && !prev_punct(".") && !punct(i + 1, ":") {
                    let name = word(i + 1).filter(|n| *n != "extends").unwrap_or("<anonymous>");
                    pending_class = Some(name.to_string());
                } else if member_start {
                    // [static] [async] [get|set] [*] [#]name ( … )   or   [static] [#]name = arrow
                    let mut k = i;
                    while matches!(word(k), Some("static" | "async" | "get" | "set"))
                        && (word(k + 1).is_some() || punct(k + 1, "*") || punct(k + 1, "#"))
                    {
                        k += 1;
                    }
                    if punct(k, "*") || punct(k, "#") {
                        k += 1;
                    }
                    if let Some(name) = word(k).filter(|n| !NOT_METHODS.contains(n)) {
                        let is_method = punct(k + 1, "(");
                        let is_field_fn = punct(k + 1, "=") && arrow_or_function_at(&toks, k + 2);
                        if is_method || is_field_fn {
                            let cls = class_names.last().cloned().unwrap_or_default();
                            emit(j, k, format!("{cls}.{name}"), helper_kind);
                            if is_field_fn {
                                consumed_function = Some(k + 2 + usize::from(word(k + 2) == Some("async")));
                            }
                        }
                    }
                } else if matches!(w, "const" | "let" | "var") && stack.is_empty() {
                    if let (Some(name), true) = (word(i + 1), punct(i + 2, "=")) {
                        if arrow_or_function_at(&toks, i + 3) {
                            let start = if word(i.wrapping_sub(1)) == Some("export") { i - 1 } else { i };
                            emit(start, i + 1, name.to_string(), helper_kind);
                            consumed_function = Some(i + 3 + usize::from(word(i + 3) == Some("async")));
                        }
                    }
                } else if w == "function" && consumed_function != Some(i) && !prev_punct(".") {
                    let k = if punct(i + 1, "*") { i + 2 } else { i + 1 };
                    if let (Some(name), true) = (word(k), punct(k + 1, "(")) {
                        let mut start = i;
                        while start > 0 && matches!(word(start - 1), Some("async" | "default" | "export")) {
                            start -= 1;
                        }
                        emit(start, k, name.to_string(), helper_kind);
                    }
                } else if matches!(w, "test" | "it")
                    && !prev_punct(".")
                    && (i == 0 || toks[i - 1].line != toks[i].line || prev_punct(";") || prev_punct("{"))
                {
                    let mut k = i + 1;
                    if punct(k, ".") && matches!(word(k + 1), Some("skip" | "only" | "todo")) {
                        k += 2;
                    }
                    if punct(k, "(") {
                        let title = match toks.get(k + 1).map(|t| &t.tok) {
                            Some(Tok::Str(s)) => Some(s.clone()),
                            Some(Tok::Other) => Some("<template>".to_string()),
                            _ => None,
                        };
                        if let Some(title) = title {
                            emit(i, i, title, Kind::Test);
                        }
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Whether the tokens at `k` start an arrow function or a function expression.
// @spec README#5.8.3
fn arrow_or_function_at(toks: &[Token], k: usize) -> bool {
    let k = if matches!(toks.get(k).map(|t| &t.tok), Some(Tok::Word(w)) if w == "async") { k + 1 } else { k };
    match toks.get(k).map(|t| &t.tok) {
        Some(Tok::Word(w)) if w == "function" => true,
        Some(Tok::Word(_)) => matches!(toks.get(k + 1).map(|t| &t.tok), Some(Tok::Punct(p)) if p == "=>"),
        Some(Tok::Punct(p)) if p == "(" => matching(toks, k, "(", ")")
            .is_some_and(|close| matches!(toks.get(close + 1).map(|t| &t.tok), Some(Tok::Punct(p)) if p == "=>")),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"// leading file comment

// @spec CAP-11#5.1
export async function connect(opts) { const re = /[/}]{/g; return re; }

/**
 * Builds a thing.
 * @spec CAP-11#5.2, README#5.3
 */
export const build = (a, b) => `x${ {a}.a }y` / 2;
const inner = async x => x;
let notFn = compute(1);
const str = "function fake() {}";

export class Client extends Base {
  // @spec CAP-11#5.3
  constructor(o) { super(o); if (o) { this.o = o; } }
  static async *gen() {}
  get size() { return 1; }
  #priv() {}
  handler = (e) => { function deep() {} };
  value = 3;
}

function outer() {
  const local = () => 1;
  return local;
} // @spec CAP-11#9 trailing comment does not tag the next fn
function after() {}

describe('suite', () => {
  // @spec CAP-11#15.1
  test('does a thing', async () => {});
  it.skip(`templated`, () => {});
});
foo.test('not a test call');
"#;

    // @spec README#5.8.3, README#5.8.4, README#5.8
    #[test]
    fn detects_declarations_methods_bindings_and_tests() {
        let fns = scan("sdk/ts/src/index.js", SRC);
        let got: Vec<(String, Kind, usize, Vec<String>)> = fns
            .iter()
            .map(|f| (f.name.clone(), f.kind, f.line, f.tags.iter().map(|t| t.id.clone()).collect()))
            .collect();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            got,
            vec![
                ("connect".to_string(), Kind::Code, 4, s(&["CAP-11#5.1"])),
                ("build".to_string(), Kind::Code, 10, s(&["CAP-11#5.2", "README#5.3"])),
                ("inner".to_string(), Kind::Code, 11, s(&[])),
                ("Client.constructor".to_string(), Kind::Code, 17, s(&["CAP-11#5.3"])),
                ("Client.gen".to_string(), Kind::Code, 18, s(&[])),
                ("Client.size".to_string(), Kind::Code, 19, s(&[])),
                ("Client.priv".to_string(), Kind::Code, 20, s(&[])),
                ("Client.handler".to_string(), Kind::Code, 21, s(&[])),
                ("deep".to_string(), Kind::Code, 21, s(&[])),
                ("outer".to_string(), Kind::Code, 25, s(&[])),
                ("after".to_string(), Kind::Code, 29, s(&[])),
                ("does a thing".to_string(), Kind::Test, 33, s(&["CAP-11#15.1"])),
                ("<template>".to_string(), Kind::Test, 34, s(&[])),
            ]
        );
    }

    // @spec README#5.8
    #[test]
    fn class_object_key_is_not_a_class_declaration() {
        let src = "function nav() {\n  return h('button', { class: \"tab\", onclick: () => { S.active = 1; render(); } });\n}\n";
        let names: Vec<String> = scan("ui/src/app.js", src).into_iter().map(|f| f.name).collect();
        assert_eq!(names, vec!["nav".to_string()]);
        assert!(!names.iter().any(|n| n == "<anonymous>.render"));
    }

    // @spec README#5.8.3, README#5.8.4
    #[test]
    fn test_directories_make_helpers() {
        let fns = scan("sdk/ts/test/mock-server.js", "export function start() {}\ntest('t', () => {});\n");
        let kinds: Vec<Kind> = fns.iter().map(|f| f.kind).collect();
        assert_eq!(kinds, vec![Kind::TestHelper, Kind::Test]);
        assert!(is_test_file("ui/test/ui.test.js"));
        assert!(!is_test_file("ui/src/app.js"));
    }
}
