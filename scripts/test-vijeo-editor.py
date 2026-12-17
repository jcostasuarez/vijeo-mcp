"""Offline regression for the editor checks on resources and languages.

Uses only the bundled seed. Each call gets a new destination, including the
ones that must fail without creating a file. The optional --build check runs
local Designer on the valid fixture only. No device connection is needed.
"""
import argparse
import hashlib
from pathlib import Path
import runpy
import tempfile
import xml.etree.ElementTree as ET


LAB = runpy.run_path(str(Path(__file__).with_name("test-vijeo-lab.py")))
SEED = LAB["SEED"]


def text(name="Motor", label="ON"):
    return dict(op="add_text", name=name, states=[dict(text=label)])


def colors(name="Colors", size=1):
    state = dict(foreground_color=1, background_color=0)
    return dict(op="add_color", name=name, states=[state] * size)


def images(*values):
    return dict(op="add_image", name="Pictures",
                states=[dict(value=v, image=dict(kind="empty")) for v in values])


def check_native(server, folder, project):
    if server.call("project_build", path=str(project))["errors"]:
        raise RuntimeError("Designer rejected the valid resource fixture")
    dest = folder / "Export"
    dest.mkdir()
    opened = server.call("project_open", path=str(project))
    try:
        server.call("project_export_xml", project=opened["id"], dir=str(dest), overwrite=False)
    finally:
        server.call("project_close", project=opened["id"])
    xml, = dest.rglob("*.vxml")
    root = ET.parse(xml)
    for library, name in [("ColorLibrary", "Colors"), ("ImageLibrary", "Pictures")]:
        rows = root.findall(f".//{library}[@ResourceID='{name}']/State[@StateType='State']")
        if [r.get("Blink") for r in rows] != ["None", "Slow", "Fast"]:
            raise RuntimeError(f"Unexpected Blink values for {name} in {xml}")
        if name == "Pictures" and [r.get("Value") for r in rows] != ["-2147483648", "2147483647", "100"]:
            raise RuntimeError(f"Unexpected trigger values in {xml}")
    print("Designer build and VXML resource values verified")


def run(server, folder, build=False):
    def edit(tag, tool, source=SEED, reject=None, **kwargs):
        dest = folder / (tag + ".vdz")
        before = hashlib.sha256(source.read_bytes()).digest()
        try:
            result = server.call(tool, path=str(source), save_as=str(dest), overwrite=False, **kwargs)
        except RuntimeError as exc:
            if reject is None or reject.lower() not in str(exc).lower() or dest.exists():
                raise
        else:
            if reject is not None or not dest.is_file():
                raise RuntimeError(f"Unexpected write result for {tag}")
            for check in ("vdz_validate", "project_validate_offline"):
                if server.call(check, path=str(dest))["errors"]:
                    raise RuntimeError(f"{check} rejected {tag}")
            return dest, result
        finally:
            if hashlib.sha256(source.read_bytes()).digest() != before:
                raise RuntimeError(f"Changed source for {tag}")

    resources = "vdz_resource_edit"
    languages = "vdz_language_edit"
    project, result = edit("resources", resources, operations=[
        text("A" * 32, "X" * 255), colors(size=255), images("0", "1"),
        text("Date", "10 < 20 <timestamp:yyyy-MM-dd> <url: AirPlus,Alarm>")])
    string_id = result["resources"]["text_resources"][0]["states"][0]["label_id"]
    translated, _ = edit("languages", languages, source=project,
                         operations=[dict(op="add", name="Español_AR2")])

    def translate(value):
        return dict(op="import_translations",
                    rows=[dict(string_id=string_id, texts={"Español_AR2": value})])

    edit("translate", languages, source=translated, operations=[translate("T" * 255)])
    for tag, value, reason in [
        ("long", "T" * 256, "255"),
        ("broken", "<var:Count", "Missing"),
        ("absent", "<var:AbsentTag>", "AbsentTag"),
        ("unquoted", "<timestamp:dd de MM>", "timestamp"),
    ]:
        edit(tag, languages, source=translated, operations=[translate(value)], reject=reason)
    edit("invalidlang", languages, operations=[dict(op="add", name="2Esp")], reject="letter")
    for tag, reason, ops in [
        ("underscore", "letters", [text("Motor_1")]),
        ("shared", "already exists", [text(), colors("Motor")]),
        ("font", "already exists", [colors("DefaultFont")]),
        ("empty", "numbered states", [images()]),
        ("overflow", "numbered states", [colors(size=256)]),
        ("duplicate", "trigger", [images("1", "1")]),
        ("sameinteger", "trigger", [images("1", "01")]),
        ("fraction", "integer", [images("1.25")]),
        ("intoverflow", "integer", [images("2147483648")]),
        ("notnumeric", "integer", [images("High")]),
        ("badblink", "blink", [dict(op="add_image", name="Img",
                                    states=[dict(image=dict(kind="empty"), blink=3)])]),
        ("nocolumn", "pattern", [dict(op="add_color", name="Col",
                                      states=[dict(foreground_color=1, background_color=0, pattern=1)])]),
        ("timestamp", "quote", [text(label="<timestamp:yyyy 'x>")]),
        ("url", "AirPlus", [text(label="<url:Other,Alarm>")]),
        ("digits", "format", [text(label="<var:Count,3.3>")]),
    ]:
        edit(tag, resources, operations=ops, reject=reason)
    edit("batch", "vdz_batch", steps=[
        dict(step="resource_edit", operations=[text()]),
        dict(step="resource_edit", operations=[colors("Motor")]),
    ], reject="already exists")
    full, _ = edit("full", resources, operations=[colors(f"C{i}") for i in range(256)])
    edit("limit", resources, source=full, operations=[colors("C256")], reject="maximum of 256")

    types = {"LabBit": "BOOL", "LabCount": "INT", "LabReal": "REAL", "LabText": "STRING"}
    variables = [dict(op="add", name=name, data_type=ty) for name, ty in types.items()]
    valid = "<var:LabBit,1> <var:LabCount,10.9> <var:LabReal,17.16> <var:LabText,100>"
    pictures = images("-2147483648", "2147483647", "1e2")
    palette = colors(size=3)
    for resource in (pictures, palette):
        resource["states"] = [dict(row, blink=i) for i, row in enumerate(resource["states"])]
    typed, _ = edit("typed", "vdz_batch", steps=[
        dict(step="variables", operations=variables),
        dict(step="resource_edit", operations=[text("Types", valid), pictures, palette]),
    ])
    for name, fmt in [("LabBit", "1.0"), ("LabCount", "11"), ("LabReal", "18"), ("LabText", "2.1")]:
        edit(name, resources, source=typed, operations=[text(label=f"<var:{name},{fmt}>")], reject=name)
    if build:
        check_native(server, folder, typed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--debug", action="store_true")
    parser.add_argument("--build", action="store_true", help="Run Designer Build All and check VXML")
    args = parser.parse_args()
    if hashlib.sha256(SEED.read_bytes()).hexdigest() != LAB["SEED_HASH"]:
        raise RuntimeError("Review the changed seed before using this lab")
    folder = Path(tempfile.mkdtemp(prefix="lab-editor-", dir=LAB["ROOT"] / "target"))
    print(folder, flush=True)
    server = LAB["Server"](folder, "debug" if args.debug else "release")
    try:
        server.send("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                       clientInfo=dict(name="editor-lab", version="1")))
        server.send("notifications/initialized", {}, notification=True)
        run(server, folder, args.build)
        print("Editor regression passed")
    finally:
        server.close()


if __name__ == "__main__":
    main()
