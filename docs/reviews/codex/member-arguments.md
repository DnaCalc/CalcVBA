# JIT can run a property getter after an earlier argument should have stopped the call

**Repaired in [7b168006e](https://github.com/DnaCalc/CalcVBA/commit/7b168006edfd7f666313d02928dfe567da9fc30f) · 2026-12-29**

Verified on a clean Linux build of that commit. Both engines now print `VALUES:i32:13|i32:0`. They also agree on all the controls below, including error 13 with a missing second object, and on 36 combinations of direct, named and `CallByName` arguments. The getter runs only for arguments reached before a failure.

## Original failure

A macro passes two arguments to a method through an `Object`. The first cannot become a number. Even though the method body never runs, the JIT executes user code to read the second argument. This can change a workbook or replace the error that the caller handles.

Reproduced with a clean build of CalcVBA master `c95f5e977e47ec21530ec2fbcb1a7b094c2be265` on Linux. The relevant change is `94c40fe89`.

## Reproduce

The [project](cases/member-arguments/Caller.basproj) consists of [Main.bas](cases/member-arguments/Main.bas) and [Pair.cls](cases/member-arguments/Pair.cls). From the repository root, run

```sh
cargo build -p calcvba-cli
for engine in vm3 jit
do
    target/debug/calcvba-cli run-project docs/reviews/codex/cases/member-arguments/Caller.basproj \
        --backend "$engine" --dump-values
done
```

VM3 prints `VALUES:i32:13|i32:0`. JIT prints `VALUES:i32:13|i32:1`. The two fields are the error number and the number of default property reads. The getter increments a public variable. The method has an empty body.

VM3 is the reference here. With `p.Take "bad", p`, the type mismatch converting `"bad"` to the first `Long` stops argument binding. Expect error 13 and zero reads on both engines. This comparison needs no assumption about Excel.

## Controls

| Call or single change | VM3 | JIT |
|---|---|---|
| `p.Take 7, p` | 0, one read | 0, one read |
| `p.Take "bad", 8` | 13, zero reads | 13, zero reads |
| `CallByName p, "Take", VbMethod, "bad", p` | 13, zero reads | 13, one read |
| Declare `Dim missing As Object` and call `p.Take "bad", missing` | 13, zero reads | 91, zero reads |

The last row also reproduces with the getter removed. With a valid first argument and `missing`, both report 91. Repeated in separate builds with Rust 1.94.1 and 1.101.0. Checked both trackers and prior reviews for this order of conversions and getter calls. No matching report found.

## Likely cause

In `crates/calcvba-jit/src/helpers.rs:3456–3471`, the JIT computes the defaults for the entire argument list before it seeds the frame. In `runtime.rs:2367–2404`, `member_argument_defaults` may run user code for a later argument. Only afterward does `seed_jit_member_frame_args` convert the earlier value (`runtime.rs:2464`). VM3 reads and converts one argument at a time (`crates/calcvba-vm3/src/lib.rs:7683–7690`, also 4838–4840 and 4872–4874).

Check copied ByRef arguments, named arguments and indexed property assignments for the same ordering. The `CallByName` variation above already shows a second route to this fault.
