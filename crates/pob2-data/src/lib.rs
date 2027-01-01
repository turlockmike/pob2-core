//! pob2-data — the compiled Data Pack (CAP-01): binary container, symbol table, typed
//! entities, a pure in-memory loader with lookup indexes and deterministic search, and the
//! shared [`Diagnostic`] type (docs/specs/README.md §5.3).
//!
//! No GUI, network or filesystem access beyond [`Pack::open`]; collections are ordered
//! (`Vec`/`BTreeMap`) so serialization and hashing are deterministic (C2).

#![forbid(unsafe_code)]

pub mod diag;
pub mod edges;
pub mod format;
pub mod model;
pub mod pack;
pub mod sym;
pub mod text;
pub mod value;
pub mod writer;

pub use diag::{severity_counts, Diagnostic, Severity};
pub use edges::tree_edges;
pub use format::{HeaderMeta, PackError, PackHeader, PACK_SCHEMA_VERSION};
pub use pack::{Domain, Pack, SearchHit};
pub use sym::{Interner, Sym, SymbolTable};
pub use text::{fold_key, strip_markup};
pub use value::Value;
pub use writer::PackContents;
