#!/usr/bin/env python3
"""The second question set: the order of calls in an expression, and how deep one may nest (dc-ocdkd).

Each case is a VBA snippet whose answer is text. Most call logging functions: `DD("A", x)` appends A to
the log and returns the Double x; `LL`, `SS`, `VV`, `FF` do so for a Long, String, Variant and Single.
The modules More and Last are a second and a third run, each written after the answers of the one before.
Usage: python3 -I order.py                       rewrites VOrder*.bas, VOrderBox.cls and spec-order.json
       python3 -I order.py save <results.json>    writes order-excel.tsv from the Excel run
"""
import json
import os
import random
import re
import sys
from fractions import Fraction as F

HERE = os.path.dirname(os.path.abspath(__file__))
CASES = []


def q(module, cid, body):
    CASES.append((module, cid, body))


def log(cid, *lines):
    """The answer is the log."""
    q("Calls", cid, "\n".join(lines) + "\ns = gLog")


def z(cid, expr):
    log(cid, "z = " + expr)


a, b, c, d, e = (f'DD("{n}", {v})' for n, v in zip("ABCDE", (2, 3, 4, 5, 6)))
z("sum.3", f"{a} + {b} + {c}")
z("sum.4", f"{a} + {b} + {c} + {d}")
z("product.sum", f"{a} * {b} + {c} * {d}")
z("sum.product", f"({a} + {b}) * ({c} + {d})")
z("right.3", f"{a} - ({b} - {c})")
z("right.4", f"{a} - ({b} - ({c} - {d}))")
z("five", f"{a} + {b} * {c} - {d} / {e}")
z("neg", f"-{a} + {b}")
z("literal.left", f"1 + {a} * {b}")
z("literal.between", f"{a} * 2 + {b}")
z("pow.3", f"{a} ^ {b} ^ {c}")
z("mul.pow", f"{a} * {b} ^ {c}")
z("intdiv", f"{a} \\ {b}")
z("mod", f"{a} Mod {b} + {c}")
z("nested.left", f'DD("A", {b}) + {c}')
z("nested.right", f'{c} + DD("A", {b})')
z("nested.sum", f'DD("A", {b} + {c}) + {d}')
z("nested.sum.right", f'{d} + DD("A", {b} + {c}) * {e}')
z("nested.deep", f'DD("A", DD("B", {c})) + DD("D", {e})')
z("nested.two", f'Two("X", {a}, {b}) + {c}')
z("nested.two.right", f'{c} + Two("X", {a}, {b})')
z("args", f'Two("X", {a}, {b})')
z("args.sum", f'Two("X", {a} + {b}, {c} * {d})')
z("sqr.left", f"Sqr({a}) + {b}")
z("sqr.right", f"{a} + Sqr({b})")
z("sqr.three", f"Sqr({a}) * Sqr({b}) + Sqr({c})")
z("abs.left", f"Abs({a}) + {b}")
z("abs.three", f"Abs({a}) * Abs({b}) + Abs({c})")
z("cdbl.three", f"CDbl({a}) * CDbl({b}) + CDbl({c})")
z("clng.three", f"CLng({a}) * CLng({b}) + CLng({c})")
z("paren.three", f"(({a}) * ({b})) + ({c})")
la, lb, lc = 'LL("A", 2)', 'LL("B", 3)', 'LL("C", 4)'
z("long.2", f"{la} + {lb}")
z("long.3", f"{la} * {lb} + {lc}")
z("long.right", f"{la} - {lb} * {lc}")
z("long.intdiv", f"{la} \\ {lb} + {lc}")
z("long.div", f"{la} / {lb}")
z("long.double", f'{la} * {b} + {lc}')
fa, fb, fc = 'FF("A", 2)', 'FF("B", 3)', 'FF("C", 4)'
z("single.3", f"{fa} * {fb} + {fc}")
va, vb, vc = 'VV("A", 2#)', 'VV("B", 3#)', 'VV("C", 4#)'
z("variant.2", f"{va} + {vb}")
z("variant.3", f"{va} * {vb} + {vc}")
z("variant.right", f"{va} - {vb} * {vc}")
z("variant.mixed", f"{a} * {vb} + {c}")
z("variant.cdbl", f"CDbl({va}) * CDbl({vb}) + CDbl({vc})")
sa, sb, sc = 'SS("A", "x")', 'SS("B", "y")', 'SS("C", "z")'
log("string.2", f"t = {sa} & {sb}")
log("string.3", f"t = {sa} & {sb} & {sc}")
log("string.plus", f"t = {sa} + {sb}")
log("string.len", f"z = Len({sa}) + Len({sb}) * Len({sc})")
log("string.cstr", f"t = CStr({a}) & CStr({b})")
log("compare.if", f"If {a} > {b} Then z = 1")
log("compare.sums", f"If {a} + {b} > {c} + {d} Then z = 1")
log("compare.long", f"If {la} > {lb} Then z = 1")
log("compare.string", f"If {sa} = {sb} Then z = 1")
log("compare.variant", f"If {va} = {vb} Then z = 1")
log("logic.compares", f"If {a} > 0 And {b} > 0 Then z = 1")
log("logic.long", f"z = {la} And {lb}")
log("logic.three", f"If {a} > 0 And {b} > 0 Or {c} > 0 Then z = 1")
log("logic.not", f"If Not ({a} > {b}) Then z = 1")
log("index.left", f"z = gR({la}) + {b}")
log("index.right", f"z = {a} + gR({lb})")
log("index.two", f"z = gR({la}) + gR({lb}) * gR({lc})")
log("index.pair", f"z = gR2({la}, {lb})")
log("index.store", f"gR({la}) = {b} + {c}")
log("byval.iif", f"z = IIf({a} > 0, {b}, {c}) + {d}")
log("select", f"Select Case {a}\n    Case {b} To {c}: z = 1\n    Case {d}: z = 2\nEnd Select")
log("for", f"For z = {a} To {b} Step {c}\nNext z")
log("object.early", 'Dim o As VOrderBox\nSet o = New VOrderBox\nz = o.Say("A", 2) * o.Say("B", 3) + o.Say("C", 4)')
log("object.late", 'Dim o As Object\nSet o = New VOrderBox\nz = o.Say("A", 2) * o.Say("B", 3) + o.Say("C", 4)')
log("object.property", 'Dim o As VOrderBox\nSet o = New VOrderBox\nz = o.Unit + DD("B", 3) * o.Unit')
log("object.mixed", 'Dim o As VOrderBox\nSet o = New VOrderBox\nz = DD("A", 2) + o.Say("B", 3) + DD("C", 4)')


def value(cid, *lines):
    """The answer is z, written out."""
    q("Values", cid, "\n".join(lines) + "\ns = Dot(CStr(z))")


# Which reads see what a call changed. Bump adds 1 to gX and answers 10, as BumpL to gL, BumpS to gS.
value("read.after.call", "gX = 1", "z = Bump() * 100 + gX")
value("read.product", "gX = 1", "z = gX * 100 + Bump()")
value("read.both", "gX = 1", "z = gX + 100 * Bump() + 1000 * gX")
value("read.sum.paren", "gX = 1", "z = (gX + 100) * Bump()")
value("read.argument", "gX = 1", "z = gX * 100 + DD(\"A\", gX) + Bump()")
value("read.argument.call", "gX = 1", "z = gX * 100 + DD(\"A\", Bump())")
value("read.sqr", "gX = 1", "z = Sqr(gX) * 100 + Bump()")
value("read.cdbl", "gX = 1", "z = CDbl(gX) * 100 + Bump()")
value("read.array", "gR(1) = 1", "z = gR(1) * 100 + BumpR()")
value("read.index", "gL = 1", "gR(1) = 1", "gR(2) = 2", "z = gR(gL) * 100 + BumpL()")
value("read.long", "gL = 1", "z = gL * 100 + BumpL()")
value("read.long.plain", "gL = 1", "z = gL + BumpL()")
value("read.variant", "gV = 1#", "z = gV * 100 + BumpV()")
value("read.variant.plain", "gV = 1#", "z = gV + BumpV()")
value("read.compare", "gX = 1", "z = CDbl(gX = 1) * 100 + Bump()")
value("read.compare.direct", "gX = 1", "If gX = Bump() - 9 Then z = 1")
value("read.string", 'gS = "1"', "t = gS & BumpS()", "z = Val(t)")
value("read.local", "Dim x As Double", "x = 1", "z = x * 100 + BumpBy(x)")
value("read.local.long", "Dim x As Long", "x = 1", "z = x * 100 + BumpByL(x)")
value("read.argument.byref", "gX = 1", "z = Two(\"X\", gX, Bump())")
value("read.argument.expression", "gX = 1", "z = Two(\"X\", gX * 100, Bump())")
value("read.property", "gX = 1", "Dim o As VOrderBox", "Set o = New VOrderBox", "z = gX * 100 + o.Bump")
value("read.property.late", "gX = 1", "Dim o As Object", "Set o = New VOrderBox", "z = gX * 100 + o.Bump")
value("read.rnd", "Rnd -1", "Dim p As Single, r As Single", "p = Rnd: r = Rnd", "Rnd -1",
      "z = CDbl(Rnd - Rnd)", "z = IIf(z = CDbl(p) - CDbl(r), 1, 2)")
value("read.rnd.three", "Rnd -1", "Dim p As Single, r As Single, w As Single", "p = Rnd: r = Rnd: w = Rnd", "Rnd -1",
      "z = Rnd * 4 + Rnd * 2 + Rnd", "gX = p * 4 + r * 2 + w", "z = IIf(z = gX, 1, 2)")

# Which of two errors is raised, and whether the call ran before it.
q("Values", "error.div.call", "gX = 1\nOn Error Resume Next\nz = kOne / kZero + Bump()\ns = Err.Number & \" \" & gX")
q("Values", "error.index.call", "gX = 1\nOn Error Resume Next\nz = gR(9) + Bump()\ns = Err.Number & \" \" & gX")
q("Values", "error.div.index", "On Error Resume Next\nz = kOne / kZero + gR(9)\ns = CStr(Err.Number)")
q("Values", "error.index.div", "On Error Resume Next\nz = gR(9) + kOne / kZero\ns = CStr(Err.Number)")
q("Values", "error.right.div.index", "On Error Resume Next\nz = kOne + kOne / kZero * gR(9)\ns = CStr(Err.Number)")
q("Values", "error.sqr.index", "On Error Resume Next\nz = Sqr(-kOne) + gR(9)\ns = CStr(Err.Number)")
q("Values", "error.call.call", "On Error Resume Next\nz = Fail(5) + Fail(9)\ns = CStr(Err.Number)")


# How deep. `right` nests to the right: x - (x - (x - ... )).
def right(n, part, last=None):
    text = last or part
    for _ in range(n - 1):
        text = f"({part} - {text})"
    return text


def deep(cid, *lines):
    q("Depths", cid, "\n".join(lines) + "\ns = Dot(CStr(z))")


SUM = "(kOne + kTwo)"
for n in (7, 8, 9):
    deep(f"plain.{n}", "z = " + right(n, "kOne"))
    deep(f"single.{n}", "z = " + right(n, "kSng"))
    deep(f"long.sum.{n}", "z = " + right(n, "kLng / 3"))
    deep(f"last.sqr.{n}", "z = " + right(n, "kOne", "Sqr(kOne)"))
    deep(f"last.sqr.sum.{n}", "z = " + right(n, "kOne", f"Sqr{SUM}"))
    deep(f"last.abs.sum.{n}", "z = " + right(n, "kOne", f"Abs{SUM}"))
    deep(f"last.pow.{n}", "z = " + right(n, "kOne", "(kOne ^ kTwo)"))
    deep(f"last.call.{n}", "z = " + right(n, "kOne", "Give(kOne)"))
    deep(f"last.call.sum.{n}", "z = " + right(n, "kOne", f"Give{SUM}"))
    deep(f"last.index.{n}", "z = " + right(n, "kOne", "gR(kOne + kTwo)"))
    deep(f"last.clng.{n}", "z = " + right(n, "kOne", f"CLng{SUM}"))
    deep(f"last.cdbl.{n}", "z = " + right(n, "kOne", f"CDbl{SUM}"))
    deep(f"last.neg.{n}", "z = " + right(n, "kOne", "(-kTwo)"))
    deep(f"compare.{n}", f"If kTwo > {right(n, 'kOne')} Then z = 1")
    deep(f"argument.{n}", f"z = Give({right(n, 'kOne')})")
    deep(f"first.call.{n}", "z = " + right(n, "Give(kOne)"))
for n in (9, 12):
    deep(f"long.{n}", "z = " + right(n, "kLng"))
    deep(f"variant.{n}", "z = " + right(n, "vOne"))
    deep(f"currency.{n}", "z = " + right(n, "kCur"))
q("Depths", "error.runs.call", f"gX = 1\nOn Error Resume Next\nz = {right(9, 'kOne', 'Bump()')}\ns = Err.Number & \" \" & gX")
q("Depths", "error.or.div", f"On Error Resume Next\nz = kOne / kZero + {right(9, 'kOne')}\ns = CStr(Err.Number)")

# The rest of the precision questions the first run left open. The residual of a product is not 0
# where 64 bits were kept.
R = "s = Bits(z)"
q("Rest", "string.factor", "Dim t1 As String\nt1 = \"1.1\"\nz = t1 * kB - CDbl(t1 * kB)\n" + R)
q("Rest", "string.sum", "Dim t1 As String\nt1 = \"1\"\nz = (t1 + kT) - kOne\n" + R)
q("Rest", "string.div", "Dim t1 As String\nt1 = \"1\"\nz = t1 / kThree - CDbl(1 / 3)\n" + R)
q("Rest", "boolean.sum", "Dim y As Boolean\ny = True\nz = (y + kT) + kOne\n" + R)
q("Rest", "boolean.div", "Dim y As Boolean\ny = True\nz = y / kThree + CDbl(1 / 3)\n" + R)
q("Rest", "date.div", "Dim y As Date\ny = kA\nz = y / kB - CDbl(kA / kB)\n" + R)
q("Rest", "pow.factor", "z = (kA ^ kOne) * kB - CDbl(kA * kB)\n" + R)
q("Rest", "currency.product", "z = kCur * kA - CDbl(kCur * kA)\n" + R)
q("Rest", "currency.sum", "z = (kCur + kT) - kCur\n" + R)
q("Rest", "longlong.sum", "Dim y As LongLong\ny = 1\nz = (y + kT) - kOne\n" + R)
for name, decl, expr in (("string", "Dim y As String\ny = \"1.1\"", "y * kB"), ("string.sum", "Dim y As String\ny = \"1.1\"", "y + kB"),
                         ("boolean", "Dim y As Boolean", "y * kB"), ("date", "Dim y As Date", "y * kB"), ("date.sum", "Dim y As Date", "y + kB"),
                         ("single", "Dim y As Single", "y * y"), ("single.div", "Dim y As Single\ny = 1", "y / y"), ("integer.div", "Dim y As Integer\ny = 1", "y / y"),
                         ("currency", "Dim y As Currency", "y * kB"), ("currency.sum", "Dim y As Currency", "y + kB"), ("abs.date", "Dim y As Date", "Abs(y)"),
                         ("int.single", "Dim y As Single", "Int(y)")):
    q("Rest", "type." + name, f"{decl}\ns = TypeName({expr})")
q("Rest", "compare.single.double", "Dim x As Double, f1 As Single\nf1 = kSng / 3\nx = f1\ns = CStr(kSng / 3 = x)")
q("Rest", "compare.single.sum", "Dim x As Single\nx = kSng / 3\ns = CStr(kSng / 3 = x)")
q("Rest", "compare.variant.range", "Dim v1 As Variant\nv1 = kBig\ns = CStr(kBig * kBig > v1)")
q("Rest", "compare.long", "Dim y As Long\ny = 1\ns = CStr(kOne + kT = y)")
q("Rest", "compare.currency", "s = CStr(kOne + kT = kCur)")
q("Rest", "compare.string", "Dim y As String\ny = \"1\"\ns = CStr(kOne + kT = y)")
q("Rest", "logic.longlong", "Dim y As LongLong\ny = 7\ns = CStr((kHalf + kT) And y)")
q("Rest", "logic.variant", "Dim y As Variant\ny = 7\ns = CStr((kHalf + kT) And y)")
q("Rest", "intdiv.variant", "Dim y As Variant\ny = 1\ns = CStr((kHalf + kT) \\ y)")
q("Rest", "sgn.sum", "z = Sgn(kTiny * kTiny) * kA * kB - CDbl(kA * kB)\n" + R)
q("Rest", "zero.div.zero", "z = (kZero + kZero) / kZero\n" + R)
q("Rest", "range.wide", "z = kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig\n" + R)
q("Rest", "range.minus", "s = CStr(kBig * kBig - kBig * kBig = kZero)")
q("Rest", "negative.zero", "z = -(kZero * kOne)\n" + R)
q("Rest", "next.variant", "Dim v1 As Variant\nFor v1 = kU To 1\n    n = n + 1\nNext v1\ns = CStr(n)")
q("Rest", "next.step", "Dim x As Double\nFor x = kU To 1 Step 0.5\n    n = n + 1\nNext x\ns = CStr(n)")
q("Rest", "next.down", "Dim x As Double\nFor x = 1 - kU To -1 Step -1\n    n = n + 1\nNext x\ns = CStr(n)")
q("Rest", "next.currency", "Dim x As Currency\nFor x = 0.1 To 1 Step 0.3\n    n = n + 1\nNext x\ns = CStr(n)")
q("Rest", "next.date", "Dim x As Date\nFor x = kU To 1\n    n = n + 1\nNext x\ns = CStr(n)")


def once(v, bits):
    k = v.numerator.bit_length() - v.denominator.bit_length()
    if F(2) ** k > v:
        k -= 1
    unit = F(2) ** (k - bits + 1)
    return round(v / unit) * unit


def twice_literals():
    """Two literals whose sum rounds differently through 64 bits."""
    rng = random.Random(20261222)
    while True:
        s, t = f"1.{rng.randrange(10**12, 10**13)}", f"0.00001{rng.randrange(10**8, 10**9)}"
        total = once(F(s), 53) + once(F(t), 53)
        if once(once(total, 64), 53) != once(total, 53):
            return s, t


LIT = twice_literals()
q("Rest", "const.sum.twice", f"Const cS As Double = {LIT[0]} + {LIT[1]}\nz = cS\n" + R)
q("Rest", "literal.sum.twice", f"z = {LIT[0]} + {LIT[1]}\n" + R)
q("Rest", "variant.literal.twice", f"Dim v1 As Variant\nv1 = {LIT[0]} + {LIT[1]}\nz = v1\n" + R)
q("Rest", "const.used", "Const cP As Double = 0.1 * 0.1 - 0.01\nz = cP\n" + R)

# The second run: how far a call moves, which arguments are read last, which error wins.
def more(cid, *lines):
    q("More", cid, "\n".join(lines) + "\ns = gLog")


def number(cid, *lines):
    q("More", cid, "\n".join(lines) + "\ns = Dot(CStr(z))")


def error(cid, *lines):
    """The error a statement raises."""
    q("More", cid, "On Error Resume Next\n" + "\n".join(lines) + "\ns = CStr(Err.Number)")


more("scope.and", f"If {a} > 0 And {b} + {c} > 0 Then z = 1")
more("scope.long", f"z = {la} + CLng({b} + {c})")
more("scope.long.args", f"z = LL(\"A\", {lb}) + CLng({c} + {d})")
more("scope.string", f"t = {sa} & CStr({b} + {c})")
more("scope.variant", f"z = {va} + ({b} + {c})")
more("scope.variant.two", f"z = ({a} + {b}) + {vc} + ({d} + {e})")
more("scope.iif", f"z = IIf({a} + {b} > 0, {c} + {d}, {e})")
more("scope.array", f"v = Array({a} + {b}, {c} + {d})")
more("scope.late", f'Dim o As Object\nSet o = New VOrderBox\nz = o.Say("A", {b} + {c})')
more("scope.late.sum", f'Dim o As Object\nSet o = New VOrderBox\nz = {d} + o.Say("A", {b} + {c})')
more("scope.with", f'With Box("A")\n    z = .Say("B", 1) + {c}\nEnd With')
more("scope.object", f'z = Box("A").Say("B", 1) + Box("C").Say("D", 1)')
more("scope.select", f"Select Case {a} + {b}\n    Case {c} + {d}: z = 1\nEnd Select")
more("scope.for", f"For z = {a} + {b} To {c} + {d} Step {e} + 1\nNext z")
more("scope.if.line", f"If {a} + {b} > 99 Then\nElseIf {c} + {d} > 0 Then\nEnd If")
more("args.long", f'z = TwoL("X", {la}, {lb})')
more("args.long.sum", f'z = TwoL("X", {la}, {lb}) + {c}')
more("args.long.long", f'z = TwoL("X", {la}, {lb}) + {lc}')
more("args.string", f'z = TwoS("X", {sa}, {sb}) + {c}')
more("args.variant", f'z = TwoV("X", {va}, {vb}) + {c}')
more("args.byref", f'z = TwoR("X", {a}, {b}) + {c}')
more("args.sub", f"Sink {a} + {b}, {c} + {d}")
more("args.method", f'Dim o As VOrderBox\nSet o = New VOrderBox\no.Take {a} + {b}, {c} + {d}')
more("args.pow", f"z = ({a} + {b}) ^ ({c} + {d})")
more("store.long", f"gLA({la}) = {lb}")
more("store.long.sum", f"gLA({la}) = {lb} + {lc}")
more("store.double", f"gR({la}) = {b}")
more("store.long.real", f"gR({la}) = {lb}")
more("store.variant", f"gVA({la}) = {vb}")
more("store.string", f"gSA({la}) = {sb}")
more("store.pair", f"gR2({la}, {lb}) = {c} + {d}")
more("store.property", f'Dim o As VOrderBox\nSet o = New VOrderBox\no.Item({la}) = {b} + {c}')
more("store.box", f'Box("A").Unit = {b} + {c}')
more("store.array.function", f'z = gR({la} + {lb}) + gR(CLng(DD("C", 1) + DD("D", 2)))')
more("single.long", f"z = {fa} * {lb} + {fc}")
more("currency.three", f"z = CCur({a}) * CCur({b}) + CCur({c})")
more("date.two", f"z = CDate({a}) + CDate({b}) + CDate({c})")
more("bool.three", f"z = CBool({a}) + CBool({b}) * CBool({c})")
more("round", f"z = Round({a}, 1) + {b}")
more("max.function", f"z = Exp({a}) + Log({b}) + Sin({c})")

# Arithmetic on an infinity a caught overflow left in a variable: the error, and what z then holds.
# Minus, Abs, Int and Fix of one raise nothing (atlas typed-shape).
for name, expr in (("add", "x + kOne"), ("sub", "x - x"), ("mul", "x * kTwo"), ("mul.zero", "x * kZero"), ("div", "x / kTwo"),
                   ("div.into", "kOne / x"), ("div.self", "x / x"), ("neg.add", "-x + kOne"), ("abs.add", "Abs(x + kOne)"),
                   ("compare", "CDbl(x + kOne > kOne)")):
    q("More", "infinity." + name, "Dim x As Double\nOn Error Resume Next\nx = kBig * kBig\nErr.Clear\nz = 7\nz = " + expr
      + "\ns = Err.Number & \" \" & Bits(z)")

for name, kind in (("long", "L"), ("integer", "I"), ("currency", "C"), ("boolean", "B"), ("date", "T"), ("single", "F")):
    number(f"read.{name}", f"Var{kind} = 1", f"z = Var{kind} + Up{kind}()")
number("read.long.compare", "VarL = 1", "z = CLng(VarL = UpL() - 9) * 100 + VarL")
number("read.long.intdiv", "VarL = 1", "z = VarL * 100 \\ UpL()")
number("read.long.negated", "VarL = 1", "z = -VarL + UpL()")
number("read.long.array", "gLA(1) = 1", "z = gLA(1) + UpLA()")
number("read.long.right", "VarL = 1", "z = UpL() + VarL")
number("read.variant.compare", "gV = 1#", "z = CLng(gV = BumpV() - 9) * 100 + gV")
number("read.variant.local", "Dim x As Variant", "x = 1#", "z = x + BumpByV(x)")
number("read.variant.number", "gV = 1#", "z = (gV + 100) + BumpV()")
number("read.variant.array", "gVA(1) = 1#", "z = gVA(1) + UpVA()")
number("read.variant.double", "gX = 1", "gV = 10#", "z = gX + BumpX()")
number("arg.long", "VarL = 1", 'z = TwoL("X", VarL, UpL())')
number("arg.long.expression", "VarL = 1", 'z = TwoL("X", VarL * 100, UpL())')
number("arg.double.right", "gX = 1", 'z = Two("X", Bump(), gX)')
number("arg.double.right.expression", "gX = 1", 'z = Two("X", Bump(), gX * 100)')
number("arg.variant", "gV = 1#", 'z = TwoV("X", gV, BumpV())')
number("arg.variant.expression", "gV = 1#", 'z = TwoV("X", gV * 100, BumpV())')
number("arg.byref", "gX = 1", 'z = TwoR("X", gX, Bump())')
number("arg.byref.expression", "gX = 1", 'z = TwoR("X", gX * 100, Bump())')
number("arg.late", "gX = 1", "Dim o As Object", "Set o = New VOrderBox", 'z = o.Two(gX * 100, Bump())')
number("arg.index", "VarL = 1", "gR2(1, 1) = 5", "z = gR2(VarL, UpL() - 9)")

ZERO, FAR, WIDE = "kOne / kZero", "gR(9)", "kBig * kBig"
error("invalid.then.zero", f"z = kZero / kZero + {ZERO}")
error("zero.then.invalid", f"z = {ZERO} + kZero / kZero")
error("wide.then.zero", f"z = {WIDE} + {ZERO}")
error("zero.then.wide", f"z = {ZERO} + {WIDE}")
error("wide.store.index", f"{FAR} = {WIDE}")
error("zero.store.index", f"{FAR} = {ZERO}")
error("zero.compare", f"If {ZERO} > {FAR} Then z = 1")
error("zero.cdbl", f"z = CDbl({ZERO}) + {FAR}")
error("zero.clng", f"n = CLng({ZERO}) + gLA(9)")
error("zero.clng.wide", f"n = CLng({WIDE}) + gLA(9)")
error("zero.intdiv", f"n = ({ZERO}) \\ gLA(9)")
error("zero.abs", f"z = Abs({ZERO}) + {FAR}")
error("zero.neg", f"z = -({ZERO}) + {FAR}")
error("zero.pow", f"z = ({ZERO}) ^ kTwo + {FAR}")
error("zero.sqr", f"z = Sqr({ZERO}) + {FAR}")
error("zero.under", f"z = kOne / ({ZERO})")
error("zero.call", f"z = {ZERO} + Fail(5)")
error("zero.arg", f'z = Two("X", {ZERO}, {FAR})')
error("zero.arg.right", f'z = Two("X", {FAR}, {ZERO})')
error("zero.index", f"z = gR({ZERO}) + {FAR}")
error("zero.text", f'Dim v1 As Variant\nv1 = "x"\nz = CDbl({ZERO}) + CDbl(v1)')
error("zero.variant", f"Dim v1 As Variant\nv1 = kOne\nz = v1 / kZero + {FAR}")
error("zero.long", f"z = kLng / (kLng - 1) + {FAR}")
error("sqr.right", f"z = {FAR} + Sqr(-kOne)")
error("log.right", f"z = {FAR} + Log(-kOne)")
error("deep.index", f"z = {right(9, 'kOne', FAR)}")
error("deep.zero.right", f"z = {right(9, 'kOne', '(' + ZERO + ')')}")
error("deep.invalid", f"z = kZero / kZero + {right(9, 'kOne')}")
error("deep.pow.base", f"z = {right(8, 'kOne', '((kOne + kTwo) ^ kTwo)')}")
error("deep.pow.right", f"z = {right(7, 'kOne', '(kOne ^ (kOne + kTwo))')}")
error("deep.cstr", f"z = {right(8, 'kOne', 'Len(CStr(kOne + kTwo))')}")
error("deep.sin", f"z = {right(8, 'kOne', 'Sin(kOne + kTwo)')}")
error("deep.int", f"z = {right(8, 'kOne', 'Int(kOne + kTwo)')}")
error("deep.intdiv", f"z = {right(8, 'kOne', '((kOne + kTwo) ' + chr(92) + ' kOne)')}")
error("deep.long", f"z = {right(9, 'kOne', 'kLng')}")
error("deep.literal", f"z = {right(9, 'kOne', '2')}")
error("deep.compare", f"z = {right(8, 'kOne', 'CLng(kOne > kTwo)')}")
error("deep.two", f'z = {right(8, "kOne", "Two(" + chr(34) + "X" + chr(34) + ", kOne + kTwo, kOne)")}')
error("deep.iif", f"z = {right(8, 'kOne', 'CDbl(IIf(True, kOne + kTwo, 1))')}")
number("wide.under", f"z = kOne / ({WIDE})")


# The third run: what the second one's answers leave open.
def last(cid, *lines):
    q("Last", cid, "\n".join(lines) + "\ns = gLog")


def kept(cid, *lines):
    """The error a statement raises and what z then holds; it is 7 before."""
    q("Last", cid, "On Error Resume Next\nz = 7\n" + "\n".join(lines) + '\ns = Err.Number & " " & Bits(z)')


def reads(cid, *lines):
    q("Last", cid, "\n".join(lines) + "\ns = Dot(CStr(z))")


INF = "Dim x As Double\nx = kBig * kBig\nErr.Clear"
kept("kept.zero", f"z = {ZERO}")
kept("kept.invalid", "z = kZero / kZero")
kept("kept.element", f"gR(1) = {WIDE}", "z = gR(1)")
kept("kept.element.zero", "gR(1) = 1", f"gR(1) = {ZERO}", "z = gR(1)")
kept("kept.single", "Dim sg As Single", "sg = 7", f"sg = {WIDE}", "z = sg")
kept("kept.single.infinite", INF, "Dim sg As Single", "sg = 7", "sg = x + kOne", "z = sg")
kept("kept.date.infinite", INF, "Dim dt As Date", "dt = 7", "dt = x + kOne", "z = dt")
kept("kept.long.infinite", INF, "Dim n1 As Long", "n1 = 7", "n1 = x + kOne", "z = n1")
kept("kept.cdbl.under", f"z = kOne / CDbl({WIDE})")
kept("kept.range.under", "z = kOne / (" + " * ".join(["kBig"] * 18) + ")")
kept("kept.compare.invalid", INF, "z = CDbl(x - x > kOne)")
kept("kept.compare.zero", f"z = CDbl({ZERO} > kOne)")
for name, expr in (("minus", f"({ZERO}) ^ (-kOne)"), ("zero", f"({ZERO}) ^ kZero"), ("exponent", f"kTwo ^ ({ZERO})"),
                   ("invalid", "(kZero / kZero) ^ kTwo"), ("half", f"kHalf ^ ({ZERO})"), ("wide", f"({WIDE}) ^ kTwo")):
    kept(f"pow.{name}", f"z = {expr}")
kept("pow.infinite", INF, "z = x ^ kTwo")
error_last = lambda cid, *lines: q("Last", cid, "On Error Resume Next\n" + "\n".join(lines) + "\ns = CStr(Err.Number)")
error_last("zero.csng", f"z = CSng({ZERO}) + {FAR}")
error_last("zero.cdate", f"z = CDate({ZERO}) + {FAR}")
error_last("zero.store.long", f"gLA(9) = {ZERO}")
error_last("zero.store.single", f"gFA(9) = {ZERO}")
last("choose", f"z = Choose(1, {a} + {b}, {c} + {d})")
last("switch", f"z = Switch({a} + {b} > 0, {c} + {d})")
last("iif.right", f"z = {e} + CDbl(IIf({a} + {b} > 0, {c} + {d}, 0))")
last("iif.nested", f'z = IIf(True, DD("A", {b} + {c}) + {d}, 0)')
reads("iif.read", "gX = 1", "z = IIf(True, gX * 100 + Bump(), 0)")
reads("cstr.read", "gX = 1", "z = Len(CStr(gX * 10)) * 100 + Bump() / 10")
last("receiver", f'z = Box("A").Say("B", {c})')
last("receiver.sum", f'z = Box("A").Say("B", {c} + {d}) + {e}')
last("receiver.right", f'z = {e} + Box("A").Say("B", {c})')
last("receiver.sub", f'Box("A").Take {b}, {c} + {d}')
last("receiver.with", f'With New VOrderBox\n    .Take {a} + {b}, {c} + {d}\nEnd With')
last("receiver.byref", f"Dim o As VOrderBox\nSet o = New VOrderBox\nz = o.TwoR({a}, {b}) + {c}")
last("receiver.late", f"Dim o As Object\nSet o = New VOrderBox\no.Take {a} + {b}, {c} + {d}")
last("collection", f"Dim o As Collection\nSet o = New Collection\no.Add {a} + {b}, CStr({c} + {d})")
last("byref.one", f'z = DR("A", {b}) + {c}')
last("byref.one.sum", f'z = DR("A", {b} + {c}) + {d}')
last("byref.mixed", f'z = TwoM("X", {a}, {b}) + {c}')
last("byref.mixed.two", f'z = TwoN("X", {a}, {b}) + {c}')
last("index.floating", f"gR({a} + CDbl({la})) = {b} + {c}")
last("index.long.floating", f'gLA({a} + DD("B", 1)) = {lc}')
last("index.long.pair", f"gLA2({la}, {lb}) = {lc}")
last("index.load.pair", f"z = gR2({la}, {lb}) + {c}")
last("index.single", f"gFA({la}) = {fb} + {fc}")
last("index.currency", f"gCA({la}) = CCur({b})")
last("index.date", f"gTA({la}) = CDate({b})")
last("index.record", f"gU({la}).x = {b} + {c}")
last("index.object", f'Dim o(5) As VOrderBox\nSet o({la}) = Box("B")')
reads("index.value", "VarL = 1", "gLA(UpL() - 9) = VarL", "z = gLA(1)")
reads("index.value.variant", "gV = 1#", "gVA(BumpV() - 9) = gV", "z = gVA(1)")
reads("read.currency.compare", "VarC = 1", "z = CLng(VarC = UpC() - 9)")
reads("read.string.compare", 'gS = "1"', 'z = CLng(gS = "1" & Mid$(BumpS(), 2))')
reads("read.variant.field", "gU(1).v = 1#", "z = gU(1).v + UpU()")
reads("read.double.array", "gR(1) = 1", "gV = 10#", "z = gR(1) + CVar(BumpR())")

SETUP = """Private Sub Setup()
    Dim i As Long
    gOut = ""
    For i = 1 To 5
        gR(i) = i
    Next i
    kZero = 0: kHalf = 0.5: kOne = 1: kTwo = 2: kThree = 3: kSng = 1: kLng = 1: kCur = 1: vOne = 1#
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kT = Made("3C300000", "00000000")
    kU = Made("3C800000", "00000000")
    kBig = Made("7E37E43C", "8800759C")
    kTiny = Made("01A56E1F", "C2F8F359")
End Sub"""
HELPERS = """Private Function DD(ByVal c As String, ByVal x As Double) As Double
    gLog = gLog & c: DD = x
End Function
Private Function LL(ByVal c As String, ByVal x As Long) As Long
    gLog = gLog & c: LL = x
End Function
Private Function FF(ByVal c As String, ByVal x As Single) As Single
    gLog = gLog & c: FF = x
End Function
Private Function VV(ByVal c As String, ByVal x As Variant) As Variant
    gLog = gLog & c: VV = x
End Function
Private Function SS(ByVal c As String, ByVal x As String) As String
    gLog = gLog & c: SS = x
End Function
Private Function Two(ByVal c As String, ByVal x As Double, ByVal y As Double) As Double
    gLog = gLog & c: Two = x + y
End Function
Private Function Give(ByVal x As Double) As Double
    Give = x
End Function
Private Function Fail(ByVal n As Long) As Double
    Err.Raise n
End Function
Private Function Bump() As Double
    gX = gX + 1: Bump = 10
End Function
Private Function BumpR() As Double
    gR(1) = gR(1) + 1: BumpR = 10
End Function
Private Function BumpL() As Long
    gL = gL + 1: BumpL = 10
End Function
Private Function BumpV() As Variant
    gV = gV + 1: BumpV = 10#
End Function
Private Function BumpS() As String
    gS = gS & "2": BumpS = "0"
End Function
Private Function BumpBy(ByRef x As Double) As Double
    x = x + 1: BumpBy = 10
End Function
Private Function BumpByL(ByRef x As Long) As Long
    x = x + 1: BumpByL = 10
End Function"""
KINDS = (("L", "Long"), ("I", "Integer"), ("C", "Currency"), ("B", "Boolean"), ("T", "Date"), ("F", "Single"))
MORE = """Private Function TwoL(ByVal c As String, ByVal x As Long, ByVal y As Long) As Long
    gLog = gLog & c: TwoL = x + y
End Function
Private Function TwoS(ByVal c As String, ByVal x As String, ByVal y As String) As Double
    gLog = gLog & c: TwoS = Len(x & y)
End Function
Private Function TwoV(ByVal c As String, ByVal x As Variant, ByVal y As Variant) As Double
    gLog = gLog & c: TwoV = x + y
End Function
Private Function TwoR(ByVal c As String, ByRef x As Double, ByRef y As Double) As Double
    gLog = gLog & c: TwoR = x + y
End Function
Private Sub Sink(ByVal x As Double, ByVal y As Double)
    gLog = gLog & "X"
End Sub
Private Function Box(ByVal c As String) As VOrderBox
    gLog = gLog & c: Set Box = New VOrderBox
End Function
Private Function BumpByV(ByRef x As Variant) As Variant
    x = x + 1: BumpByV = 10#
End Function
Private Function BumpX() As Variant
    gX = gX + 1: BumpX = 10#
End Function
Private Function UpLA() As Long
    gLA(1) = gLA(1) + 1: UpLA = 10
End Function
Private Function UpVA() As Variant
    gVA(1) = gVA(1) + 1: UpVA = 10#
End Function
""" + "\n".join(f"""Private Function Up{k}() As {t}
    Var{k} = {"0" if k == "B" else f"Var{k} + 1"}: Up{k} = {"1" if k == "B" else "10"}
End Function""" for k, t in KINDS)
MORE_GLOBALS = """Private gLA(5) As Long, gVA(5) As Variant, gSA(5) As String
""" + "\n".join(f"Private Var{k} As {t}" for k, t in KINDS)
GLOBALS = """Private kZero As Double, kHalf As Double, kOne As Double, kTwo As Double, kThree As Double, kA As Double, kB As Double
Private kT As Double, kU As Double, kBig As Double, kTiny As Double, kSng As Single, kLng As Long, kCur As Currency, vOne As Variant
Private gL As Long, gV As Variant, gS As String, gR(5) As Double, gR2(5, 5) As Double"""
LAST = """Private Function DR(ByVal c As String, ByRef x As Double) As Double
    gLog = gLog & c: DR = x
End Function
Private Function TwoM(ByVal c As String, ByRef x As Double, ByVal y As Double) As Double
    gLog = gLog & c: TwoM = x + y
End Function
Private Function TwoN(ByVal c As String, ByVal x As Double, ByRef y As Double) As Double
    gLog = gLog & c: TwoN = x + y
End Function
Private Function UpU() As Variant
    gU(1).v = gU(1).v + 1: UpU = 10#
End Function"""
LAST_GLOBALS = """Private Type Pair
    x As Double
    v As Variant
End Type
Private gU(5) As Pair, gFA(5) As Single, gCA(5) As Currency, gTA(5) As Date, gLA2(5, 5) As Long"""
BOX = """Option Explicit
Public Function Say(ByVal c As String, ByVal x As Double) As Double
    gLog = gLog & c: Say = x
End Function
Public Property Get Unit() As Double
    gLog = gLog & "u": Unit = 1
End Property
Public Property Get Bump() As Double
    gX = gX + 1: Bump = 10
End Property
Public Property Let Unit(ByVal x As Double)
    gLog = gLog & "U"
End Property
Public Property Get Item(ByVal i As Long) As Double
    Item = i
End Property
Public Property Let Item(ByVal i As Long, ByVal x As Double)
    gLog = gLog & "I"
End Property
Public Sub Take(ByVal x As Double, ByVal y As Double)
    gLog = gLog & "X"
End Sub
Public Function Two(ByVal x As Double, ByVal y As Double) As Double
    Two = x + y
End Function
Public Function TwoR(ByRef x As Double, ByRef y As Double) As Double
    gLog = gLog & "X": TwoR = x + y
End Function
"""


def write(name, text):
    with open(os.path.join(HERE, name), "w", encoding="ascii", newline="\n") as f:
        f.write(text)


def main():
    ids = [f"{m}.{cid}" for m, cid, _ in CASES]
    assert len(set(ids)) == len(ids)
    write("VOrderBox.cls", BOX)
    write("VOrderCore.bas", "Attribute VB_Name = \"VOrderCore\"\nOption Explicit\n' Shared state of the order questions (dc-ocdkd). Written by order.py.\n"
          "Public gLog As String\nPublic gX As Double\n")
    modules = list(dict.fromkeys(m for m, _, _ in CASES))
    for module in modules:
        mine = [(cid, body) for m, cid, body in CASES if m == module]
        out = [f'Attribute VB_Name = "VOrder{module}"', "Option Explicit",
               "' In what order does VBA run the calls in an expression, and how deep may it nest? (dc-ocdkd)",
               "' Written by order.py.", GLOBALS] + ([LAST_GLOBALS] if module == "Last" else []) + ([MORE_GLOBALS] if module in ("More", "Last") else []) + ["", SETUP, "", f"Public Function VOrder{module}Answers() As String", "    Setup"]
        out += [f"    Ask{i}" for i in range(1, len(mine) + 1)]
        out += [f"    VOrder{module}Answers = gOut", "End Function", ""]
        for i, (cid, body) in enumerate(mine, 1):
            out += [f"Private Sub Ask{i}()"]
            out += [f"    Dim {decl}" for name, decl in (("s", "s As String"), ("z", "z As Double"), ("n", "n As Long"), ("t", "t As String"), ("v", "v As Variant"))
                    if re.search(rf"^\s*(?:If .* Then )?(?:For )?(?:Case .*: )?{name} = ", body, re.M)]
            out += ["    On Error GoTo Failed", '    gLog = ""'] + ["    " + l for l in body.split("\n")]
            out += [f'    Reply "{module}.{cid}", s', "    Exit Sub", "Failed:", f'    Reply "{module}.{cid}", "err " & Err.Number', "End Sub", ""]
        assert all(len(l) < 900 for l in out)
        write(f"VOrder{module}.bas", "\n".join(out + [HELPERS] + ([MORE] if module in ("More", "Last") else []) + ([LAST] if module == "Last" else []) + [""]))
    write("spec-order.json", json.dumps({"cases": [{
        "id": f"VOrder{m}", "entry": f"VOrder{m}.VOrder{m}Answers", "cell": f"=VOrder{m}Answers()", "modules": [
            {"name": "VPrecCore", "kind": 1, "path": "VPrecCore.bas"}, {"name": "VOrderCore", "kind": 1, "path": "VOrderCore.bas"},
            {"name": "VOrderBox", "kind": 2, "path": "VOrderBox.cls"}, {"name": f"VOrder{m}", "kind": 1, "path": f"VOrder{m}.bas"}]}
        for m in modules]}, indent=1) + "\n")
    print(len(CASES), "cases in", ", ".join(modules))


def save(path):
    with open(path, encoding="utf-8-sig") as f:
        results = json.load(f)
    lines = ["# Excel's answers to order.py: id, answer when run, answer when calculated from a cell"]
    for r in results if isinstance(results, list) else [results]:
        run, cell = (dict(l.split("\t", 1) for l in (r[k] or "").replace("\r", "").split("\n") if "\t" in l) for k in ("run_value", "cell_value"))
        lines += [f"{cid}\t{text}\t{cell.get(cid, '-')}" for cid, text in run.items()]
    write("order-excel.tsv", "\n".join(lines) + "\n")
    print(len(lines) - 1, "answers")


if __name__ == "__main__":
    save(sys.argv[2]) if sys.argv[1:2] == ["save"] else main()
