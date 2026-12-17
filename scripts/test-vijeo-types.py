"""Exercise named structure keys across 255/256 on isolated Vijeo copies."""
import argparse
import hashlib
from pathlib import Path
import runpy
import tempfile
from xml.etree import ElementTree as ET


LAB = runpy.run_path(str(Path(__file__).with_name("test-vijeo-lab.py")))
SEED = LAB["SEED"]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def edit(server, source, dest, operations):
    before = digest(source)
    try:
        result = server.call("vdz_batch", path=str(source), save_as=str(dest),
                             steps=[dict(step="variables", operations=operations)],
                             validate_after=True, fail_on_validation_errors=True, overwrite=False)
        if not result["written"] or not dest.is_file():
            raise RuntimeError("Batch did not write a copy")
    finally:
        if digest(source) != before:
            raise RuntimeError(f"Source changed: {source}")


def check(server, source, folder, build):
    # The bundled seed has four anonymous system structures with keys 101..104.
    types = folder / "Types.vdz"
    edit(server, source, types, [
        dict(op="add_data_type", name=f"Type{k}", members=[dict(name="Speed", data_type="INT")])
        for k in range(105, 258)
    ])
    instances = folder / "Instances.vdz"
    operations = []
    for k in (255, 256, 257):
        operations.extend([
            dict(op="edit_data_type", name=f"Type{k}", new_name=f"Drive{k}"),
            dict(op="add_structure_variable", name=f"Motor{k}", data_type=f"Drive{k}"),
        ])
    edit(server, types, instances, operations)
    # Reopen once more and force the 4005 instances to follow the new definition.
    edited = folder / "Drives.vdz"
    edit(server, instances, edited, [
        dict(op="edit_data_type", name=f"Drive{k}", add_members=[dict(name="Running", data_type="BOOL")])
        for k in (255, 256, 257)
    ])
    listing = server.call("vdz_variable_list", path=str(edited))
    actual = {v["name"]: v["data_type"] for v in listing["variables"]}
    for k in (255, 256, 257):
        if actual.get(f"Motor{k}") != f"Drive{k}":
            raise RuntimeError(f"Wrong type after reload of Motor{k}")
    for tool in ["vdz_validate", "project_validate_offline"] + (["project_build"] if build else []):
        result = server.call(tool, path=str(edited))
        if result.get("errors") != 0:
            raise RuntimeError(f"{tool} failed, see {folder}")
    if build:
        export = folder / "Export"
        export.mkdir()
        project = server.call("project_open", path=str(edited))
        try:
            server.call("project_export_xml", project=project["id"], dir=str(export), overwrite=False)
        finally:
            server.call("project_close", project=project["id"])
        root = ET.parse(next(export.rglob("*.vxml")))
        for k in (255, 256, 257):
            definition = root.find(f".//StructureType[@Name='Drive{k}']")
            variable = root.find(f".//Variable[@Name='Motor{k}']")
            if definition is None or variable is None or variable.get("Type") != f"Drive{k}":
                raise RuntimeError(f"Native export lost the link Motor{k} -> Drive{k}")
            members = [(m.get("Name"), m.get("Type")) for m in definition.findall("StructureElement")]
            if members != [("Speed", "INTType"), ("Running", "BOOLType")]:
                raise RuntimeError(f"Unexpected Drive{k} definition: {members}")
            if [v.get("Name") for v in variable.findall("Variable")] != ["Speed", "Running"]:
                raise RuntimeError(f"Unexpected Motor{k} members")
    print(f"{source.name} passed creation, edit and reload of structures 255 to 257", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--debug", action="store_true")
    parser.add_argument("--build", action="store_true", help="Compile and export copies in the installed Designer")
    args = parser.parse_args()
    if digest(SEED) != LAB["SEED_HASH"]:
        raise RuntimeError("Review the changed seed before using this lab")
    folder = Path(tempfile.mkdtemp(prefix="lab-types-", dir=LAB["ROOT"] / "target"))
    print(folder, flush=True)
    server = LAB["Server"](folder, "debug" if args.debug else "release")
    try:
        server.send("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                       clientInfo=dict(name="type-lab", version="1")))
        server.send("notifications/initialized", {}, notification=True)
        check(server, SEED, folder, args.build)
        if args.build:
            # Use a newly saved native copy for the second run.
            converted = folder / "Native"
            converted.mkdir()
            dest = converted / "Converted.vdz"
            project = server.call("project_open", path=str(SEED))
            try:
                server.call("project_save", project=project["id"], save_as=str(dest), overwrite=False)
            finally:
                server.call("project_close", project=project["id"])
            check(server, dest, converted, True)
    finally:
        server.close()
        if digest(SEED) != LAB["SEED_HASH"]:
            raise RuntimeError("Seed changed")


if __name__ == "__main__":
    main()
