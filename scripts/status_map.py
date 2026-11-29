#!/usr/bin/env python3
"""build the progress report from oboromi and its locked rapid source."""

import argparse
import json
import re
import subprocess
import tempfile
import tomllib
from collections import Counter
from html import escape
from math import sqrt
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
COLORS = {
    "lowering arm": "#2ea043",
    "default trap": "#6e7681",
    "no explicit stub": "#2ea043",
    "contains a stub path": "#d29922",
    "ends in a stub": "#6e7681",
    "registry entry": "#a0a8b3",
    "no registry entry": "#6e7681",
}
A64_GROUPS = {
    "dpimm": "Immediate",
    "dpreg": "Register",
    "ldst": "Memory",
    "control": "Control and system",
    "simd_dp": "FP / SIMD",
}
# Cortex-A78C TRM, Arm 102226, sections A1.3 and B2.79-B2.84.
# Use the crypto-enabled configuration for the Switch 2 guest CPU target.
A78C_FEATURES = {
    "AdvSIMD", "AES", "CRC32", "DotProd", "FP", "FP16", "LOR", "LRCPC",
    "LSE", "PAuth", "PMULL", "RAS", "RDM", "SHA1", "SHA256", "SPE", "SSBS",
}
PRIVILEGED_MNEMONICS = {"DCPS1", "DCPS2", "DCPS3", "DRPS", "ERET", "ERETAA", "ERETAB", "HVC", "SMC"}

RUST_NON_CODE = re.compile(r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"', re.S)
STUB = re.compile(r"\b(?:todo|unimplemented)\s*!\s*\(")


def git(directory, *args):
    return subprocess.check_output(["git", "-C", str(directory), *args], text=True)


def rapid_source():
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    package, = (item for item in lock["package"] if item["name"] == "rapid-arm-emu")
    source = urlsplit(package["source"].removeprefix("git+"))
    if source.scheme != "https" or source.hostname != "codeberg.org" or not re.fullmatch(r"[0-9a-f]{40}", source.fragment):
        raise ValueError("expected a locked Codeberg revision for rapid-arm-emu")
    return source._replace(query="", fragment="").geturl(), source.fragment


def lowering_variants(frontend):
    code = RUST_NON_CODE.sub("", frontend)
    match = re.search(r"\bfn lower_insn\b[^{}]*\{.*?\bmatch insn\s*\{", code, re.S)
    if not match:
        raise ValueError("could not find the A64 lowering table")
    tokens = re.finditer(r"\bI::\w+|=>|[{}(),\[\]]", code[match.end():])
    variants = set()
    depth = 0
    in_pattern = True
    for match in tokens:
        token = match.group()
        if token == "}" and depth == 0:
            break
        if token == "=>" and depth == 0:
            in_pattern = False
        elif token in ("{", "(", "["):
            depth += 1
        elif token in ("}", ")", "]"):
            depth -= 1
            if token == "}" and depth == 0 and not in_pattern:
                in_pattern = True
        elif token == "," and depth == 0:
            in_pattern = True
        elif token.startswith("I::") and in_pattern:
            variants.add(token[3:])
    if not variants:
        raise ValueError("A64 lowering table is empty")
    return variants


def required_features(docs):
    decode = docs.partition("# Decode")[2].split("/// ```", 2)
    if len(decode) < 3:
        return set()
    pseudocode = re.sub(r"(?m)^    /// ?", "", decode[1])
    required = set()
    conditions = re.findall(
        r"(?m)^if (.+) then\s+EndOfDecode\(Decode_(?:UNDEF|NOP)\);\s+end;",
        pseudocode,
    )
    for condition in conditions:
        # A feature in an OR term gates the whole form. Nested and operand-specific checks remain inside the form.
        for term in condition.split(" || "):
            match = re.fullmatch(r"!IsFeatureImplemented\(FEAT_(\w+)\)", term)
            if match:
                required.add(match[1])
    return required


def cpu_groups(rapid, rev):
    decoder = git(rapid, "show", f"{rev}:arm-instruction-decoder/src/a64.rs")
    frontend = git(rapid, "show", f"{rev}:rapid-arm-emu/src/jit/front_end/a64.rs")
    enum = decoder.split("pub enum Instruction {", 1)[1].split("\n}", 1)[0]
    groups = {name: [] for name in [*A64_GROUPS.values(), "Atomics", "Crypto", "Pointer authentication", "Other"]}
    lowered = lowering_variants(frontend)
    seen = set()
    start = 0
    for match in re.finditer(r"(?m)^    ([A-Z]\w*)\s*[{(,]", enum):
        name = match[1]
        docs = enum[start:match.start()]
        encoding = re.search(r"ps_name: `([^`]+)`", docs)
        start = match.end()
        if name in {"Reserved", "Unknown", "UDF"}:
            continue
        seen.add(name)
        features = required_features(docs)
        if encoding:
            fields = encoding[1].split(".")
            family, form = fields[:2]
            mnemonic = fields[-1].split("_", 1)[0]
            if family in {"sve", "sme"} or mnemonic in PRIVILEGED_MNEMONICS or features - A78C_FEATURES:
                continue
            group = A64_GROUPS.get(family, "Other")
            if features & {"AES", "SHA1", "SHA256", "CRC32"} or mnemonic in {"PMUL", "PMULL", "PMULL2"}:
                group = "Crypto"
            elif "PAuth" in features:
                group = "Pointer authentication"
            elif "LSE" in features or "excl" in form or "LRCPC" in features:
                group = "Atomics"
            elif features & {"FP", "FP16", "AdvSIMD"}:
                group = "FP / SIMD"
        elif name == "Nop":
            group = "Control and system"
        else:
            raise ValueError(f"missing A64 encoding metadata for {name}")
        groups[group].append((name, "lowering arm" if name in lowered else "default trap"))
    if lowered - seen - {"Reserved", "Unknown", "UDF"}:
        raise ValueError(f"unknown A64 lowering variants: {sorted(lowered - seen)}")
    return [(name, items) for name, items in groups.items() if items]


def shader_groups():
    dispatch = (ROOT / "core/src/gpu/sm86_decoder_generated.rs").read_text()
    source = RUST_NON_CODE.sub("", (ROOT / "core/src/gpu/sm86.rs").read_text())
    handlers = {}
    for method in re.finditer(r"(?m)^    (?:pub )?fn (\w+)\(&mut self, inst: u128\)\s*\{", source):
        start = method.end()
        end = source.index("\n    }", start)
        body = source[start:end]
        stub = STUB.search(body)
        if not stub:
            status = "no explicit stub"
        elif re.search(r"\b(?:todo|unimplemented)\s*!\s*\([^()]*\)\s*;?\s*$", body):
            # A trailing stub at method scope traps after decoding its fields.
            depth = body[:stub.start()].count("{") - body[:stub.start()].count("}")
            status = "ends in a stub" if depth == 0 and not re.search(r"\breturn\b", body) else "contains a stub path"
        else:
            status = "contains a stub path"
        handlers[method[1]] = status

    key_expression = re.escape("((((inst >> 91) & 0x1) << 12) | ((inst & 0xfff) << 0))")
    arms = re.findall(
        rf"else if /\*([^*]+)\*/ {key_expression} == (0x[\da-f]+) \{{\s*self\.(\w+)\(inst\);",
        dispatch,
    )
    if not arms or len(arms) != dispatch.count("else if"):
        raise ValueError("unrecognized SM86 dispatch table")
    keys = {}
    for name, key, method in arms:
        # Repeated keys are unreachable after the first match.
        keys.setdefault(int(key, 16), (name, method))
    groups = {name: [] for name in ("A-F", "G-L", "M-R", "S-Z")}
    for key, (name, method) in sorted(keys.items(), key=lambda entry: (entry[1][0], entry[0])):
        group = next(group for group in groups if group[0] <= name[0] <= group[-1])
        groups[group].append((f"{name} {key:#06x} ({method})", handlers[method]))
    return [(name, items) for name, items in groups.items() if items]


def service_groups():
    source = (ROOT / "core/src/nn/mod.rs").read_text()
    registry = re.search(r"let entries: \[\(&str, fn\(&mut sys::State\)\); (\d+)\] = \[(.*?)\];", source, re.S)
    if not registry:
        raise ValueError("could not find the Horizon service registry")
    names = re.findall(r'\("([^"]+)", nn::\w+::State::run\)', registry[2])
    if len(names) != int(registry[1]) or len(set(names)) != len(names):
        raise ValueError("Horizon service registry count mismatch")
    registered = set(names)
    catalog = ROOT / "scripts/switch2_services.txt"
    services = [line for line in catalog.read_text().splitlines() if line and not line.startswith("#")]
    if not services or len(set(services)) != len(services):
        raise ValueError("empty or duplicate entries in the Switch 2 service catalog")

    groups = {}
    for item in services:
        letter = item[0].upper()
        group = next((name for name in ("A-F", "G-L", "M-R", "S-Z") if name[0] <= letter <= name[-1]), "Other")
        status = "registry entry" if item in registered else "no registry entry"
        groups.setdefault(group, []).append((item, status))
    return list(groups.items())


def treemap(groups, x, y, w, h):
    if not groups:
        return
    if len(groups) == 1:
        yield groups[0], x, y, w, h
        return
    counts = [len(items) for _, items in groups]
    total = sum(counts)
    split = min(range(1, len(groups)), key=lambda i: abs(total - 2 * sum(counts[:i])))
    ratio = sum(counts[:split]) / total
    if w >= h:
        left = w * ratio
        yield from treemap(groups[:split], x, y, left, h)
        yield from treemap(groups[split:], x + left, y, w - left, h)
    else:
        top = h * ratio
        yield from treemap(groups[:split], x, y, w, top)
        yield from treemap(groups[split:], x, y + top, w, h - top)


def label(x, y, size, value, css_class=""):
    return f'<text x="{x:.2f}" y="{y:.2f}" font-size="{size}" class="{css_class}">{escape(value)}</text>'


def draw_group(group, x, y, w, h, show_lowering):
    name, items = group
    items = sorted(items, key=lambda item: COLORS[item[1]] == "#6e7681")
    inset = min(1, w / 8, h / 8)
    x, y, w, h = x + inset, y + inset, w - 2 * inset, h - 2 * inset
    columns = min(len(items), max(1, round(sqrt(len(items) * w / h))))
    rows = (len(items) + columns - 1) // columns
    ch = h / rows
    for row in range(rows):
        cells = items[row * columns:(row + 1) * columns]
        cw = w / len(cells)
        gap = min(.7, cw / 4, ch / 4)
        for col, (item, status) in enumerate(cells):
            yield (f'<rect x="{x + col * cw:.2f}" y="{y + row * ch:.2f}" width="{cw - gap:.2f}" '
                   f'height="{ch - gap:.2f}" fill="{COLORS[status]}"><title>{escape(item)}: {status}</title></rect>')
    if show_lowering:
        lowered = sum(status == "lowering arm" for _, status in items)
        with_count = f"{name} {lowered}/{len(items)}"
        if w >= len(with_count) * 7 + 8:
            name = with_count
    if w >= len(name) * 7 + 8 and h >= 20:
        yield label(x + 4, y + 15, 13, name, "group")


def counts(groups):
    return dict(Counter(status for _, items in groups for _, status in items))


def draw_svg(panels, summaries):
    parts = [
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 565" role="img" aria-labelledby="title desc">',
        '<title id="title">oboromi source inventory</title>',
        '<desc id="desc">Switch 2 guest A64 variants, SM86 dispatch keys and documented Switch 2 Horizon service names. Each cell is one entry.</desc>',
        '<style>text{font-family:system-ui,sans-serif;fill:#fff}.group{stroke:#0d1117;stroke-width:3;paint-order:stroke;pointer-events:none}</style>',
        '<rect width="1000" height="565" fill="#0d1117"/>',
    ]
    slots = [(0, 36, 585, 299), (595, 36, 405, 299), (0, 372, 1000, 137)]
    for (panel, groups), summary, (x, y, w, h) in zip(panels, summaries, slots, strict=True):
        parts.append(label(x + 4, y - 9, 16, summary))
        for group, gx, gy, gw, gh in treemap(groups, x, y, w, h):
            parts.extend(draw_group(group, gx, gy, gw, gh, show_lowering=panel == "a64"))
    parts.append(label(4, 535, 13, "Green = CPU lowering arm or shader handler with no explicit stub."))
    parts.append(label(4, 555, 13, "Amber = shader with a stub path. Light gray = Horizon name in the registry. Dark gray = missing or stub."))
    parts.append("</svg>")
    return "\n".join(parts) + "\n"


def draw_html(panels, summaries, rev, source_commit, ipc_methods):
    parts = [
        '<!doctype html><html lang="en"><meta charset="utf-8">',
        '<meta name="viewport" content="width=device-width, initial-scale=1">',
        '<title>oboromi progress</title>',
        '<style>body{background:#0d1117;color:#e6edf3;font:16px system-ui;margin:16px auto;padding:0 12px;max-width:1000px}'
        'a{color:#79c0ff}object{width:100%;aspect-ratio:1000/565}details{margin:8px 0}'
        'li{overflow-wrap:anywhere}code{font-size:.9em}</style>',
        '<h1>oboromi progress</h1>',
        '<object type="image/svg+xml" data="status.svg" aria-label="Source inventory map">'
        '<a href="status.svg">Open the progress map</a></object>',
        '<p><a href="status.json">Raw data</a> · <a href="https://github.com/0xNikilite/oboromi#status">Subsystem status</a></p>',
        f'<p>oboromi <code>{source_commit[:12]}</code> · rapid <code>{rev[:12]}</code></p>',
        '<p>The Switch 2 A64 map uses the crypto-enabled Cortex-A78C profile to filter the rapid decoder for guest code. '
        'It omits SVE, SME, privileged-only opcodes and forms with unsupported whole-form feature requirements. '
        'Mixed forms such as system register moves are included when they have guest uses. '
        'The filter works at variant level. Individual operands may have extra requirements or lack JIT support. '
        'Game compatibility is verified by running each title. See the '
        '<a href="https://documentation-service.arm.com/static/6193c9bef45f0b1fbf3a85dd">Cortex-A78C reference manual</a>.</p>',
        '<details><summary>CPU instructions found in Switch 2 game binaries</summary>'
        '<p>Eglantine\'s static scans of game code found authenticated returns (<code>RETAA</code> and '
        '<code>RETAB</code>), <code>LDAPR</code> and LSE atomics including <code>CAS</code>, <code>CASP</code>, '
        '<code>SWP</code>. The notes also flag some FP16 and SIMD forms. '
        'An encoding in a binary is evidence to investigate. A runtime trace shows whether the game executes it. '
        '<a href="https://github.com/Eglantine-Community/Eglantine/blob/3523db59af495d006dc98f13fc61e2b6d92b3030/NX2_NOTES.md#titles">Eglantine notes</a>.</p>'
        '<p>Fritchii shares those Dynarmic handlers for atomics and pointer authentication. '
        'Their authenticated returns use the link register without validating a signature. '
        '<a href="https://github.com/Frizti/Fritchii/blob/f66ea633db6058efe31a9611718019e5bd1667eb/src/dynarmic/src/dynarmic/frontend/A64/translate/impl/pointer_authentication.cpp">Fritchii code</a>.</p></details>',
        '<p>SM86 counts unique keys in the generated dispatch table. Handler status comes from explicit '
        '<code>todo!</code> and <code>unimplemented!</code> paths in source.</p>',
        '<p>Horizon cells are unique service names marked S2 Yes in the '
        '<a href="https://switchbrew.org/w/index.php?title=Services_API&amp;oldid=15550#Service_List">Switchbrew service list</a>. '
        'Light gray means the exact name appears in the oboromi registry. A registry entry only reserves a name. '
        f'The IPC definition file declares {ipc_methods} methods, and the generator gives declarations empty bodies.</p>',
    ]
    for (_, groups), summary in zip(panels, summaries, strict=True):
        parts.append(f"<h2>{escape(summary)}</h2>")
        for name, items in groups:
            missing = sum(status == "default trap" for _, status in items)
            count = f"{missing}/{len(items)} missing" if missing else str(len(items))
            parts.append(f"<details><summary>{escape(name)} ({count})</summary><ul>")
            parts.extend(f"<li><code>{escape(item)}</code> ({status})</li>" for item, status in items)
            parts.append("</ul></details>")
    parts.append("</html>")
    return "\n".join(parts) + "\n"


def report(rapid, rev, output):
    cpu = cpu_groups(rapid, rev)
    shaders = shader_groups()
    services = service_groups()
    cc = counts(cpu)
    sc = counts(shaders)
    hc = counts(services)
    definitions = (ROOT / "core/src/nn/auto.defs").read_text(encoding="utf-8")
    ipc_methods = len(re.findall(r"(?m)^[^\S\n]*\[\d+\][^\S\n]+\S", definitions))
    source_commit = git(ROOT, "rev-parse", "HEAD").strip()
    panels = [("a64", cpu), ("sm86", shaders), ("horizon", services)]
    summaries = [
        f"Switch 2 A64 profile: {cc.get('default trap', 0)}/{sum(cc.values())} variants lack a lowering arm",
        f"SM86: {sc.get('no explicit stub', 0)}/{sum(sc.values())} keys without explicit stubs",
        f"Switch 2 Horizon: {hc.get('registry entry', 0)}/{sum(hc.values())} documented names in the registry",
    ]
    output.mkdir(parents=True, exist_ok=True)
    (output / "status.svg").write_text(draw_svg(panels, summaries), encoding="utf-8")
    (output / "index.html").write_text(draw_html(panels, summaries, rev, source_commit, ipc_methods), encoding="utf-8")
    data = {"oboromi": source_commit, "rapid": rev, "ipc_method_declarations": ipc_methods,
            "panels": {name: {"counts": counts(groups), "groups": dict(groups)} for name, groups in panels}}
    (output / "status.json").write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    print("\n".join(summaries))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rapid-root", type=Path, help="Local rapid Git repository. Defaults to fetching the locked commit.")
    args = parser.parse_args()
    url, rev = rapid_source()
    if args.rapid_root:
        report(args.rapid_root, rev, args.output)
    else:
        with tempfile.TemporaryDirectory(prefix="oboromi-progress-") as rapid:
            git(rapid, "init", "-q")
            git(rapid, "fetch", "--depth=1", "--no-tags", url, rev)
            report(rapid, rev, args.output)
