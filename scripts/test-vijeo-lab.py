"""Exercise the MCP with an isolated, reproducible two-panel Designer project.

No user project is accepted. --designer keeps the temporary project open for
Start Device Simulation until Enter. No driver or equipment is added.
"""
import argparse
import hashlib
import json
import re
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SEED = ROOT / "crates/vijeo-vdz/assets/seed_project.vdz"
SEED_HASH = "216b4cf2e4086eaabbe58045123438067c7b05de418bb781d80c51cc80fd0c5f"


class Server:
    def __init__(self, folder, profile):
        self.folder = folder
        self.seq = 0
        exe = ROOT / "target" / profile / "vijeo-mcp.exe"
        self.process = subprocess.Popen(
            [str(exe), "--profile", "full", "--start-timeout", "120",
             "--log-file", str(folder / "mcp.log")],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")

    def send(self, method, params, notification=False):
        msg = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notification:
            self.seq += 1
            msg["id"] = self.seq
        self.process.stdin.write(json.dumps(msg) + "\n")
        self.process.stdin.flush()
        if notification:
            return
        for line in self.process.stdout:
            response = json.loads(line)
            if response.get("id") == self.seq:
                if "error" in response:
                    raise RuntimeError(response["error"])
                return response["result"]
        raise RuntimeError("MCP closed the connection")

    def call(self, tool, **args):
        result = self.send("tools/call", {"name": tool, "arguments": args})
        data = result.get("structuredContent")
        if data is None:
            data = result["content"][0]["text"]
            try:
                data = json.loads(data)
            except ValueError:
                pass
        path = self.folder / f"{self.seq:02d}-{tool}.json"
        path.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
        if result.get("isError") or not isinstance(data, dict) or data.get("code"):
            raise RuntimeError(f"{tool}: {str(data)[:500]}")
        return data

    def close(self):
        self.process.stdin.close()
        self.process.wait(timeout=60)


def fixture(gauges=False):
    def widget(name, x, y, width, kind, **props):
        return dict(name=name, x=x, y=y, width=width, height=48,
                    create=dict(type=kind, **props))

    def switch(name, label, x, y, **action):
        return widget(name, x, y, 132, "switch", label=label, on_touch=[action])

    def lamp(name):
        return widget(name, 168, 12, 132, "lamp", variable="LabBit",
                      on_label="ON", off_label="OFF", on_color="00FF00", off_color="FF0000")

    steps = [
        dict(step="variables", operations=[
            dict(op="add", name="LabBit", data_type="BOOL"),
            dict(op="add", name="LabCount", data_type="INT")]),
        dict(step="panel_create", name="LabSecond"),
        dict(step="panel_insert", panel="Panel1", items=[
            switch("LabToggle", "TOGGLE", 12, 12, op="toggle", variable="LabBit"),
            lamp("LabLight"),
            switch("LabAdd", "ADD 1", 12, 86, op="word_add", variable="LabCount", value="1"),
            widget("LabDisplay", 168, 86, 132, "numeric_display", variable="LabCount", digits=5),
            switch("LabGo", "NEXT", 12, 160, op="change_panel", panel="LabSecond")]),
        dict(step="panel_insert", panel="LabSecond", items=[
            lamp("LabSecondLight"),
            switch("LabBack", "BACK", 12, 160, op="change_panel", panel="Panel1")]),
    ]
    if gauges:
        steps[-1]["items"].extend([
            widget("LabBar", 12, 12, 132, "bar_graph", variable="LabCount"),
            dict(widget("LabMeter", 168, 86, 132, "meter", variable="LabCount"), height=120),
        ])
    return steps


def check_export(folder, gauges=False):
    exports = list(folder.rglob("*.vxml"))
    if len(exports) != 1:
        raise RuntimeError(f"Expected one native VXML in {folder}, got {exports}")
    root = ET.parse(exports[0]).getroot()
    panels = {e.get("Name"): e for e in root.iter("Panel")}
    for name in ("LabCount", "LabBit"):
        if root.find(f".//Variable[@Name='{name}'][@Source='Internal']") is None:
            raise RuntimeError(f"Missing internal variable {name}")
    actions = {
        "LabToggle": "Bit[@BitOperation='Toggle'][@DestinationVariable='LabBit']",
        "LabAdd": "Word[@WordOperation='WordAdd'][@DestinationVariable='LabCount'][@SourceExpression='1']",
        "LabGo": "Special[@SpecialFunction='ChangePanel'][@ChangePanelID='P2']",
        "LabBack": "Special[@SpecialFunction='ChangePanel'][@ChangePanelID='P1']",
    }
    for step in fixture(gauges):
        if step["step"] != "panel_insert":
            continue
        panel = panels[step["panel"]]
        objects = {e.get("Name"): e for e in panel if e.get("ObjectID")}
        for item in step["items"]:
            obj = objects.get(item["name"])
            if obj is None or int(obj.get("Width", "0")) <= 0 or int(obj.get("Height", "0")) <= 0:
                raise RuntimeError(f"Missing or empty object {item['name']} in native XML")
            if item["name"] in actions:
                if (obj.find("Style") is None or obj.find("WhenTouch/" + actions[item["name"]]) is None
                        or obj.findtext("Labels/Label/LanguageString") != item["create"]["label"]):
                    raise RuntimeError(f"Invalid style, label or action on {item['name']}")
            elif obj.get("Variable") != item["create"]["variable"]:
                raise RuntimeError(f"Invalid variable on {item['name']}")
        print(step["panel"], sorted(objects), flush=True)


def check_generated(folder, gauges=False):
    """Check the Java actually generated by Start Device Simulation for this fixture."""
    missing = []
    for step in fixture(gauges):
        if step["step"] != "panel_insert":
            continue
        name = {"Panel1": "Panel1.java", "LabSecond": "Panel2.java"}[step["panel"]]
        raw = (folder / name).read_bytes()
        source = raw.decode("utf-16" if raw.startswith((b"\xff\xfe", b"\xfe\xff")) else "utf-8-sig")
        for obj in step["items"]:
            if not re.search(r"(?m)^\s*" + re.escape(obj["name"]) + r"\s*=\s*new\s+", source):
                missing.append(f"{name}/{obj['name']}")
    if missing:
        raise RuntimeError("Missing widget constructors in generated program: " + ", ".join(missing))
    print("Generated widget constructors verified", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--debug", action="store_true")
    parser.add_argument("--gauges", action="store_true", help="Include a bar graph and a meter on LabSecond")
    parser.add_argument("--check-generated", type=Path, metavar="TARGET1_DIR",
                        help="Check saved simulation output for this lab without starting the MCP")
    parser.add_argument("--build", action="store_true", help="Run Designer Build All")
    parser.add_argument("--designer", action="store_true", help="Keep the test copy open in Designer")
    args = parser.parse_args()
    if args.check_generated:
        check_generated(args.check_generated, args.gauges)
        return
    if hashlib.sha256(SEED.read_bytes()).hexdigest() != SEED_HASH:
        raise RuntimeError("Review the changed seed before using this lab")
    folder = Path(tempfile.mkdtemp(prefix="lab-", dir=ROOT / "target"))
    print(folder, flush=True)
    project = folder / "Lab.vdz"
    server = Server(folder, "debug" if args.debug else "release")
    try:
        server.send("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                      clientInfo=dict(name="vijeo-lab", version="1")))
        server.send("notifications/initialized", {}, notification=True)
        server.call("vdz_batch", path=str(SEED), save_as=str(project), steps=fixture(args.gauges),
                    validate_after=True, fail_on_validation_errors=True, overwrite=False)
        tools = ["vdz_validate", "project_validate_offline"]
        if args.build or args.designer:
            tools.append("project_build")
        for tool in tools:
            r = server.call(tool, path=str(project))
            print(tool, "errors", r.get("errors"), "warnings", r.get("warnings"), flush=True)
            if r.get("errors") != 0:
                raise RuntimeError(f"{tool} failed, see {folder}")
        if args.build or args.designer:
            export = folder / "Export"
            export.mkdir()
            opened = server.call("project_open", path=str(project))
            try:
                server.call("project_export_xml", project=opened["id"], dir=str(export), overwrite=False)
                check_export(export, args.gauges)
                if args.designer:
                    print("Open", opened["name"], flush=True)
                    input("Use Start Device Simulation. Exit the simulator, then press Enter to close.\n")
            finally:
                server.call("project_close", project=opened["id"])
    finally:
        server.close()


if __name__ == "__main__":
    main()
