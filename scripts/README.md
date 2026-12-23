# Scripts

`check.ps1` is the repository check: fmt, strict Clippy and workspace tests.
It excludes four registry-writing COM record fixtures, just as the previous
NoRegistry check did. It does not run live Excel tests.

`run-wasm.mjs` runs a WebAssembly build of a test suite or program in Node and
instantiates what the JIT writes. Its header has the commands. `run-wasm-known-failures.txt`
lists the tests that cannot pass there; DNA Calc's nightly build compares with it.

`vbacli` runs CalcVBASkills, the agent CLI over the compiler (see
`tools/calcvba-skills/skills/calcvba-skills/SKILL.md`); it builds the release
binary on first use.

`run-smoke.ps1` runs the small CLI fixture. `run-*-oracle.ps1` scripts run
specific Excel/VBA comparisons. The current hosting comparisons accept a
matching `-RuntimeTestExecutable` built with `cargo test --no-run`.
`run-xlsm-suite.ps1` runs the saved-workbook corpus.

`host-probes.py` runs the Excel-answered spec-pass and vba-library probes in
windows-faithful mode on one host, and counts the lines that match Excel:
natively on VM3 or the JIT and under a WASI runtime (through the
`calcvba-run-modules` binary of calcvba-host), or as the examples/browser
worker in a headless Chromium or a Node worker thread. Its header has the
build command for each. Comparing two hosts' `differences.tsv` gives the lines
that differ between hosts. On Linux `cargo test -p calcvba-host --test it
excel_probes::` runs it natively.

The Excel helper scripts retain process ownership, UIA modal handling and
explicit VBE compilation. `test-excel-vba-oracle.ps1` checks that handling
without launching Excel. Never change macro security or registrations to make
an oracle run succeed; never dismiss or terminate another run's processes.
Generated observations belong under `temp/`, not in the source tree.
