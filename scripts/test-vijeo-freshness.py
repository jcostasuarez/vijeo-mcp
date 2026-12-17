"""Read-only parity check for communication evidence in a local VDZ.

Pass --expect 99206 99213 to pin the expected warning codes, or --expect
with no codes for a fixture expected to be clean. The project stays local.
"""
import argparse
import hashlib
import json
import runpy
import tempfile
from pathlib import Path

Server = runpy.run_path(str(Path(__file__).with_name("test-vijeo-lab.py")))["Server"]


def audit(server, project):
    source = str(project.resolve(strict=True))
    offline = server.call("project_validate_offline", path=source)
    structural = server.call("vdz_validate", path=source, include_scripts=True)
    prefix = "[MCP] [Communication freshness] "

    def relevant(row):
        return 99200 <= (row.get("code") or 0) <= 99214

    first = sorted((m["code"], m["text"].removeprefix(prefix))
                   for m in offline["messages"] if relevant(m))
    second = []
    for item in structural["diagnostics"]:
        if not relevant(item):
            continue
        if (item["rule"], item["location"], item["severity"]) != (
                "communication_freshness", "Communication freshness", "warning"):
            raise AssertionError(f"Unexpected classification: {item}")
        second.append((item["code"], item["message"].removeprefix("[MCP] ")))
    if first != sorted(second):
        raise AssertionError(f"Different communication diagnostics: {first} vs {second}")
    return dict(project=project.name, diagnostics=first,
                offline_errors=offline["errors"], structural_errors=structural["errors"])


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("--profile", choices=["release", "debug"], default="release")
    parser.add_argument("--expect", type=int, nargs="*")
    args = parser.parse_args()
    before = digest(args.project)
    with tempfile.TemporaryDirectory(prefix="vijeo-freshness-") as folder:
        server = Server(Path(folder), args.profile)
        try:
            server.send("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                           clientInfo=dict(name="freshness-test", version="1")))
            server.send("notifications/initialized", {}, notification=True)
            result = audit(server, args.project)
        finally:
            server.close()
            if before != digest(args.project):
                raise AssertionError("Input VDZ changed during validation")
    print(json.dumps(dict(result, sha256=before), indent=2))
    if result["offline_errors"] or result["structural_errors"]:
        raise AssertionError("At least one validator reported errors")
    actual = [code for code, _ in result["diagnostics"]]
    if args.expect is not None and actual != sorted(args.expect):
        raise AssertionError(f"Expected {args.expect}, received {actual}")


if __name__ == "__main__":
    main()
