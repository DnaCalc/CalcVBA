# VBA test inputs

Source fixtures here feed parser tests, VM3/JIT comparisons, focused runtime
regressions and benchmarks. `crates/calcvba-differential` compares source results
and full Err state; its golden snapshot retains expected VM3 observations.
Captured Excel return values and their VBA probes live under `oracle/`.

- `tests/`: individual language and library examples.
- `integration/`: module and referenced-project source fixtures.
- `jit_v2/`: focused JIT inputs, including shared native-call ABI cases.
- `vm_package/`: package and value-model source inputs.
- `golden/`, `harness/`, `divergences/`: expected values and additional probes.
- `vba-runtime-atlas/`: the runtime surface against Excel VBA's stored bits, row by row
  (inventory, status lines, the probe module both sides run, row sets and Excel answers).

Run `./scripts/check.ps1` for the ordinary repository check. Live Excel
comparisons are opt-in; see the root README and `scripts/README.md`.

Third-party corpus VBA runs under the Safe capability policy unless approved.
Riff and Wasabi (`.external/vba-corpus/`, and DnaCalc's
`crates/calc-vba/tests/corpus/`, approved in its `policy-approvals.json`) may run
unguarded, with real `Declare` and COM calls, in tests on the Windows development
machine: owner decision 2026-11-13, until something gives reason for concern.
