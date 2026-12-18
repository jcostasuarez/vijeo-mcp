# Contributing to vijeo-mcp

Thanks for your interest in contributing to `vijeo-mcp`! By participating in this project, you agree to abide by the [Code of Conduct](CODE_OF_CONDUCT.md).

## What Can You Contribute?

- Bug reports with reproducible steps and offline test cases
- Fixes or improvements to the offline `.vdz` / `.SwxCF` engine (`vijeo-vdz`), validators, renderer, or MCP tools
- Support for additional Vijeo-Designer 6.x profiles (e.g., 6.2 / 6.4+)
- Documentation improvements and examples

## Prerequisites

- **Windows (x64)**
- **Rust (MSVC toolchain)** with both 64-bit and 32-bit targets:
  ```powershell
  rustup target add i686-pc-windows-msvc
  ```
- **Visual Studio Build Tools** (C++ desktop workload and Windows SDK)
- **Vijeo-Designer 6.3** (optional — only needed for live UI/build tests and `ScriptEngine.dll` integration tests; the full offline test suite runs without it)

## Workspace Layout

- `crates/vijeo-core` — domain models, capabilities, errors, and backend traits
- `crates/vijeo-dat` — `.dat` catalog reader/writer
- `crates/vijeo-vdz` — pure offline `.vdz` / `.SwxCF` engine, validator, SVG/PNG renderer, diff, and docs (zero Win32 dependencies)
- `crates/vijeo-ui` — Win32/OLE automation, clipboard, and process management
- `crates/vijeo-backend-vd63` — Vijeo-Designer 6.x backend and caching/orchestration
- `crates/vijeo-script-x86` — 32-bit COM bridge (`i686-pc-windows-msvc`) for `ScriptEngine.dll`
- `crates/vijeo-mcp` — MCP server (`stdio`), CLI (`--doctor`, `--bench`, `check`), resources, and prompts

## Development Workflow

1. Fork the repository and create a branch from `main`.
2. Make focused changes and add unit/integration tests where applicable (use the bundled starter project in `crates/vijeo-vdz/assets/seed_project.vdz` or synthetic in-memory fixtures).
3. Run formatting, linting, and tests before opening a pull request:
   ```powershell
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
   If you have Vijeo-Designer 6.3 installed and changed online/build behavior, also run the live suite:
   ```powershell
   cargo test --workspace --features vijeo-backend-vd63/live-vijeo,vijeo-mcp/live-vijeo -- --test-threads=1
   ```
4. Open a pull request using the repository's PR template and describe how you verified your changes.

## Privacy, Licensing, and Safety Rules

- **Never commit or attach client projects** (`.vdz`, `.SwxCF`, `.vxml`, `.zdat`, `.vdat`), plant IP addresses, credentials, or personal workstation paths.
- **Never commit proprietary vendor material** (Schneider Electric binaries, type library dumps, documentation excerpts, or installation files).
- **Preserve safety boundaries**: `vijeo-mcp` must never open or overwrite projects inside `Vijeo-Manager` (except its own temporary folders) or add HMI/PLC download/transfer capabilities.
- Keep `crates/vijeo-vdz` free of Win32 / UI dependencies so offline tools remain fast and deterministic.

## Reporting Security Issues

Please do not report security vulnerabilities through public issues. Follow the instructions in [SECURITY.md](SECURITY.md).
