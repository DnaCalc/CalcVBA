# Scripts

`check.ps1` is the repository check: fmt, strict Clippy and workspace tests.
It excludes four registry-writing COM record fixtures, just as the previous
NoRegistry check did. It does not run live Excel tests.

`vbacli` runs CalcVBASkills, the agent CLI over the compiler (see
`tools/calcvba-skills/skills/calcvba-skills/SKILL.md`); it builds the release
binary on first use.

`run-smoke.ps1` runs the small CLI fixture. `run-*-oracle.ps1` scripts run
specific Excel/VBA comparisons. The current hosting comparisons accept a
matching `-RuntimeTestExecutable` built with `cargo test --no-run`.
`run-xlsm-suite.ps1` runs the saved-workbook corpus.

`host-probes.py` runs the Excel-answered spec-pass and vba-library probes on
VM3 in windows-faithful mode on one host, natively or under Wasmtime (through
the `calcvba-run-modules` binary of calcvba-host) or in a headless Chromium
(through the examples/browser worker), and counts the lines that match Excel. Comparing two hosts' `differences.tsv` gives the lines that
differ between hosts.

The Excel helper scripts retain process ownership, UIA modal handling and
explicit VBE compilation. `test-excel-vba-oracle.ps1` checks that handling
without launching Excel. Never change macro security or registrations to make
an oracle run succeed; never dismiss or terminate another run's processes.
Generated observations belong under `temp/`, not in the source tree.
