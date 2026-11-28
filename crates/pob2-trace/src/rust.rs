//! Rust scanner: parses each file with `syn` (full AST) and records every free fn, impl method,
//! trait-impl method and trait default method with its kind and preceding `@spec` comments.

use proc_macro2::{Span, TokenStream, TokenTree};
use syn::visit::{self, Visit};
use syn::{Attribute, ImplItemFn, ItemFn, ItemImpl, ItemMod, ItemTrait, Meta, Signature, TraitItemFn, Visibility};

use crate::tags::{parse_tags, strip_comment_markers};
use crate::{FileScan, FnRecord, Kind, Lang, Rule, Violation};

/// Scan one Rust source file. A syntax error is reported as an E0 violation.
// @spec README#5.8.3, README#5.8.4, README#5.3
pub fn scan(rel: &str, src: &str) -> FileScan {
    let file = match syn::parse_file(src) {
        Ok(f) => f,
        Err(e) => {
            let line = e.span().start().line.max(1);
            return FileScan {
                fns: Vec::new(),
                errors: vec![Violation {
                    file: rel.to_string(),
                    line,
                    rule: Rule::E0,
                    message: format!("Rust parse error: {e}"),
                }],
            };
        }
    };
    let lines: Vec<&str> = src.lines().collect();
    let test_scope = path_is_test_scope(rel) || file.attrs.iter().any(is_cfg_test);
    let mut v = Visitor { rel, lines: &lines, test_scope, owner: None, out: Vec::new() };
    v.visit_file(&file);
    FileScan { fns: v.out, errors: Vec::new() }
}

/// Files under a crate's `tests/` or `benches/` directory are test-only scope.
// @spec README#5.8.3, README#5.8.4
fn path_is_test_scope(rel: &str) -> bool {
    rel.split('/').any(|c| c == "tests" || c == "benches")
}

/// `#[test]`, `#[tokio::test]`, … (last path segment `test`) or `#[bench]`.
// @spec README#5.8.4
fn is_test_attr(attr: &Attribute) -> bool {
    attr.path().segments.last().is_some_and(|s| s.ident == "test" || s.ident == "bench")
}

/// `#[cfg(test)]`, including `#[cfg(all(test, …))]`.
// @spec README#5.8.3
fn is_cfg_test(attr: &Attribute) -> bool {
    if !attr.path().is_ident("cfg") {
        return false;
    }
    match &attr.meta {
        Meta::List(list) => cfg_expr_is_test(list.tokens.clone()),
        _ => false,
    }
}

/// Evaluate a cfg predicate for "only compiled under test": `test`, `all(.., test, ..)`,
/// `any(test, test)`; `not(..)` and everything else is not test-only.
// @spec README#5.8.3
fn cfg_expr_is_test(tokens: TokenStream) -> bool {
    let tts: Vec<TokenTree> = tokens.into_iter().collect();
    let Some(TokenTree::Ident(head)) = tts.first() else { return false };
    let args = || -> Vec<TokenStream> {
        let Some(TokenTree::Group(g)) = tts.get(1) else { return Vec::new() };
        let mut parts = vec![TokenStream::new()];
        for tt in g.stream() {
            match &tt {
                TokenTree::Punct(p) if p.as_char() == ',' => parts.push(TokenStream::new()),
                _ => parts.last_mut().expect("non-empty").extend([tt]),
            }
        }
        parts.retain(|p| !p.is_empty());
        parts
    };
    match head.to_string().as_str() {
        "test" => tts.len() == 1,
        "all" => args().into_iter().any(cfg_expr_is_test),
        "any" => {
            let a = args();
            !a.is_empty() && a.into_iter().all(cfg_expr_is_test)
        }
        _ => false,
    }
}

// @spec README#5.8.3
fn line_of(span: Span) -> usize {
    span.start().line
}

struct Visitor<'a> {
    rel: &'a str,
    lines: &'a [&'a str],
    test_scope: bool,
    /// Enclosing impl self-type or trait name, for `Owner::method` display names.
    owner: Option<String>,
    out: Vec<FnRecord>,
}

impl Visitor<'_> {
    /// Comment lines (`//`, `///`, block comments) that belong to an item starting at `start`
    /// and whose signature is on `sig_line`: the contiguous comment block directly above the
    /// first attribute plus any comment lines interleaved with the attributes.
    // @spec README#5.8, README#5.8.3, README#5.8.4
    fn comments(&self, start: usize, sig_line: usize) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        let mut k = start.saturating_sub(1);
        while k >= 1 {
            let t = self.lines.get(k - 1).map_or("", |l| l.trim());
            let is_comment = (t.starts_with("//") && !t.starts_with("//!"))
                || t.starts_with("/*")
                || t.starts_with('*')
                || t.ends_with("*/");
            if !is_comment {
                break;
            }
            out.push((k, strip_comment_markers(t)));
            k -= 1;
        }
        out.reverse();
        for n in start..=sig_line {
            let t = self.lines.get(n - 1).map_or("", |l| l.trim());
            if t.starts_with("//") || t.starts_with("/*") {
                out.push((n, strip_comment_markers(t)));
            }
        }
        out
    }

    // @spec README#5.8.3, README#5.8.4
    fn record(&mut self, attrs: &[Attribute], vis: Option<&Visibility>, sig: &Signature) {
        let sig_line = line_of(sig.ident.span());
        let mut start = line_of(sig.fn_token.span).min(sig_line);
        for a in attrs {
            start = start.min(line_of(a.pound_token.spans[0]));
        }
        match vis {
            Some(Visibility::Public(p)) => start = start.min(line_of(p.span)),
            Some(Visibility::Restricted(r)) => start = start.min(line_of(r.pub_token.span)),
            _ => {}
        }
        if let Some(c) = &sig.constness {
            start = start.min(line_of(c.span));
        }
        if let Some(a) = &sig.asyncness {
            start = start.min(line_of(a.span));
        }
        let kind = if attrs.iter().any(is_test_attr) {
            Kind::Test
        } else if self.test_scope || attrs.iter().any(is_cfg_test) {
            Kind::TestHelper
        } else {
            Kind::Code
        };
        let name = match &self.owner {
            Some(o) => format!("{o}::{}", sig.ident),
            None => sig.ident.to_string(),
        };
        let tags = parse_tags(&self.comments(start, sig_line));
        self.out.push(FnRecord { file: self.rel.to_string(), line: sig_line, name, kind, lang: Lang::Rust, tags });
    }

    /// Run `f` with test scope widened by `attrs` (cfg(test) / #[test]) and the given owner.
    // @spec README#5.8.3
    fn scoped(&mut self, attrs: &[Attribute], owner: Option<Option<String>>, f: impl FnOnce(&mut Self)) {
        let saved_scope = self.test_scope;
        let saved_owner = self.owner.clone();
        if attrs.iter().any(|a| is_cfg_test(a) || is_test_attr(a)) {
            self.test_scope = true;
        }
        if let Some(o) = owner {
            self.owner = o;
        }
        f(self);
        self.test_scope = saved_scope;
        self.owner = saved_owner;
    }
}

/// Last path segment of an impl's self type (`impl<T> Foo<T>` → `Foo`).
// @spec README#5.8.3
fn type_name(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        syn::Type::Reference(r) => type_name(&r.elem),
        _ => None,
    }
}

impl<'ast> Visit<'ast> for Visitor<'_> {
    // @spec README#5.8.3
    fn visit_item_mod(&mut self, i: &'ast ItemMod) {
        self.scoped(&i.attrs, Some(None), |v| visit::visit_item_mod(v, i));
    }

    // @spec README#5.8.3, README#5.8.4
    fn visit_item_fn(&mut self, i: &'ast ItemFn) {
        self.record(&i.attrs, Some(&i.vis), &i.sig);
        self.scoped(&i.attrs, Some(None), |v| visit::visit_item_fn(v, i));
    }

    // @spec README#5.8.3
    fn visit_item_impl(&mut self, i: &'ast ItemImpl) {
        let owner = type_name(&i.self_ty);
        self.scoped(&i.attrs, Some(owner), |v| visit::visit_item_impl(v, i));
    }

    // @spec README#5.8.3, README#5.8.4
    fn visit_impl_item_fn(&mut self, i: &'ast ImplItemFn) {
        self.record(&i.attrs, Some(&i.vis), &i.sig);
        let owner = self.owner.clone();
        self.scoped(&i.attrs, Some(owner), |v| visit::visit_impl_item_fn(v, i));
    }

    // @spec README#5.8.3
    fn visit_item_trait(&mut self, i: &'ast ItemTrait) {
        let owner = Some(i.ident.to_string());
        self.scoped(&i.attrs, Some(owner), |v| visit::visit_item_trait(v, i));
    }

    // @spec README#5.8.3, README#5.8.4
    fn visit_trait_item_fn(&mut self, i: &'ast TraitItemFn) {
        if i.default.is_some() {
            self.record(&i.attrs, None, &i.sig);
        }
        let owner = self.owner.clone();
        self.scoped(&i.attrs, Some(owner), |v| visit::visit_trait_item_fn(v, i));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"//! crate docs
use x::y;

// @spec CAP-01#6
/// Docs.
#[inline]
pub fn free() {}

/// @spec CAP-01#7, CAP-01#8 trailing prose
pub(crate) const fn constant() -> u8 { 1 }

fn untagged() {
    // @spec CAP-01#9 tags the nested fn below, not its parent
    fn nested() {}
}

struct S;
impl S {
    // @spec CAP-01#10
    pub fn method(&self) {}
}
trait T {
    fn required(&self);
    // @spec CAP-01#11
    fn provided(&self) {}
}
impl T for S {
    #[allow(dead_code)]
    // @spec CAP-01#12
    fn required(&self) {}
}

let_is_not_here_but_a_macro! { fn hidden() {} }

#[cfg(test)]
mod tests {
    // @spec CAP-01#12.1
    #[test]
    fn a_test() {}

    fn helper() {}
}

#[cfg(all(test, unix))]
fn cfg_helper() {}

#[cfg(not(test))]
fn not_test() {}
"#;

    // @spec README#5.8.3, README#5.8.4, README#5.8
    #[test]
    fn classifies_every_fn_shape_and_reads_preceding_comments() {
        let scan = scan("crates/x/src/lib.rs", SRC);
        assert!(scan.errors.is_empty(), "{:?}", scan.errors);
        let got: Vec<(String, Kind, Vec<String>)> = scan
            .fns
            .iter()
            .map(|f| (f.name.clone(), f.kind, f.tags.iter().map(|t| t.id.clone()).collect()))
            .collect();
        let want: Vec<(&str, Kind, Vec<&str>)> = vec![
            ("free", Kind::Code, vec!["CAP-01#6"]),
            ("constant", Kind::Code, vec!["CAP-01#7", "CAP-01#8"]),
            ("untagged", Kind::Code, vec![]),
            ("nested", Kind::Code, vec!["CAP-01#9"]),
            ("S::method", Kind::Code, vec!["CAP-01#10"]),
            ("T::provided", Kind::Code, vec!["CAP-01#11"]),
            ("S::required", Kind::Code, vec!["CAP-01#12"]),
            ("a_test", Kind::Test, vec!["CAP-01#12.1"]),
            ("helper", Kind::TestHelper, vec![]),
            ("cfg_helper", Kind::TestHelper, vec![]),
            ("not_test", Kind::Code, vec![]),
        ];
        let want: Vec<(String, Kind, Vec<String>)> = want
            .into_iter()
            .map(|(n, k, t)| (n.to_string(), k, t.into_iter().map(String::from).collect()))
            .collect();
        assert_eq!(got, want);
        let free = &scan.fns[0];
        assert_eq!((free.line, free.tags[0].line), (7, 4));
    }

    // @spec README#5.8.3, README#5.8.4
    #[test]
    fn tests_dir_is_test_scope_and_parse_errors_are_e0() {
        let scan = scan("crates/x/tests/common/mod.rs", "pub fn load() {}\n#[test]\nfn t() {}\n");
        let kinds: Vec<Kind> = scan.fns.iter().map(|f| f.kind).collect();
        assert_eq!(kinds, vec![Kind::TestHelper, Kind::Test]);
        let bad = super::scan("crates/x/src/bad.rs", "fn broken( {\n");
        assert!(bad.fns.is_empty());
        assert_eq!(bad.errors.len(), 1);
        assert_eq!(bad.errors[0].rule, Rule::E0);
    }
}
