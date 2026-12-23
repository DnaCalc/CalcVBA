"""Run the Excel-answered probes (spec-pass and the vba-library probes) on a host in
windows-faithful mode and compare each line with Excel's answer.

usage:
  python3 -I scripts/host-probes.py --host native|wasmtime|node|chromium|node-worker
                                    [--backend vm3|jit] [--runner <calcvba-run-modules>]
                                    [--wasmtime <path>] [--node <path>] [--chromium <path>]
                                    [--jobs N] [--suite spec|library|all] [--heavy]
                                    [--host-settings] --out <dir>

  native       calcvba-run-modules on this machine (Linux, macOS or Windows), VM3 or the JIT
  wasmtime     its wasm32-wasip1 build under Wasmtime, VM3
  node         the same build under Node's WASI (node:wasi, Node 20 or later), VM3
  chromium     the browser worker in a headless Chromium or Edge, on the engine it was built with
  node-worker  the browser worker's module and JavaScript in a Node worker thread (V8 without
               a browser: its IndexedDB is a stand-in), likewise

Build the runner first:
  native:   cargo build -p calcvba-host --bin calcvba-run-modules
  wasmtime, node:
            cargo build -p calcvba-host --no-default-features --bin calcvba-run-modules \\
                --target wasm32-wasip1
  chromium, node-worker:
            cargo rustc -p calcvba-host --features browser-worker \\
                --target wasm32-unknown-unknown --lib --crate-type cdylib -- \\
                -Clink-arg=--export-table -Clink-arg=--growable-table
            (with --no-default-features before --features for VM3; say --backend jit or vm3)
            (the browser worker of examples/browser, driven by a headless Chromium such as
            Playwright's chrome-headless-shell; each run is one runVba call with a fresh virtual
            C: drive and its own settings store)

The spec_pass_excel.rs workspace tests use en-ZA and require the mapped diagnostic for each
Excel compile refusal. The vba_library_excel.rs tests use en-ZA and leave out HEAVY cases unless
--heavy is given. Any module that fails as a whole is rerun one case at a time.
Each run gets a fresh folder as its C: drive, current directory and HOME, with TEMP and
the settings store inside it, so SpecStmt's file keys and the library's file-system modules run
too; their rows are also counted apart (file_rows), as the Linux tests leave them to other
tests. On Windows the drive is the real one and the settings are the registry's, so run one job
at a time there (--jobs 1). Every line is compared with the captured Excel answers, including
the two measured Windows TEMP-folder results for three attribute rows. With --host-settings
the native runs read this machine's own regional settings, which on an en-ZA Windows machine
must give the same answers.

Writes <dir>/summary.json (rows and matches per suite) and <dir>/differences.tsv
(suite, module, Excel's line, the host's line). Two hosts' differences.tsv files compared with
each other give the lines that differ between hosts, which for these pure probes are bugs.
"""
import argparse
import concurrent.futures
import http.server
import itertools
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import queue

ROOT = pathlib.Path(__file__).resolve().parent.parent
NODE_HOSTS = str(ROOT / "scripts/host-probes-node.mjs")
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


def process_outcome(done, runner):
    """Return completed, compile, execution, portability or infrastructure with its text."""
    if done.returncode == 0:
        return "completed", done.stdout.decode("utf-8", "replace")
    text = done.stderr.decode("utf-8", "replace")
    # Older calcvba-run-modules used exit 1 for every failure. Its typed compile
    # error already had this prefix. A signal or an unrelated exit cannot match it.
    if done.returncode in (1, 2) and text.startswith(f"{runner}: compile: "):
        return "compile", text
    if done.returncode == 3 and text.startswith(f"{runner}: execution: "):
        return "execution", text
    if done.returncode == 4 and text.startswith(f"{runner}: portability: "):
        return "portability", text
    return "infrastructure", f"exit status {done.returncode}: {text}"


class Runner:
    """Runs calcvba-run-modules once per project, each run in a fresh folder that is its C:
    drive, current directory and HOME, with TEMP (TMPDIR) and the settings store inside it."""

    def __init__(self, args, work):
        self.host = args.host
        self.backend = args.backend
        self.work = work
        wasm = ROOT / "target/wasm32-wasip1/debug/calcvba-run-modules.wasm"
        zone = os.environ.get("TZ") or local_zone()
        if self.host == "native":
            exe = "calcvba-run-modules.exe" if os.name == "nt" else "calcvba-run-modules"
            self.command = [args.runner or str(ROOT / "target/debug" / exe)]
        elif self.host == "node":
            self.command = [args.node, "--no-warnings", NODE_HOSTS, "wasi", str(wasm), zone]
        else:
            compiled = work / "calcvba-run-modules.cwasm"
            subprocess.run([args.wasmtime, "compile", str(wasm), "-o", str(compiled)], check=True)
            self.command = [args.wasmtime, "run", "--allow-precompiled", f"--env=TZ={zone}"]
            self.command += ["--env=TMPDIR=/c/Temp", "--env=HOME=/c", str(compiled)]

    def run(self, name, modules, flags):
        """Run the first module's Run; return (stage, text)."""
        root = pathlib.Path(tempfile.mkdtemp(prefix=f"{name}-", dir=self.work))
        (root / "Temp").mkdir()
        names = []
        for module, suffix, source in modules:
            (root / f"{module}{suffix}").write_text(source, encoding="utf-8")
            names.append(f"{module}{suffix}")
        entry = modules[0][0] + ".Run"
        if self.host == "wasmtime":
            command = self.command[:2] + [f"--dir={root}::/c"] + self.command[2:]
            command += ["--drive", "C=/c"] + flags + [entry] + [f"/c/{n}" for n in names]
            env = None
        elif self.host == "node":
            command = self.command + [str(root), "--drive", "C=/c"] + flags + [entry]
            command += [f"/c/{n}" for n in names]
            env = None
        else:
            drive = [] if os.name == "nt" else ["--drive", f"C={root}"]
            command = self.command + ["--backend", self.backend] + drive + flags + [entry]
            command += [str(root / n) for n in names]
            env = {k: v for k, v in os.environ.items() if k != "XDG_CONFIG_HOME"}
            temp = str(root / "Temp")
            env.update(TMPDIR=temp, TEMP=temp, TMP=temp, HOME=str(root))
        try:
            done = subprocess.run(command, capture_output=True, timeout=600, cwd=root, env=env)
            stage, text = process_outcome(done, "calcvba-run-modules")
        except subprocess.TimeoutExpired:
            stage, text = "infrastructure", "timeout"
        except OSError as error:
            stage, text = "infrastructure", str(error)
        shutil.rmtree(root, ignore_errors=True)
        if stage == "completed" and text.endswith("\n"):
            text = text[:-1]
        return stage, text


class NodeWorkerRunner:
    """Runs each project as one runVba call (examples/browser) in a Node process of its own."""

    def __init__(self, args, work):
        self.node = args.node
        self.work = work
        self.site = browser_site(work)
        self.zone = os.environ.get("TZ") or local_zone()

    def run(self, name, modules, flags):
        """Run the first module's Run; return (stage, text)."""
        job = pathlib.Path(tempfile.mkdtemp(prefix=f"{name}-", dir=self.work)) / "job.json"
        job.write_text(json.dumps(browser_job(name, modules, flags, self.zone)), encoding="utf-8")
        command = [self.node, "--no-warnings", NODE_HOSTS, "worker", str(self.site), str(job)]
        try:
            done = subprocess.run(command, capture_output=True, timeout=600)
            stage, text = process_outcome(done, "node worker")
        except subprocess.TimeoutExpired:
            stage, text = "infrastructure", "timeout"
        except OSError as error:
            stage, text = "infrastructure", str(error)
        shutil.rmtree(job.parent, ignore_errors=True)
        return stage, text

    def close(self):
        pass


def browser_site(work):
    """The browser worker's files in one folder."""
    site = work / "site"
    site.mkdir()
    for name in ("runner.mjs", "worker.mjs", "code.mjs"):
        shutil.copy(ROOT / "examples/browser" / name, site / name)
    shutil.copy(ROOT / "target/wasm32-unknown-unknown/debug/calcvba_host.wasm", site)
    return site


def browser_job(name, modules, flags, zone):
    """The runVba call that runs the first module's Run."""
    (main, _, entry), others = modules[0], modules[1:]
    if main == "Main":
        entry += "\nPublic Function Main() As String\n    Main = Run()\nEnd Function\n"
    return {
        "source": entry,
        "options": {
            "locale": flags[flags.index("--locale") + 1] if "--locale" in flags else "en-US",
            "timeZone": zone,
            "settingsKey": name,
            # As the other hosts' runs: a C:\\Temp folder that TEMP names.
            "files": {"C:\\Temp": None},
            "modules": [{"name": m, "source": src, "class": suffix == ".cls"}
                        for m, suffix, src in others],
        },
    }


BROWSER_PAGE = """<!doctype html><meta charset="utf-8"><title>host-probes</title>
<script type="module">
import { runVba } from "./runner.mjs";
const jobs = Number(new URLSearchParams(location.search).get("jobs"));
async function loop() {
    for (;;) {
        const next = await fetch("/next", { method: "POST" });
        if (next.status !== 200) return;
        const job = await next.json();
        let stage = "completed", text;
        try {
            text = await runVba(job.source, job.options);
        } catch (error) {
            stage = error?.stage ?? "infrastructure";
            text = String(error?.message ?? error);
        }
        await fetch("/done", { method: "POST", body: JSON.stringify({ id: job.id, stage, text }) });
    }
}
await Promise.all(Array.from({ length: jobs }, loop));
</script>
"""


class ChromiumRunner:
    """Runs each project as one runVba call (examples/browser) in a headless Chromium page
    served from loopback: the page takes jobs from /next and posts each result to /done."""

    def __init__(self, chromium, work, jobs):
        site = browser_site(work)
        (site / "probes.html").write_text(BROWSER_PAGE, encoding="utf-8")
        self.zone = os.environ.get("TZ") or local_zone()
        self.jobs = queue.Queue()
        self.results = {}
        self.serial = itertools.count()
        self.lock = threading.Lock()
        runner = self

        class Handler(http.server.SimpleHTTPRequestHandler):
            extensions_map = {".mjs": "text/javascript", ".wasm": "application/wasm",
                              ".html": "text/html", "": "application/octet-stream"}

            def __init__(self, *args, **kwargs):
                super().__init__(*args, directory=str(site), **kwargs)

            def log_message(self, *args):
                pass

            def do_POST(self):
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                if self.path == "/next":
                    job = runner.jobs.get()
                    if job is None:
                        runner.jobs.put(None)
                        self.send_response(204)
                        self.end_headers()
                        return
                    payload = json.dumps(job).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                elif self.path == "/done":
                    result = json.loads(body)
                    with runner.lock:
                        done = runner.results[result["id"]]
                    done["result"] = (result["stage"], result["text"])
                    done["event"].set()
                    self.send_response(204)
                    self.end_headers()
                else:
                    self.send_error(404)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{self.server.server_address[1]}/probes.html?jobs={jobs}"
        self.browser = subprocess.Popen(
            # The page runs only this script's loopback site; Ubuntu's AppArmor refuses
            # Chromium's user-namespace sandbox (as Playwright, run without the sandbox).
            [chromium, "--headless", "--no-sandbox", "--no-first-run", "--disable-gpu",
             f"--user-data-dir={work / 'profile'}", url],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )

    def run(self, name, modules, flags):
        """Run the first module's Run; return (stage, text)."""
        id = next(self.serial)
        job = browser_job(f"{name}-{id}", modules, flags, self.zone)
        done = {"event": threading.Event()}
        with self.lock:
            self.results[id] = done
        self.jobs.put({"id": id, **job})
        for _ in range(600):
            if done["event"].wait(1):
                return done["result"]
            if self.browser.poll() is not None:
                return "infrastructure", f"chromium exited with {self.browser.returncode}"
        return "infrastructure", "timeout"

    def close(self):
        self.jobs.put(None)
        self.browser.terminate()
        try:
            self.browser.wait(30)
        except subprocess.TimeoutExpired:
            self.browser.kill()
        self.server.shutdown()


def playwright_chromium():
    found = sorted(pathlib.Path.home().glob(
        ".cache/ms-playwright/chromium_headless_shell-*/chrome-headless-shell-linux64/chrome-headless-shell"))
    return str(found[-1]) if found else "chrome-headless-shell"


def local_zone():
    try:
        return str(pathlib.Path("/etc/localtime").resolve()).split("zoneinfo/", 1)[1]
    except (IndexError, OSError):
        return "UTC"


def main_module(module):
    return ("Main", ".bas", f"Public Function Run() As String\n    Run = {module}.Run()\nEnd Function\n")


# Each spec-pass .excel.txt refusal records the VBE message and selected source.
# Map that case to CalcVBA's diagnostic code and the detail that identifies its cause.
SPEC_COMPILE_DIAGNOSTICS = {
    "CmpByRefVariantElem": ("BIND-E-BYREF-TYPE-MISMATCH", "ByRef argument type mismatch"),
    "CmpCallByVal": ("BIND-E-TYPE-MISMATCH", "Type mismatch"),
    "CmpCatBytes": ("BIND-E-TYPE-MISMATCH", "Type mismatch"),
    "CmpCcDup": ("SYM-E-SYNTAX", "Duplicate definition: conditional compilation constant"),
    "CmpCcString": ("SYM-E-SYNTAX", "Type mismatch: conditional compilation condition is a string"),
    "CmpEnumFwd": ("SYM-E-INVALID-CONST-VALUE", "invalid constant value for `X`"),
    "CmpNamedThenPos": ("BIND-E-MALFORMED-CONSTRUCT", "positional argument cannot follow named argument"),
    "CmpOptBase2": ("SYN-E-PARSE", "Expected: 0 or 1"),
    "CmpOptCompareFoo": ("SYN-E-PARSE", "Expected: Text or Binary"),
    "CmpOptExplicit2": ("SYN-E-PARSE", "Duplicate Option statement"),
    "CmpPropMismatch": ("SYM-E-INCOMPATIBLE-PROPERTY-ACCESSOR", "incompatible Property Let accessor"),
}
COMPILE_DIAGNOSTIC = re.compile(r"(?:[^:]+: compile: )?error \[[^:\]]+:([A-Z0-9-]+)\]: (.*)")


def matches_compile_refusal(module, stage, text):
    expected = SPEC_COMPILE_DIAGNOSTICS.get(module)
    if stage != "compile" or expected is None:
        return False
    actual = COMPILE_DIAGNOSTIC.match(text)
    code, detail = expected
    return actual is not None and actual[1] == code and detail in actual[2]


def spec(runner, pool, locale):
    test = (TESTS / "it/spec_pass_excel.rs").read_text(encoding="utf-8")
    modules = rust_list(test, "const CASES: &[(&str, &str, &str)] = cases!(", ");")
    file_keys = set(rust_list(test, "const FILE_KEYS: &[&str] = &["))
    speck = (SPEC / "SpecK.cls").read_text(encoding="utf-8")
    flags = list(locale)

    def one(module):
        source = (SPEC / f"{module}.bas").read_text(encoding="utf-8")
        expected = (SPEC / f"{module}.excel.txt").read_text(encoding="utf-8").replace("\r\n", "\n")
        # A refusal has just the measured module as compiler input. In particular,
        # a failure to build the forwarding entry must not count as its refusal.
        mods = [(module, ".bas", source)]
        if not expected.startswith("compile error:"):
            mods.insert(0, main_module(module))
        if module == "SpecExpr":
            mods.append(("SpecK", ".cls", speck))
        return module, expected, runner.run(module, mods, flags)

    rows = matched = refusals = refused = file_rows = file_matched = 0
    differences = []
    for module, expected, (stage, text) in pool.map(one, modules):
        if expected.startswith("compile error:"):
            refusals += 1
            if matches_compile_refusal(module, stage, text):
                refused += 1
            else:
                differences.append(("spec", module, expected.splitlines()[0], f"{stage}: {text[:200]}"))
            continue
        ok = stage == "completed"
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


# Excel and PowerShell both reported 0x10000010 for newly created folders under
# AppData/Local/Temp and 0x10 under C:/Work on the same NTFS volume (dc-2r0xe).
TEMP_DIRECTORY_ANSWERS = {
    ("P_GetAttr", "GetAttr.6=Long:268435472"): "GetAttr.6=Long:16",
    ("P_GetAttr", "GetAttr.16=Long:268435472"): "GetAttr.16=Long:16",
    ("P_MkDir", "MkDir.1=String:[n1,268435472]"): "MkDir.1=String:[n1,16]",
}


def library(runner, pool, locale, with_heavy):
    test = (TESTS / "vba_library_excel.rs").read_text(encoding="utf-8")
    windows_only = set(rust_list(test, "const WINDOWS_ONLY_PREFIX: &[&str] = &["))
    heavy = {}
    for module, case in re.findall(r'\("(P_\w+)",\s*(\d+)\)', test.split("const HEAVY", 1)[1].split("];", 1)[0]):
        if not with_heavy:
            heavy.setdefault(module, []).append(int(case))
    fmt = (LIBRARY / "ProbeFmt.bas").read_text(encoding="utf-8")
    flags = list(locale)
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

        stage, text = runner.run(module, mods(source), flags)
        if stage == "completed":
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
                stage_k, text_k = runner.run(f"{module}-{k}", mods(isolate(source, k, numbers)), flags)
                if stage_k == "completed":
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
            if have == want or have == TEMP_DIRECTORY_ANSWERS.get((module, want)):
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
    hosts = ["native", "wasmtime", "node", "chromium", "node-worker"]
    parser.add_argument("--host", choices=hosts, required=True)
    parser.add_argument("--backend", choices=["vm3", "jit"], default="vm3")
    parser.add_argument("--runner", help="the native calcvba-run-modules (default target/debug)")
    parser.add_argument("--wasmtime", default="wasmtime")
    parser.add_argument("--node", default="node")
    parser.add_argument("--chromium", default=None)
    parser.add_argument("--suite", choices=["spec", "library", "all"], default="all")
    parser.add_argument("--heavy", action="store_true", help="run the HEAVY library cases too")
    parser.add_argument("--host-settings", action="store_true",
                        help="native: this machine's regional settings in place of en-ZA")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    if args.backend == "jit" and args.host in ("wasmtime", "node"):
        parser.error("the JIT runs on native hosts and in a browser's worker only")
    if args.host_settings and args.host != "native":
        parser.error("--host-settings is for native hosts")
    locale = [] if args.host_settings else ["--locale", "en-ZA"]
    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    work = pathlib.Path(tempfile.mkdtemp(prefix="host-probes-"))
    if args.host == "chromium":
        runner = ChromiumRunner(args.chromium or playwright_chromium(), work, args.jobs)
    elif args.host == "node-worker":
        runner = NodeWorkerRunner(args, work)
    else:
        runner = Runner(args, work)
    summary = {"host": args.host, "backend": args.backend}
    differences = []
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        if args.suite in ("spec", "all"):
            summary["spec"], diffs = spec(runner, pool, locale)
            differences += diffs
        if args.suite in ("library", "all"):
            summary["library"], diffs = library(runner, pool, locale, args.heavy)
            differences += diffs
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    with open(out / "differences.tsv", "w", encoding="utf-8") as tsv:
        for row in differences:
            tsv.write("\t".join(field.replace("\t", " ").replace("\n", "\\n") for field in row) + "\n")
    if args.host == "chromium":
        runner.close()
    shutil.rmtree(work, ignore_errors=True)
    print(json.dumps(summary))


if __name__ == "__main__":
    sys.exit(main())
