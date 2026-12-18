# Security Policy

## Supported Versions

Security fixes are provided for the latest minor release on the `1.x` line:

| Version | Supported |
| ------- | --------- |
| 1.0.x   | Yes       |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through [GitHub Private Vulnerability Reporting](https://github.com/jcostasuarez/vijeo-mcp/security/advisories/new) for this repository.

When submitting a report, please include:

- A clear description of the vulnerability and its potential impact
- Steps to reproduce or a minimal proof of concept (using synthetic/non-confidential data — do not include real plant projects or credentials)
- The affected `vijeo-mcp` version (`vijeo-mcp.exe --version`) and environment details

You can expect an initial acknowledgment within 5 business days and status updates as the issue is triaged and fixed.

## Scope and Industrial Safety Notes

`vijeo-mcp` operates locally over `stdio` as an MCP server on Windows and reads/writes Vijeo-Designer `.vdz` / `.SwxCF` project files.

- **Protected paths**: `vijeo-mcp` enforces write protection on `Vijeo-Manager` directories, Vijeo-Designer installation directories, and any `--protect` directories. Bypassing these path guards, causing arbitrary file overwrite outside intended destinations, or triggering unintended command/process execution is in scope for security reports.
- **No device transfer**: `vijeo-mcp` does not implement HMI/PLC download or runtime transfer tools.
- **Verification before plant deployment**: Offline validation, simulation, and automated edits are engineering aids and cannot certify machine safety. Always keep unmodified backups, review changes in Vijeo-Designer, run a full native `Build All`, and test on an isolated target before deploying to production equipment.
