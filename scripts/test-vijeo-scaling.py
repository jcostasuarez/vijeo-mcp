"""Compare six external numeric types with Designer on a disposable Modbus fixture.

The offline test uses the project copy in the reference corpus. --import-csv
uses Designer's Import Variables on a second set of names in the copy. It
doesn't start a simulation, connect to equipment or transfer a project.
"""
import argparse
import csv
import hashlib
import io
from pathlib import Path
import runpy
import tempfile


LAB = runpy.run_path(str(Path(__file__).with_name("test-vijeo-lab.py")))
SOURCE = LAB["ROOT"] / "docs/reference/vd-6.3/corpus/McpCarpetas.vdz"
SOURCE_HASH = "41d96e029bb91d03b8631e36031ed53f02d3b359aa50c531dc17a90803da0589"
TAGS = {"INT": "%MW201", "UINT": "%MW202", "DINT": "%MD204", "UDINT": "%MD206",
        "Integer": "%MW208", "REAL": "%MF210"}
EQUIPMENT = "TestEquipment"
INTERNAL = "ModbusEquipment01SG04"


def verify_csv(server, path, prefix):
    raw = server.call("vdz_variable_export_csv", path=str(path), prefix=prefix)["csv_text"]
    rows = list(csv.DictReader(io.StringIO(raw.split("\n", 1)[1])))
    if len(rows) != len(TAGS) or {row["Name"] for row in rows} != {prefix + ty for ty in TAGS}:
        raise RuntimeError("Unexpected set of exported names")
    for row in rows:
        ty = row["Name"][len(prefix):]
        if (row["Data Type"], row["Device Address"], row["Scan Group"]) != (ty, TAGS[ty], EQUIPMENT):
            raise RuntimeError(f"Equipment, type or address changed on {prefix}{ty}")
        if row["DataScaling"] != "Enable" or [float(row[k]) for k in ("RawMin", "RawMax", "ScaledMin", "ScaledMax")] != [10, 4095, 5, 1000]:
            raise RuntimeError(f"Scaling changed on {prefix}{ty}")
    return raw


def check(server, folder, native):
    dest = folder / "Scaled.vdz"
    equipment = dict(step="equipment_add", driver="ModbusTCP", name=EQUIPMENT, ip="192.0.2.25",
                     port=502, unit_id=1, scan_group_name=INTERNAL)
    scaling = dict(enabled=True, raw_min=10, raw_max=4095, scaled_min=5, scaled_max=1000)
    tags = [dict(op="add", name="Lab" + ty, data_type=ty, source="External", address=addr,
                 scan_group=INTERNAL if i % 2 else EQUIPMENT, data_scaling=scaling)
            for i, (ty, addr) in enumerate(TAGS.items())]
    # The reference project has unrelated findings. Check the new rules separately.
    server.call("vdz_batch", path=str(SOURCE), save_as=str(dest), overwrite=False,
                steps=[equipment, dict(step="variables", operations=tags)], validate_after=False)
    raw = verify_csv(server, dest, "Lab")
    for tool in ("vdz_validate", "project_validate_offline"):
        report = server.call(tool, path=str(dest))
        findings = report.get("diagnostics", report.get("messages", []))
        if any(str(m.get("code")) in {"99029", "99030"} for m in findings):
            raise RuntimeError(f"{tool} flagged the new variables")
    for key, value in (("raw_max", 10), ("raw_max", 0), ("scaled_max", 0.5)):
        invalid = folder / f"Rejected-{key}-{value}.vdz"
        op = dict(tags[0], name="Rejected", data_scaling=dict(scaling, **{key: value}))
        try:
            server.call("vdz_batch", path=str(dest), save_as=str(invalid), overwrite=False,
                        steps=[dict(step="variables", operations=[op])], validate_after=False)
        except RuntimeError as e:
            if invalid.exists() or not any(t in str(e) for t in ("whole INT", "raw_max")):
                raise
        else:
            raise RuntimeError(f"Accepted {key}={value}")
    if native:
        variables = folder / "Reference.csv"
        variables.write_bytes(raw.replace("Variable,Lab", "Variable,Ref").encode("ascii"))
        saved = folder / "Imported.vdz"
        project = server.call("project_open", path=str(dest))
        try:
            result = server.call("variables_import", project=project["id"], csv=str(variables),
                                 replace_existing=False)
            if result.get("imported") != len(tags):
                raise RuntimeError(f"Native variable import failed {result}")
            server.call("project_save", project=project["id"], save_as=str(saved), overwrite=False)
        finally:
            server.call("project_close", project=project["id"])
        for prefix in ("Lab", "Ref"):
            verify_csv(server, saved, prefix)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--debug", action="store_true")
    parser.add_argument("--import-csv", action="store_true", help="Use Designer's Import Variables and save a copy")
    args = parser.parse_args()
    if hashlib.sha256(SOURCE.read_bytes()).hexdigest() != SOURCE_HASH:
        raise RuntimeError("Review the reference project before running this lab")
    folder = Path(tempfile.mkdtemp(prefix="lab-scaling-", dir=LAB["ROOT"] / "target"))
    print(folder, flush=True)
    server = LAB["Server"](folder, "debug" if args.debug else "release")
    try:
        server.send("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                       clientInfo=dict(name="scaling-lab", version="1")))
        server.send("notifications/initialized", {}, notification=True)
        check(server, folder, args.import_csv)
        print("Passed six data types, equipment aliases, CSV limits and invalid edit checks", flush=True)
    finally:
        server.close()
        if hashlib.sha256(SOURCE.read_bytes()).hexdigest() != SOURCE_HASH:
            raise RuntimeError("Reference project changed")


if __name__ == "__main__":
    main()
