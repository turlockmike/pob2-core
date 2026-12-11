//! Interned strings. A [`Sym`] is an index into the pack's [`SymbolTable`]; ids are assigned
//! in first-use order by the compiler, which processes its input in sorted order, so the
//! table is deterministic for a given Raw IR.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Interned string id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Sym(pub u32);

/// Compact string table: one UTF-8 blob plus end offsets.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SymbolTable {
    blob: String,
    ends: Vec<u32>,
}

impl SymbolTable {
    pub fn len(&self) -> usize {
        self.ends.len()
    }
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }
    /// Resolve a symbol. Out-of-range ids (only possible in a corrupt pack) resolve to "".
    pub fn get(&self, s: Sym) -> &str {
        let i = s.0 as usize;
        if i >= self.ends.len() {
            return "";
        }
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        let end = self.ends[i] as usize;
        self.blob.get(start..end).unwrap_or("")
    }
    pub fn opt(&self, s: Option<Sym>) -> Option<&str> {
        s.map(|s| self.get(s))
    }
    /// Validate offsets (monotonic, inside the blob, on char boundaries).
    pub fn validate(&self) -> Result<(), String> {
        let mut prev = 0usize;
        for (i, &e) in self.ends.iter().enumerate() {
            let e = e as usize;
            if e < prev || e > self.blob.len() || !self.blob.is_char_boundary(e) {
                return Err(format!("symbol {i} has an invalid end offset {e}"));
            }
            prev = e;
        }
        Ok(())
    }
    pub fn blob_len(&self) -> usize {
        self.blob.len()
    }
}

/// Builder used by the pack compiler.
#[derive(Debug, Default)]
pub struct Interner {
    map: BTreeMap<String, Sym>,
    table: SymbolTable,
}

impl Interner {
    pub fn new() -> Self {
        Self::default()
    }
    /// Seed an interner from an existing [`SymbolTable`], preserving all existing [`Sym`] IDs.
    pub fn from_table(table: SymbolTable) -> Self {
        let mut map = BTreeMap::new();
        for idx in 0..table.len() {
            let sym = Sym(idx as u32);
            map.insert(table.get(sym).to_owned(), sym);
        }
        Self { map, table }
    }
    pub fn intern(&mut self, s: &str) -> Sym {
        if let Some(&id) = self.map.get(s) {
            return id;
        }
        let id = Sym(self.table.ends.len() as u32);
        self.table.blob.push_str(s);
        self.table.ends.push(self.table.blob.len() as u32);
        self.map.insert(s.to_owned(), id);
        id
    }
    pub fn get(&self, s: Sym) -> &str {
        self.table.get(s)
    }
    pub fn lookup(&self, s: &str) -> Option<Sym> {
        self.map.get(s).copied()
    }
    pub fn len(&self) -> usize {
        self.table.len()
    }
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }
    pub fn table(&self) -> &SymbolTable {
        &self.table
    }
    pub fn finish(self) -> SymbolTable {
        self.table
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_roundtrip() {
        let mut i = Interner::new();
        let a = i.intern("alpha");
        let b = i.intern("βeta");
        assert_eq!(i.intern("alpha"), a);
        let t = i.finish();
        assert_eq!(t.get(a), "alpha");
        assert_eq!(t.get(b), "βeta");
        assert_eq!(t.get(Sym(99)), "");
        t.validate().unwrap();
    }

    #[test]
    fn from_table_preserves_existing_syms() {
        let mut i = Interner::new();
        let a = i.intern("alpha");
        let b = i.intern("beta");
        let mut resumed = Interner::from_table(i.finish());
        assert_eq!(resumed.intern("alpha"), a);
        assert_eq!(resumed.intern("beta"), b);
        let c = resumed.intern("gamma");
        assert_eq!(c, Sym(2));
        let t = resumed.finish();
        assert_eq!(t.get(a), "alpha");
        assert_eq!(t.get(b), "beta");
        assert_eq!(t.get(c), "gamma");
        t.validate().unwrap();
    }
}
