"""Run the Excel-answered probes (spec-pass and the vba-library probes) on a host through
calcvba-run-modules (VM3, windows-faithful) and compare each line with Excel's answer.

usage:
  python3 -I scripts/host-probes.py --host native|wasmtime [--wasmtime <path>] [--jobs N]
                                    [--suite spec|library|all] --out <dir>

Build the runner first:
  native:   cargo build -p calcvba-host --bin calcvba-run-modules
  wasmtime: cargo build -p calcvba-host --no-default-features --bin calcvba-run-modules \\
                --target wasm32-wasip1

The comparison follows the workspace tests that run the same probes: spec_pass_excel.rs (en-ZA;
a module Excel refused to compile must be refused) and vba_library_excel.rs (en-ZA with two-digit
years up to 2030; the HEAVY cases are left out; a module that fails as a whole is rerun one case at
a time). Each run gets a fresh folder as its C: drive, current directory and HOME, with TEMP and
the settings store inside it, so SpecStmt's file keys and the library's file-system modules run
too; their rows are also counted apart (file_rows), as the Linux tests leave them to other tests.
Unlike the tests, known-differences.txt is not applied: every line that differs from Excel counts.

Writes <dir>/summary.json (rows and matches per suite) and <dir>/differences.tsv
(suite, module, Excel's line, the host's line). Two hosts' differences.tsv files compared with
each other give the lines that differ between hosts, which for these pure probes are bugs.
"""
import argparse
import concurrent.futures
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
SPEC = ROOT / "conformance/excel-measurements/spec-pass"
LIBRARY = ROOT / "conformance/excel-measurements/vba-library/probes"
TESTS = ROOT / "crates/calcvba-differential/tests"


def rust_list(text, start, end="];"):
    """The string literals between `start` and `end` in a test's source."""
    return re.findall(r'"([^"]+)"', text.split(start, 1)[1].split(end, 1)[0])


def blank(source, drop):
    """vba_library_excel.rs `blank`: replace the dropped `Case` arms of the probe's Select Case."""
    out, in_select, depth, dropping, blanked = [], False, 0, False, False
    for line in source.splitlines():
        t = line.lstrip()
        lower = t.lower()
        if not in_select:
            out.append(line)
            in_select = lower.startswith("select case k")
            blanked = False
            continue
        if depth == 0 and lower.startswith("end select"):
            if blanked:
                out.append("        Case Else: v = Empty")
            in_select = dropping = False
            out.append(line)
            continue
        if depth == 0 and lower.startswith("case else"):
            if blanked:
                out.append("        Case " + ", ".join(map(str, drop)) + ": v = Empty")
                blanked = False
            dropping = False
            out.append(line)
            continue
        if depth == 0 and lower.startswith("case "):
            m = re.match(r"\d+", t[5:])
            if m:
                dropping = int(m.group()) in drop
                if dropping:
                    blanked = True
                    continue
        if lower.startswith("select case"):
            depth += 1
        elif lower.startswith("end select"):
            depth = max(depth - 1, 0)
        if not dropping:
            out.append(line)
    return "\n".join(out) + "\n"


def isolate(source, keep, cases):
    return blank(source, [j for j in cases if j != keep]).replace(
        "For k = 1 To N", f"For k = {keep} To {keep}"
    )


def case_number(line):
    key = line.split("=", 1)[0]
    tail = key.rsplit(".", 1)[-1]
    return int(tail) if tail.isdigit() else None


class Runner:
    """Runs calcvba-run-modules once per project, each run in a fresh folder that is its C:
    drive, current directory and HOME, with TEMP (TMPDIR) and the settings store inside it."""

    def __init__(self, host, wasmtime, work):
        self.host = host
        self.work = work
        if host == "native":
            self.command = [str(ROOT / "target/debug/calcvba-run-modules")]
        else:
            wasm = ROOT / "target/wasm32-wasip1/debug/calcvba-run-modules.wasm"
            compiled = work / "calcvba-run-modules.cwasm"
            subprocess.run([wasmtime, "compile", str(wasm), "-o", str(compiled)], check=True)
            zone = os.environ.get("TZ") or local_zone()
            self.command = [wasmtime, "run", "--allow-precompiled", f"--env=TZ={zone}"]
            self.command += ["--env=TMPDIR=/c/Temp", "--env=HOME=/c", str(compiled)]

    def run(self, name, modules, flags):
        """Run Main.Run over `modules` [(name, suffix, source)]; (ok, text)."""
        root = pathlib.Path(tempfile.mkdtemp(prefix=f"{name}-", dir=self.work))
        (root / "Temp").mkdir()
        names = []
        for module, suffix, source in modules:
            (root / f"{module}{suffix}").write_text(source, encoding="utf-8")
            names.append(f"{module}{suffix}")
        if self.host == "wasmtime":
            command = self.command[:2] + [f"--dir={root}::/c"] + self.command[2:]
            command += ["--drive", "C=/c"] + flags + ["Main.Run"] + [f"/c/{n}" for n in names]
            env = None
        else:
            command = self.command + ["--drive", f"C={root}"] + flags + ["Main.Run"]
            command += [str(root / n) for n in names]
            env = {k: v for k, v in os.environ.items() if k != "XDG_CONFIG_HOME"}
            env.update(TMPDIR=str(root / "Temp"), HOME=str(root))
        try:
            done = subprocess.run(command, capture_output=True, timeout=600, cwd=root, env=env)
            ok = done.returncode == 0
            text = (done.stdout if ok else done.stderr).decode("utf-8", "replace")
        except subprocess.TimeoutExpired:
            ok, text = False, "timeout"
        shutil.rmtree(root, ignore_errors=True)
        if ok and text.endswith("\n"):
            text = text[:-1]
        return ok, text


def local_zone():
    try:
        return str(pathlib.Path("/etc/localtime").resolve()).split("zoneinfo/", 1)[1]
    except (IndexError, OSError):
        return "UTC"


def main_module(module):
    return ("Main", ".bas", f"Public Function Run() As String\n    Run = {module}.Run()\nEnd Function\n")


def spec(runner, pool):
    test = (TESTS / "spec_pass_excel.rs").read_text()
    modules = rust_list(test, "const CASES: &[(&str, &str, &str)] = cases!(", ");")
    file_keys = set(rust_list(test, "const FILE_KEYS: &[&str] = &["))
    speck = (SPEC / "SpecK.cls").read_text(encoding="utf-8")
    flags = ["--locale", "en-ZA"]

    def one(module):
        source = (SPEC / f"{module}.bas").read_text(encoding="utf-8")
        mods = [main_module(module), (module, ".bas", source)]
        if module == "SpecExpr":
            mods.append(("SpecK", ".cls", speck))
        return module, runner.run(module, mods, flags)

    rows = matched = refusals = refused = file_rows = file_matched = 0
    differences = []
    for module, (ok, text) in pool.map(one, modules):
        expected = (SPEC / f"{module}.excel.txt").read_text(encoding="utf-8").replace("\r\n", "\n")
        if expected.startswith("compile error:"):
            refusals += 1
            if ok:
                differences.append(("spec", module, expected.splitlines()[0], "ran: " + text[:200]))
            else:
                refused += 1
            continue
        got = text.split("\n") if ok else []
        for i, want in enumerate(expected.splitlines()):
            file_key = module == "SpecStmt" and want.split("=", 1)[0] in file_keys
            have = got[i] if i < len(got) else ("<missing>" if ok else f"<{text.strip()[:160]}>")
            rows += 1
            file_rows += file_key
            if have == want:
                matched += 1
                file_matched += file_key
            else:
                differences.append(("spec-file" if file_key else "spec", module, want, have))
    return {
        "rows": rows,
        "matched": matched,
        "file_rows": file_rows,
        "file_matched": file_matched,
        "refusals": refusals,
        "refused": refused,
    }, differences


def library(runner, pool):
    test = (TESTS / "vba_library_excel.rs").read_text()
    windows_only = set(rust_list(test, "const WINDOWS_ONLY_PREFIX: &[&str] = &["))
    heavy = {}
    for module, case in re.findall(r'\("(P_\w+)",\s*(\d+)\)', test.split("const HEAVY", 1)[1].split("];", 1)[0]):
        heavy.setdefault(module, []).append(int(case))
    fmt = (LIBRARY / "ProbeFmt.bas").read_text(encoding="utf-8")
    flags = ["--locale", "en-ZA", "--two-digit-year-max", "2030"]
    modules = []
    for bas in sorted(LIBRARY.glob("P_*.bas")):
        if (LIBRARY / f"{bas.stem}.excel.txt").exists():
            modules.append(bas.stem)

    def one(module):
        source = (LIBRARY / f"{module}.bas").read_text(encoding="utf-8")
        answer = (LIBRARY / f"{module}.excel.txt").read_text(encoding="utf-8").replace("\r\n", "\n")
        drop = heavy.get(module, [])
        if drop:
            source = blank(source, drop)
        numbers = [case_number(l) or i + 1 for i, l in enumerate(answer.splitlines())]

        def mods(src):
            return [main_module(module), ("ProbeFmt", ".bas", fmt), (module, ".bas", src)]

        ok, text = runner.run(module, mods(source), flags)
        if ok:
            if numbers == list(range(1, len(numbers) + 1)):
                lines = text.split("\n")
            else:
                by_case = {case_number(l): l for l in text.split("\n")}
                lines = [by_case.get(k, "<missing>") for k in numbers]
        else:
            lines = []
            for k in numbers:
                if k in drop:
                    lines.append("")
                    continue
                ok_k, text_k = runner.run(f"{module}-{k}", mods(isolate(source, k, numbers)), flags)
                if ok_k:
                    lines.append(next((l for l in text_k.split("\n") if case_number(l) == k), "<missing>"))
                else:
                    lines.append(f"<{text_k.strip()[:160]}>")
        return module, answer, numbers, drop, lines

    rows = matched = file_rows = file_matched = 0
    differences = []
    for module, answer, numbers, drop, lines in pool.map(one, modules):
        files = module in windows_only
        for i, want in enumerate(answer.splitlines()):
            if numbers[i] in drop:
                continue
            have = lines[i] if i < len(lines) else "<missing>"
            rows += 1
            file_rows += files
            if have == want:
                matched += 1
                file_matched += files
            else:
                differences.append(("library-file" if files else "library", module, want, have))
    return {
        "modules": len(modules),
        "rows": rows,
        "matched": matched,
        "file_modules": len(windows_only & set(modules)),
        "file_rows": file_rows,
        "file_matched": file_matched,
    }, differences


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", choices=["native", "wasmtime"], required=True)
    parser.add_argument("--wasmtime", default="wasmtime")
    parser.add_argument("--suite", choices=["spec", "library", "all"], default="all")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    work = pathlib.Path(tempfile.mkdtemp(prefix="host-probes-"))
    runner = Runner(args.host, args.wasmtime, work)
    summary = {"host": args.host}
    differences = []
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        for name, suite in [("spec", spec), ("library", library)]:
            if args.suite in (name, "all"):
                summary[name], diffs = suite(runner, pool)
                differences += diffs
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    with open(out / "differences.tsv", "w", encoding="utf-8") as tsv:
        for row in differences:
            tsv.write("\t".join(field.replace("\t", " ").replace("\n", "\\n") for field in row) + "\n")
    for file in work.iterdir():
        file.unlink()
    work.rmdir()
    print(json.dumps(summary))


if __name__ == "__main__":
    sys.exit(main())
