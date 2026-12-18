## Summary

<!-- Briefly describe what this PR changes and why. -->

## Type of Change

- [ ] Bug fix (non-breaking change fixing an issue)
- [ ] New feature / MCP tool / validation rule
- [ ] Refactor or performance improvement
- [ ] Documentation / repository hygiene

## Verification

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] Live Vijeo-Designer 6.3 tests (if online/build/script behavior changed)

## Checklist

- [ ] Changes keep `crates/vijeo-vdz` free of Win32 / UI dependencies
- [ ] No confidential client `.vdz`/`.SwxCF` files, plant IPs, credentials, or proprietary Schneider Electric files are included
- [ ] Documentation (`README.md`, `CHANGELOG.md`) updated if user-facing behavior changed
