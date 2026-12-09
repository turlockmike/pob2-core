## Summary

<!-- Describe what changed and why. -->

## Checklist

- [ ] `cargo lint` passes with 0 warnings
- [ ] `cargo check-wasm` passes cleanly
- [ ] `bash tools/ci/test-no-pack.sh` (and `cargo parity` / `cargo coverage` if pack-dependent logic changed) passes
- [ ] New PoE2 mechanics or intentional PoB2 oracle diffs are documented in `docs/divergences.json`
- [ ] `README.md`, `docs/PERFORMANCE.md`, or `docs/ACCURACY.md` updated if user-facing behavior or numbers changed
