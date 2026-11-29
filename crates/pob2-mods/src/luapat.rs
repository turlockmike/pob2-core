//! Lua 5.1 / LuaJIT pattern matching (`string.find` semantics), ported from `lstrlib.c` so the
//! PoB2 rule patterns in `parser-rules.json` behave bit-identically (CAP-03 §6.2): anchors,
//! captures (incl. position captures), classes `%a %c %d %l %p %s %u %w %x %z` and their
//! complements, sets with ranges, quantifiers `* + - ?`, back-references `%1`–`%9`, balanced
//! matches `%bxy` and frontiers `%f[set]`. Matching is bytewise in the C locale, like LuaJIT.

/// One capture result: a substring (byte range) or a position capture `()` (1-based index).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Str(usize, usize),
    Pos(usize),
}

/// A successful `find`: 0-based start, exclusive end, and the captures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub start: usize,
    pub end: usize,
    pub caps: Vec<Cap>,
}

/// Malformed pattern (Lua would raise an error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternError(pub &'static str);

const CAP_UNFINISHED: isize = -1;
const CAP_POSITION: isize = -2;
const MAX_DEPTH: usize = 200;
const SPECIALS: &[u8] = b"^$*+?.([%-";

struct State<'a> {
    src: &'a [u8],
    pat: &'a [u8],
    caps: Vec<(usize, isize)>,
    depth: usize,
}

/// C-locale character class test (`match_class` in lstrlib.c).
// @spec CAP-03#6.2
fn match_class(c: u8, cl: u8) -> bool {
    let res = match cl.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c.is_ascii_control(),
        b'd' => c.is_ascii_digit(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        b's' => matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'),
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        b'z' => c == 0,
        _ => return cl == c,
    };
    if cl.is_ascii_uppercase() {
        !res
    } else {
        res
    }
}

impl<'a> State<'a> {
    /// Index just past the single-char class starting at `p`.
    // @spec CAP-03#6.2
    fn class_end(&self, mut p: usize) -> Result<usize, PatternError> {
        let c = self.pat[p];
        p += 1;
        if c == b'%' {
            if p >= self.pat.len() {
                return Err(PatternError("malformed pattern (ends with '%')"));
            }
            return Ok(p + 1);
        }
        if c == b'[' {
            if self.pat.get(p) == Some(&b'^') {
                p += 1;
            }
            loop {
                if p >= self.pat.len() {
                    return Err(PatternError("malformed pattern (missing ']')"));
                }
                let cc = self.pat[p];
                p += 1;
                if cc == b'%' && p < self.pat.len() {
                    p += 1;
                }
                if self.pat.get(p) == Some(&b']') {
                    break;
                }
                if p >= self.pat.len() {
                    return Err(PatternError("malformed pattern (missing ']')"));
                }
            }
            return Ok(p + 1);
        }
        Ok(p)
    }

    /// `[set]` membership; `p` at `[`, `ec` at the closing `]`.
    // @spec CAP-03#6.2
    fn match_bracket(&self, c: u8, mut p: usize, ec: usize) -> bool {
        let mut sig = true;
        if self.pat[p + 1] == b'^' {
            sig = false;
            p += 1;
        }
        p += 1;
        while p < ec {
            if self.pat[p] == b'%' {
                p += 1;
                if match_class(c, self.pat[p]) {
                    return sig;
                }
            } else if self.pat.get(p + 1) == Some(&b'-') && p + 2 < ec {
                if self.pat[p] <= c && c <= self.pat[p + 2] {
                    return sig;
                }
                p += 2;
            } else if self.pat[p] == c {
                return sig;
            }
            p += 1;
        }
        !sig
    }

    // @spec CAP-03#6.2
    fn single_match(&self, s: usize, p: usize, ep: usize) -> bool {
        let Some(&c) = self.src.get(s) else { return false };
        match self.pat[p] {
            b'.' => true,
            b'%' => match_class(c, self.pat[p + 1]),
            b'[' => self.match_bracket(c, p, ep - 1),
            pc => pc == c,
        }
    }

    // @spec CAP-03#6.2
    fn do_match(&mut self, s: usize, p: usize) -> Result<Option<usize>, PatternError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(PatternError("pattern too complex"));
        }
        let r = self.match_inner(s, p);
        self.depth -= 1;
        r
    }

    // @spec CAP-03#6.2
    fn match_inner(&mut self, mut s: usize, mut p: usize) -> Result<Option<usize>, PatternError> {
        loop {
            if p >= self.pat.len() {
                return Ok(Some(s));
            }
            match self.pat[p] {
                b'(' => {
                    return if self.pat.get(p + 1) == Some(&b')') {
                        self.start_capture(s, p + 2, CAP_POSITION)
                    } else {
                        self.start_capture(s, p + 1, CAP_UNFINISHED)
                    };
                }
                b')' => return self.end_capture(s, p + 1),
                b'%' if self.pat.get(p + 1) == Some(&b'b') => {
                    match self.match_balance(s, p + 2)? {
                        Some(ns) => {
                            s = ns;
                            p += 4;
                            continue;
                        }
                        None => return Ok(None),
                    }
                }
                b'%' if self.pat.get(p + 1) == Some(&b'f') => {
                    p += 2;
                    if self.pat.get(p) != Some(&b'[') {
                        return Err(PatternError("missing '[' after '%f' in pattern"));
                    }
                    let ep = self.class_end(p)?;
                    let prev = if s == 0 { 0 } else { self.src[s - 1] };
                    let cur = self.src.get(s).copied().unwrap_or(0);
                    if !self.match_bracket(prev, p, ep - 1) && self.match_bracket(cur, p, ep - 1) {
                        p = ep;
                        continue;
                    }
                    return Ok(None);
                }
                b'%' if self.pat.get(p + 1).is_some_and(u8::is_ascii_digit) => {
                    match self.match_capture(s, self.pat[p + 1])? {
                        Some(ns) => {
                            s = ns;
                            p += 2;
                            continue;
                        }
                        None => return Ok(None),
                    }
                }
                b'$' if p + 1 == self.pat.len() => {
                    return Ok(if s == self.src.len() { Some(s) } else { None });
                }
                _ => {}
            }
            let ep = self.class_end(p)?;
            let m = self.single_match(s, p, ep);
            match self.pat.get(ep) {
                Some(b'?') => {
                    if m {
                        if let Some(r) = self.do_match(s + 1, ep + 1)? {
                            return Ok(Some(r));
                        }
                    }
                    p = ep + 1;
                }
                Some(b'*') => return self.max_expand(s, p, ep),
                Some(b'+') => return if m { self.max_expand(s + 1, p, ep) } else { Ok(None) },
                Some(b'-') => return self.min_expand(s, p, ep),
                _ => {
                    if !m {
                        return Ok(None);
                    }
                    s += 1;
                    p = ep;
                }
            }
        }
    }

    // @spec CAP-03#6.2
    fn max_expand(&mut self, s: usize, p: usize, ep: usize) -> Result<Option<usize>, PatternError> {
        let mut i = 0usize;
        while self.single_match(s + i, p, ep) {
            i += 1;
        }
        loop {
            if let Some(r) = self.do_match(s + i, ep + 1)? {
                return Ok(Some(r));
            }
            if i == 0 {
                return Ok(None);
            }
            i -= 1;
        }
    }

    // @spec CAP-03#6.2
    fn min_expand(&mut self, mut s: usize, p: usize, ep: usize) -> Result<Option<usize>, PatternError> {
        loop {
            if let Some(r) = self.do_match(s, ep + 1)? {
                return Ok(Some(r));
            }
            if self.single_match(s, p, ep) {
                s += 1;
            } else {
                return Ok(None);
            }
        }
    }

    // @spec CAP-03#6.2
    fn start_capture(&mut self, s: usize, p: usize, what: isize) -> Result<Option<usize>, PatternError> {
        self.caps.push((s, what));
        let r = self.do_match(s, p)?;
        if r.is_none() {
            self.caps.pop();
        }
        Ok(r)
    }

    // @spec CAP-03#6.2
    fn end_capture(&mut self, s: usize, p: usize) -> Result<Option<usize>, PatternError> {
        let l = self
            .caps
            .iter()
            .rposition(|c| c.1 == CAP_UNFINISHED)
            .ok_or(PatternError("invalid pattern capture"))?;
        self.caps[l].1 = (s - self.caps[l].0) as isize;
        let r = self.do_match(s, p)?;
        if r.is_none() {
            self.caps[l].1 = CAP_UNFINISHED;
        }
        Ok(r)
    }

    // @spec CAP-03#6.2
    fn match_balance(&self, s: usize, p: usize) -> Result<Option<usize>, PatternError> {
        if p + 1 >= self.pat.len() {
            return Err(PatternError("unbalanced pattern"));
        }
        let (b, e) = (self.pat[p], self.pat[p + 1]);
        if self.src.get(s) != Some(&b) {
            return Ok(None);
        }
        let mut cont = 1;
        let mut i = s + 1;
        while i < self.src.len() {
            let c = self.src[i];
            if c == e {
                cont -= 1;
                if cont == 0 {
                    return Ok(Some(i + 1));
                }
            } else if c == b {
                cont += 1;
            }
            i += 1;
        }
        Ok(None)
    }

    // @spec CAP-03#6.2
    fn match_capture(&self, s: usize, d: u8) -> Result<Option<usize>, PatternError> {
        let l = usize::from(d).checked_sub(usize::from(b'1')).ok_or(PatternError("invalid capture index"))?;
        let &(start, len) = self.caps.get(l).ok_or(PatternError("invalid capture index"))?;
        if len == CAP_UNFINISHED {
            return Err(PatternError("invalid capture index"));
        }
        if len < 0 {
            return Ok(None); // position capture: (size_t)-2 never fits in C
        }
        let len = len as usize;
        if self.src.len() - s >= len && self.src[start..start + len] == self.src[s..s + len] {
            Ok(Some(s + len))
        } else {
            Ok(None)
        }
    }
}

/// Plain substring search (`string.find(s, p, init, true)`).
// @spec CAP-03#6.2
pub fn find_plain(src: &[u8], pat: &[u8], init: usize) -> Option<usize> {
    if pat.is_empty() {
        return (init <= src.len()).then_some(init);
    }
    if pat.len() > src.len() {
        return None;
    }
    let first = pat[0];
    let last = src.len() - pat.len();
    let mut i = init;
    while i <= last {
        if src[i] == first && &src[i..i + pat.len()] == pat {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// `true` when the pattern has no magic characters (Lua then does a plain search).
// @spec CAP-03#6.2
pub fn is_plain(pat: &[u8]) -> bool {
    !pat.iter().any(|c| SPECIALS.contains(c))
}

/// `string.find(src, pat, init + 1)`: first match at or after byte offset `init`.
// @spec CAP-03#6.2
pub fn find(src: &[u8], pat: &[u8], init: usize) -> Result<Option<Found>, PatternError> {
    if init > src.len() {
        return Ok(None);
    }
    if is_plain(pat) {
        return Ok(find_plain(src, pat, init).map(|s| Found { start: s, end: s + pat.len(), caps: Vec::new() }));
    }
    find_impl(src, pat, init, None)
}

/// Lua's `str_find_aux` loop; `first` (when known) skips offsets whose byte cannot start a match.
// @spec CAP-03#6.2
fn find_impl(src: &[u8], pat: &[u8], init: usize, first: Option<&[u64; 4]>) -> Result<Option<Found>, PatternError> {
    let anchor = pat.first() == Some(&b'^');
    let p0 = usize::from(anchor);
    let mut st = State { src, pat, caps: Vec::new(), depth: 0 };
    let mut s1 = init;
    loop {
        let viable = match first {
            Some(fs) => s1 < src.len() && byte_set_has(fs, src[s1]),
            None => true,
        };
        if viable {
            st.caps.clear();
            st.depth = 0;
            if let Some(e) = st.do_match(s1, p0)? {
                let mut caps = Vec::with_capacity(st.caps.len());
                for &(start, len) in &st.caps {
                    caps.push(match len {
                        CAP_POSITION => Cap::Pos(start + 1),
                        CAP_UNFINISHED => return Err(PatternError("unfinished capture")),
                        l => Cap::Str(start, start + l as usize),
                    });
                }
                return Ok(Some(Found { start: s1, end: e, caps }));
            }
        }
        s1 += 1;
        if anchor || s1 > src.len() {
            return Ok(None);
        }
    }
}

/// A pattern prepared for repeated `find` calls: plain/anchored flags plus the 256-bit set of
/// bytes the first (mandatory, single-char) pattern item can match, so impossible start offsets
/// are skipped without entering the matcher. Results are identical to [`find`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compiled {
    pub src: Vec<u8>,
    plain: bool,
    first: Option<[u64; 4]>,
}

impl Compiled {
    /// Prepare `pat`; `force_plain` mirrors `string.find(s, p, 1, true)`.
    // @spec CAP-03#6.2
    pub fn new(pat: &[u8], force_plain: bool) -> Compiled {
        let plain = force_plain || is_plain(pat);
        let anchored = !plain && pat.first() == Some(&b'^');
        let first = if plain { pat.first().map(|&c| single_byte_set(c)) } else { first_set(pat, usize::from(anchored)) };
        Compiled { src: pat.to_vec(), plain, first }
    }

    /// Reconstruct a prepared pattern from precomputed `(plain, first)` parts (binary rule load).
    // @spec CAP-03#6.2
    pub fn from_parts(src: Vec<u8>, plain: bool, first: Option<[u64; 4]>) -> Compiled {
        Compiled { src, plain, first }
    }

    /// Precomputed `(plain, first)` parts for binary rule serialization.
    // @spec CAP-03#6.2
    pub fn parts(&self) -> (bool, Option<[u64; 4]>) {
        (self.plain, self.first)
    }

    /// `string.find(src, pat, 1[, plain])`.
    // @spec CAP-03#6.2
    pub fn find(&self, src: &[u8]) -> Result<Option<Found>, PatternError> {
        if self.plain {
            return Ok(find_plain(src, &self.src, 0).map(|s| Found { start: s, end: s + self.src.len(), caps: Vec::new() }));
        }
        find_impl(src, &self.src, 0, self.first.as_ref())
    }
}

/// Test membership in a 256-bit byte set.
// @spec CAP-03#6.2
#[inline]
fn byte_set_has(bits: &[u64; 4], b: u8) -> bool {
    (bits[(b >> 6) as usize] & (1u64 << (b & 63))) != 0
}

/// 256-bit byte set with a single byte set.
// @spec CAP-03#6.2
#[inline]
fn single_byte_set(c: u8) -> [u64; 4] {
    let mut t = [0u64; 4];
    t[(c >> 6) as usize] = 1u64 << (c & 63);
    t
}

/// 256-bit byte predicate table.
// @spec CAP-03#6.2
fn byte_set(f: impl Fn(u8) -> bool) -> [u64; 4] {
    let mut t = [0u64; 4];
    for b in 0u8..=255 {
        if f(b) {
            t[(b >> 6) as usize] |= 1u64 << (b & 63);
        }
    }
    t
}

/// First-item byte set when the pattern's first item (after skipping capture openers) is a
/// mandatory single-character class; `None` when no safe prefilter exists.
// @spec CAP-03#6.2
fn first_set(pat: &[u8], mut p: usize) -> Option<[u64; 4]> {
    while pat.get(p) == Some(&b'(') {
        p += if pat.get(p + 1) == Some(&b')') { 2 } else { 1 };
    }
    let c = *pat.get(p)?;
    if c == b')' || (c == b'$' && p + 1 == pat.len()) {
        return None;
    }
    if c == b'%' && matches!(pat.get(p + 1), Some(b'b' | b'f') | Some(b'0'..=b'9')) {
        return None;
    }
    let st = State { src: &[], pat, caps: Vec::new(), depth: 0 };
    let ep = st.class_end(p).ok()?;
    if matches!(pat.get(ep), Some(b'*' | b'?' | b'-')) {
        return None;
    }
    Some(byte_set(|b| {
        let one = [b];
        let s1 = State { src: &one, pat, caps: Vec::new(), depth: 0 };
        s1.single_match(0, p, ep)
    }))
}

/// ASCII lower-casing exactly like LuaJIT's `string.lower` in the C locale.
// @spec CAP-03#6.2, CAP-03#8
pub fn lower(s: &[u8]) -> Vec<u8> {
    s.iter().map(u8::to_ascii_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-03#6.2
    fn caps_str(src: &str, pat: &str) -> Option<(usize, usize, Vec<String>)> {
        let f = find(src.as_bytes(), pat.as_bytes(), 0).unwrap()?;
        let caps = f
            .caps
            .iter()
            .map(|c| match *c {
                Cap::Str(a, b) => src[a..b].to_string(),
                Cap::Pos(p) => format!("@{p}"),
            })
            .collect();
        Some((f.start + 1, f.end, caps))
    }

    // @spec CAP-03#6.2
    #[test]
    fn lua_find_semantics_match_lstrlib() {
        // anchored / unanchored, captures, classes
        assert_eq!(caps_str("10% increased life", "^(%d+)%% increased"), Some((1, 13, vec!["10".into()])));
        assert_eq!(caps_str("x 10% increased", "^(%d+)%% increased"), None);
        assert_eq!(caps_str("adds 3 to 7 fire damage", "adds (%d+) to (%d+) (%a+) damage").unwrap().2, vec!["3", "7", "fire"]);
        // lazy and optional quantifiers
        assert_eq!(caps_str("regenerate 2 life per second", "^regenerate ([%d%.]+) (.-) per second").unwrap().2, vec!["2", "life"]);
        assert_eq!(caps_str("chance", "^a? ?chance").unwrap().1, 6);
        assert_eq!(caps_str("+1.5% to", "^([%+%-][%d%.]+)%%? to").unwrap().2, vec!["+1.5"]);
        // sets: negation, ranges, literal ']' first, class inside set
        assert!(caps_str("abc", "[^%d]+").is_some());
        assert_eq!(caps_str("x]y", "[]]").unwrap().0, 2);
        assert_eq!(caps_str("for each", "[fp][oe]r ?e?a?c?h?").unwrap().1, 8);
        assert_eq!(caps_str("a-b", "[a%-]+").unwrap().1, 2);
        // position capture, back-reference, balance, frontier
        assert_eq!(caps_str("hello", "()ll()").unwrap().2, vec!["@3", "@5"]);
        assert_eq!(caps_str("abab", "(ab)%1").unwrap().1, 4);
        assert_eq!(caps_str("x(a(b)c)y", "%b()").unwrap(), (2, 8, vec![]));
        assert_eq!(caps_str("the cat", "%f[%a]cat").unwrap().0, 5);
        assert!(caps_str("bobcat", "%f[%a]cat").is_none());
        // `$` anchors only at the end of the pattern; `.` matches newlines
        assert!(caps_str("a$b", "a$b").is_some());
        assert!(caps_str("ab\ncd", "^ab.cd$").is_some());
        // empty match at end of subject, plain search
        assert_eq!(find(b"abc", b"x*$", 0).unwrap().unwrap().start, 3);
        assert_eq!(find_plain(b"maximum life", b"life", 0), Some(8));
        assert!(is_plain(b"life") && !is_plain(b"(%d+)"));
        assert_eq!(lower(b"Life ES"), b"life es".to_vec());
        // malformed patterns error like Lua instead of panicking
        assert!(find(b"abc", b"[a", 0).is_err());
        assert!(find(b"abc", b"a%", 0).is_err());
        assert!(find(b"abc", b"(a", 0).is_err());
        // upper-case classes complement (LuaJIT: ("a"):find("%P") == 1, ("!"):find("%P") == nil)
        assert!(match_class(b'!', b'p') && match_class(b'a', b'P') && !match_class(b'!', b'P') && match_class(0, b'z'));
        assert!(match_class(b'F', b'x') && match_class(0x0b, b's') && match_class(7, b'c'));
    }
}
