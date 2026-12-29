# A ByRef call can replace a different array element

**Repaired in [d6eaf8dfa](https://github.com/DnaCalc/CalcVBA/commit/d6eaf8dfa3cead2180efa7ac405d2827fdaa56ab) · 2026-12-29 · VM3 and JIT**

Verified on a clean Linux build of `7b168006edfd7f666313d02928dfe567da9fc30f`. Both engines now print `VALUES:i32:1|string:"Collection/Nothing"`. In 15 further cases with five subscript expressions and three index types, two unrelated collections kept their items. The subscript function ran once when used.

## Original failure

Reproduced on CalcVBA master `c95f5e977e47ec21530ec2fbcb1a7b094c2be265` with a clean Linux build. The caller passes one collection by reference. If the procedure changes the index variable after assigning the collection, the assignment lands in another slot. Anything already there is lost.

## Reproduce

From this checkout, with the [small program](cases/byref-array-index.bas) present, run

```sh
cargo build -p calcvba-cli
for engine in vm3 jit
do
    target/debug/calcvba-cli run docs/reviews/codex/cases/byref-array-index.bas \
        --backend "$engine" --dump-values | cut -d '|' -f 1,2
done
```

Each prints `VALUES:i32:1|string:"Nothing/Collection"`. Expect `VALUES:i32:1|string:"Collection/Nothing"`.

The module variable `i` starts at zero. The array and formal parameter both have element type `Collection`. The caller passes `a(i)`. The procedure sets its argument **before** it assigns 1 to `i`. The copy-out contract in [lower.rs, lines 4010–4016](../../../crates/calcvba-ir/src/elaborate/lower.rs#L4010-L4016) requires writing back into the place the argument came from. This is an internal consistency check, with no claim about an Excel run.

## Controls on both engines

- Change just the call to `AssignItem a(0)`. Both now report `Collection/Nothing`.
- To see a loss, insert `Set a(1) = New Collection` and `a(1).Add 42` before the call. Replace `TypeName(a(1))` in the answer with `a(1).Count`. Both report `Nothing/0`. Using the literal index gives `Collection/1` and preserves the item.
- The two-slot case also fails with an array of `Object` and a `Collection` parameter. Changing both to `Object` gives the expected result.

## Likely cause

In `crates/calcvba-ir/src/elaborate/lower.rs`, lines 3886–3892 select `copy_in_object` (3818–3834). The temporary keeps the value, but the destination is a clone of the expression plus selected cached operands (3775–3802). In `lower/real.rs`, lines 189–198 and 341–364, only parts containing calls are cached. A simple read of `i` is missing. When `emit_arg_writebacks` calls `store_to_copy` at `lower.rs:4047`, the destination can see the new index.

The class-member call path around `lower.rs:3956` and other copies made by `copy_in_place_as` deserve the same check with changing subscripts. Agreement between the engines alone cannot detect this shared lowering error.

Checked both trackers and prior reviews. The array locking and ReDim cases concern changing the array itself. Here its size and identity stay fixed.
