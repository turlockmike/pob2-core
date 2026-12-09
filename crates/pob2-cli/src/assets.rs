//! The CAP-13 M0 UI bundle (ui/dist), embedded at compile time with feature `ui` (default).
//! Without the feature the table is empty and `pob2 ui` reports that the UI is not built in.

/// `(path, content type, bytes)`.
pub type Asset = (&'static str, &'static str, &'static [u8]);

#[cfg(feature = "ui")]
pub const ASSETS: &[Asset] = &[
    ("/index.html", "text/html; charset=utf-8", include_bytes!("../../../ui/dist/index.html")),
    ("/app.js", "text/javascript; charset=utf-8", include_bytes!("../../../ui/dist/app.js")),
    ("/sdk.js", "text/javascript; charset=utf-8", include_bytes!("../../../ui/dist/sdk.js")),
    ("/styles.css", "text/css; charset=utf-8", include_bytes!("../../../ui/dist/styles.css")),
];

#[cfg(not(feature = "ui"))]
pub const ASSETS: &[Asset] = &[];

/// True when this binary embeds the UI.
pub const fn ui_enabled() -> bool {
    cfg!(feature = "ui")
}

/// Asset for a request path (`/` ⇒ `/index.html`).
pub fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    let p = if path == "/" { "/index.html" } else { path };
    ASSETS.iter().find(|(name, _, _)| *name == p).map(|(_, ct, b)| (*ct, *b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "ui")]
    #[test]
    fn bundle_is_embedded() {
        let (ct, html) = asset("/").unwrap();
        assert!(ct.starts_with("text/html"));
        assert!(std::str::from_utf8(html).unwrap().contains("app.js"));
        for p in ["/app.js", "/sdk.js", "/styles.css"] {
            assert!(!asset(p).unwrap().1.is_empty(), "{p}");
        }
        assert!(asset("/../Cargo.toml").is_none());
    }

    #[cfg(not(feature = "ui"))]
    #[test]
    fn no_assets_without_feature() {
        assert!(ASSETS.is_empty());
        assert!(asset("/").is_none());
        assert!(!ui_enabled());
    }
}
