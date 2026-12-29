# The build points to a comment in a different module

**Open, 2026-12-29.** A developer following the build error opens `Notes.bas`, which has no procedures. The Excel call that prevents the standalone build is in `SheetMath.bas`. Both the human message and the JSON diagnostic name the wrong file and show the comment as the source.

Reproduced on an isolated clean build of CalcVBA master `3a3215f11b3341808c6887b8a702f450a1c70393`, Linux x86-64, debug, default settings. No Excel session or program execution is needed.

## Reproduce

The [project](cases/build-comment/Book.basproj) lists [Notes.bas](cases/build-comment/Notes.bas) before [SheetMath.bas](cases/build-comment/SheetMath.bas). The first contains a constant and the comment `' Sub Main updates the daily total.` The second contains the only `Sub Main`, which uses `Range("A1").Value = 1`.

```sh
cargo build -p calcvba-cli
target/debug/calcvba-cli build docs/reviews/codex/cases/build-comment/Book.basproj \
    --target Exe --out-dir target/review-build-comment --diagnostic-format json
```

The command correctly exits 1 with `BUILD-E-NATIVE-EXPORT` and explains that the code uses Excel's own objects. Inspect `diagnostics[0].source`, or use `--diagnostic-format human`.

| Text on line 2 of Notes.bas | Reported place | Expected place |
|---|---|---|
| `' Sub Main updates the daily total.` | Notes.bas:2:1 | SheetMath.bas:3:1 |
| `' Main updates the daily total.` | SheetMath.bas:3:1 | SheetMath.bas:3:1 |
| `Private Const HelpText As String = "Sub Main updates the daily total."` | Notes.bas:2:1 | SheetMath.bas:3:1 |

`crates/calcvba-cli/tests/it/build_errors.rs:122–137` expects this refusal to identify the procedure declaration at column 1. Changing only a comment cannot move it. All three rows also reproduced with `ActiveCell.Value = 6` and `ActiveSheet.Cells(1, 1).Value = 37`. The eight separate checks of class binding errors found the right line with and without a comment, LF or CRLF, `Exe` and `OxImage`.

## Where to look

`crates/calcvba-build/src/native.rs:590–622` scans successive words on every source line. The first `Sub Main` pair qualifies even inside a comment or a string. `src/place.rs:33–51` in that crate translates that location into file coordinates, and `crates/calcvba-cli/src/main.rs:636–647` publishes it. Check `Function`, `Property` and same-named private procedures in different modules too. The prior review of entry-point parsing (FE-07) concerns project loading, not these diagnostic locations. No matching report found in the trackers or reviews.
