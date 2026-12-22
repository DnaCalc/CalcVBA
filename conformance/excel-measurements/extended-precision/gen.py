#!/usr/bin/env python3
"""Generates the VBA modules that ask Excel where VBA rounds a Double expression (dc-77u9b).

Each case is a VBA snippet and the same expression in exact arithmetic, worked out four ways:
  kept     operations carry 64 significant bits (x87 extended) and the place asked about keeps them
  rounded  operations carry 64 bits and the place asked about rounds to its declared type
  step     every operation runs with 64 bits and stores its result as a Double (double rounding)
  double   every operation rounds once to a Double (CalcVBA when this was written)
The generator refuses a case whose question the answers could not settle. `predictions.tsv` holds
all four values and the prediction, frozen before Excel was asked.
Usage: python3 -I gen.py                        rewrites VPrec*.bas, VPrecBox.cls, spec*.json, predictions.tsv
       python3 -I gen.py save <results.json>...  writes excel.tsv from the Excel run and counts the answers
"""
import json
import math
import os
import random
import re
import struct
import sys
from decimal import Decimal, ROUND_HALF_UP, getcontext
from fractions import Fraction as F

HERE = os.path.dirname(os.path.abspath(__file__))
getcontext().prec = 80


class Vba(Exception):
    """A VBA run-time error number."""


def round_to(v, bits, emin, emax=None):
    """v to `bits` significant bits, ties to even, with gradual underflow below 2^emin."""
    if v == 0:
        return F(0)
    a = abs(v)
    e = a.numerator.bit_length() - a.denominator.bit_length()
    if F(2) ** e > a:
        e -= 1
    q = F(2) ** (max(e, emin) - bits + 1)
    k = round(a / q)  # Fraction's round is half to even
    r = k * q
    if emax is not None and r >= F(2) ** (emax + 1):
        raise Vba(6)
    return r if v > 0 else -r


def D(v):
    return round_to(F(v), 53, -1022, 1023)


def S(v):
    return round_to(F(v), 24, -126, 127)


def E(v):
    return round_to(F(v), 64, -16382)


def dec(v):
    return Decimal(v.numerator) / Decimal(v.denominator)


def series(first, ratio):
    total, term, k = Decimal(0), first, 0
    while abs(term) > Decimal(10) ** -70:
        total += term
        k += 1
        term = term * ratio(k)
    return total


def f_sin(v):
    x = dec(v)
    return F(series(x, lambda k: -x * x / ((2 * k) * (2 * k + 1))))


def f_cos(v):
    x = dec(v)
    return F(series(Decimal(1), lambda k: -x * x / ((2 * k - 1) * (2 * k))))


def f_tan(v):
    return f_sin(v) / f_cos(v)


def f_atn(v):
    # Newton on tan(y) = x from the Double answer.
    x, y = v, F(math.atan(float(v)))
    for _ in range(4):
        t = f_tan(y)
        y = F(dec(y - (t - x) / (1 + t * t)))
    return y


def f_exp(v):
    return F(dec(v).exp())


def f_log(v):
    return F(dec(v).ln())


def f_sqr(v):
    return F(dec(v).sqrt())


def f_pow(a, b):
    return F((dec(b) * dec(a).ln()).exp())


class M:
    """One way of working the expressions out."""

    def __init__(self, name):
        self.name = name
        self.op = {"kept": E, "rounded": E, "step": lambda v: D(E(v)), "double": D}[name]

    def __getattr__(self, name):
        if name in K:
            return V(K[name], self)
        raise AttributeError(name)

    def P(self, v):
        """The place asked about: a Double place."""
        return v if self.name == "kept" else self.D(v)

    def PS(self, v):
        """The place asked about: a Single place."""
        return v if self.name == "kept" else self.S(v)

    def D(self, v):
        return V(D(v.v), self)

    def S(self, v):
        return V(S(v.v), self)

    def load(self, v):
        """An operand of another type taken into a Double expression."""
        return V(E(v) if self.name == "kept" else D(E(v)) if self.name != "double" else D(v), self)

    def fn(self, f, v):
        """A Double function: argument and result places are the caller's business."""
        return V(D(f(v.v)), self)

    def fnx(self, f, v):
        """A function whose result is the place asked about."""
        r = f(v.v)
        return V(E(r) if self.name == "kept" else D(r), self)


class V:
    def __init__(self, v, m):
        self.v, self.m = F(v), m

    def _do(self, o, f):
        return V(self.m.op(f(self.v, o.v)), self.m)

    def __add__(self, o): return self._do(o, lambda a, b: a + b)
    def __sub__(self, o): return self._do(o, lambda a, b: a - b)
    def __mul__(self, o): return self._do(o, lambda a, b: a * b)

    def __truediv__(self, o):
        if o.v == 0:
            raise Vba(11)
        return self._do(o, lambda a, b: a / b)

    def __neg__(self): return V(-self.v, self.m)
    def __abs__(self): return V(abs(self.v), self.m)
    def __eq__(self, o): return self.v == o.v
    def __lt__(self, o): return self.v < o.v
    def __gt__(self, o): return self.v > o.v
    def __le__(self, o): return self.v <= o.v


def bits(v):
    return struct.pack(">d", float(v)).hex().upper()


def digits15(v):
    """15 significant digits, half up, as CStr prints a large whole number."""
    d = dec(v)
    s = format(d.quantize(Decimal(1).scaleb(d.adjusted() - 14), rounding=ROUND_HALF_UP), ".14E")
    mant, exp = s.split("E")
    return f"{mant.rstrip('0').rstrip('.')}E+{int(exp)}"


# ---- operands ------------------------------------------------------------------------------

K = {}
rng = random.Random(20261222)


def mant(top=1):
    return F(top) * (1 + F(rng.getrandbits(52), 2 ** 52))


def two(e):
    return F(2) ** e


def residual_ok(p):
    """The 64-bit value differs from the exact one and, above, from the 53-bit one."""
    return E(p) != p and E(p) > D(p) == D(E(p)) and E(p) - D(p) != 0


while True:
    a, b = mant(), mant()
    if residual_ok(a * b) and residual_ok(a / b) and residual_ok(f_sqr(a)):
        break
K.update(kA=a, kB=b, kAB=D(a * b), kQ=D(a / b))
K.update(kZero=F(0), kOne=F(1), kTwo=F(2), kHalf=F(1, 2), kT=two(-60), kU=two(-55),
         kTwoHalf=F(5, 2), kThree=F(3), kThird=D(F(1, 3)), kBig=D(F(10) ** 300), kTiny=D(F(1, 10 ** 300)),
         kH=two(60), k62=two(62), kEighth=F(1, 8), k32nd=F(1, 32), kMid24=1 + two(-24), kTenth=D(F(1, 10)),
         kStart=two(-54) + two(-60), kStep=two(-54), kTie=F(1234567890123455), kTieT=two(-6),
         kThousand=F(1000), kLoop=F(1, 2) + two(-42) - two(-53), kLoopEnd=F(3000), kMax=(2 - two(-52)) * two(1023), kMaxHalf=two(970) - two(917))
for i in range(1, 12):
    K[f"kP{i}"] = two(-52 - i)


def search(names, make, good):
    while True:
        vals = make()
        try:
            if good(*vals):
                break
        except Vba:
            continue
    K.update(zip(names, vals))


def twice(v):
    return D(E(v)) != D(v)


# Operands whose single operation rounds differently through 64 bits.
search(["kAddX", "kAddY"], lambda: (mant(), mant(two(-rng.randint(14, 30)))), lambda x, y: twice(x + y))
search(["kSubX", "kSubY"], lambda: (mant(), mant(two(-rng.randint(14, 30)))), lambda x, y: twice(x - y))
search(["kMulX", "kMulY"], lambda: (mant(), mant()), lambda x, y: twice(x * y))
search(["kDivX", "kDivY"], lambda: (mant(), mant()), lambda x, y: twice(x / y))
search(["kSmX", "kSmY"], lambda: (mant(two(-512)), mant(two(-512))),
       lambda x, y: twice(x * y) and x * y < two(-1022))
search(["kSdX", "kSdY"], lambda: (mant(two(-1000)), mant(two(23))),
       lambda x, y: twice(x / y) and x / y < two(-1022))



def root_beside_tie():
    """A Double whose square root lies so close below the middle of two Doubles that 64 bits reach it:
    M*M - r = x * 2^55 with M an odd 54-bit number and r small."""
    while True:
        r = rng.getrandbits(38) * 8 + 1
        m = 1
        for k in range(3, 56):  # a square root of r modulo 2^k, one bit at a time
            if (m * m - r) >> k & 1:
                m += 1 << (k - 1)
        for M in (m % 2 ** 54, (m + 2 ** 54) % 2 ** 55, (2 ** 55 - m) % 2 ** 54):
            if M.bit_length() == 54 and (M * M - r) % 2 ** 55 == 0:
                x = F((M * M - r) >> 55) / 2 ** 51
                if D(x) == x and D(E(f_sqr(x))) != D(f_sqr(x)):
                    return x


K["kRootX"] = root_beside_tie()
# Products whose lost bits change a function's Double result.
PI = f_atn(F(1)) * 4


def product_near(target):
    u = mant()
    return u, D(target / u)


def tells(f, spread=1):
    def good(u, w):
        p = u * w
        return residual_ok(p) and abs(D(f(E(p))) - D(f(D(p)))) >= spread * two(-1074) and D(f(E(p))) != D(f(D(p)))
    return good


search(["kSinU", "kSinV"], lambda: product_near(PI), tells(f_sin))
search(["kCosU", "kCosV"], lambda: product_near(PI / 2), tells(f_cos))
search(["kTanU", "kTanV"], lambda: product_near(PI), tells(f_tan))
search(["kAtnU", "kAtnV"], lambda: (mant(), mant()), tells(f_atn))
search(["kExpU", "kExpV"], lambda: product_near(F(700)), tells(f_exp))
search(["kSqrU", "kSqrV"], lambda: (mant(), mant()), tells(f_sqr))
search(["kPowU", "kPowV"], lambda: product_near(F(1000)), tells(lambda v: f_pow(F(2), v)))
search(["kFinU", "kFinV"], lambda: product_near(F(3, 2)), tells(lambda v: f_pow(v, F(1000))))
search(["kC1", "kC2", "kC3"], lambda: (mant(), mant(), mant()),
       lambda x, y, z: len({D(E(E(x * y) * z)), D(E(D(E(x * y)) * z)), }) == 2)

SING = {}


def single(names, good):
    while True:
        vals = [F(1) + F(rng.getrandbits(23) | 1, 2 ** 23) for _ in names]
        if good(*vals):
            break
    SING.update(zip(names, vals))
    K.update(zip(names, vals))


single(["sA", "sB", "sC"], lambda x, y, z: S(x * y) != x * y and S(E(x * y * z)) != S(S(x * y) * z)
       and len({E(x / y), D(x / y), S(x / y)}) == 3 and len({D(E(x * y * z)), D(S(S(x * y) * z)), D(S(x * y) * z)}) == 3)
K.update(kSAB=S(K["sA"] * K["sB"]), kSABC=D(K["sA"] * K["sB"] * K["sC"]), kSQ=D(K["sA"] / K["sB"]))
# A Currency whose Double value differs between dividing by 10000 and multiplying by 0.0001.
CUR = next(F(n, 10000) for n in range(12345678901, 12345698901)
           if len({E(F(n, 10000)), E(n * E(F(1, 10000))), D(F(n, 10000))}) == 3)
CUR3 = F(30001, 10000)
K.update(kCurD=D(CUR), kCurQ=D(CUR / CUR3))

# ---- cases ---------------------------------------------------------------------------------

CASES = []
MODULE = [None]
KEPT, ROUNDED = "kept", "rounded"


def q(cid, ask, body, model=None, predict=ROUNDED, out="z", alts=None, need=(KEPT, ROUNDED), subs=""):
    """out: z a Double (bits), n a Long, s text. `alts` names other answers with their text."""
    CASES.append(dict(module=MODULE[0], id=cid, ask=ask, body=body, model=model, predict=predict,
                      out=out, alts=alts or {}, need=need, subs=subs))


def truth(b):
    return "True" if b else "False"


def rint(v):
    return round(v.v)


ANY = (KEPT, "double")
STEP = ("step", "double")

MODULE[0] = "Base"
q("base.mul", "a product used at once", "z = kA * kB - kAB", lambda m: m.kA * m.kB - m.kAB, KEPT, need=ANY)
q("base.mul.right", "a product as the right operand", "z = kAB - kA * kB", lambda m: m.kAB - m.kA * m.kB, KEPT, need=ANY)
q("base.div", "a quotient used at once", "z = kA / kB - kQ", lambda m: m.kA / m.kB - m.kQ, KEPT, need=ANY)
q("base.add", "a sum used at once", "z = (kOne + kT) - kOne", lambda m: (m.kOne + m.kT) - m.kOne, KEPT, need=ANY)
q("base.sub", "a difference used at once", "z = (kOne - kU) - kOne", lambda m: (m.kOne - m.kU) - m.kOne, KEPT, need=ANY)
q("base.add.noparen", "left to right without brackets", "z = kH + kOne - kH", lambda m: m.kH + m.kOne - m.kH, KEPT, need=ANY)
q("base.paren", "brackets around a product", "z = (kA * kB) - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB, KEPT)
q("base.neg", "unary minus of a product", "z = -(kA * kB) + kAB", lambda m: m.P(-(m.kA * m.kB)) + m.kAB, KEPT)
q("base.chain", "three factors", "z = kC1 * kC2 * kC3", lambda m: m.kC1 * m.kC2 * m.kC3, KEPT, need=ANY)
q("base.fused", "whether a product and a subtraction are fused", "z = kA * kB - kA * kB",
  lambda m: m.kA * m.kB - m.kA * m.kB, KEPT, need=(), alts={"fused-left": lambda: bits(D(K["kA"] * K["kB"] - D(K["kA"] * K["kB"])))})
q("base.locals", "operands in local variables", "Dim x As Double, y As Double, w As Double\nx = kA: y = kB: w = kAB\nz = x * y - w",
  lambda m: m.kA * m.kB - m.kAB, KEPT, need=ANY)
q("base.array.operands", "operands read from an array", "Dim r(2) As Double\nr(0) = kA: r(1) = kB: r(2) = kAB\nz = r(0) * r(1) - r(2)",
  lambda m: m.kA * m.kB - m.kAB, KEPT, need=ANY)
q("base.record.operands", "operands read from a record", "Dim r As TRec\nr.x = kA: r.y = kB: r.w = kAB\nz = r.x * r.y - r.w",
  lambda m: m.kA * m.kB - m.kAB, KEPT, need=ANY)
q("base.with.operands", "operands read through With", "Dim r As TRec\nr.x = kA: r.y = kB: r.w = kAB\nWith r\n    z = .x * .y - .w\nEnd With",
  lambda m: m.kA * m.kB - m.kAB, KEPT, need=ANY)
q("base.range.over", "an intermediate past the Double range", "z = kBig * kBig / kBig", lambda m: m.kBig * m.kBig / m.kBig, KEPT, need=ANY)
q("base.range.under", "an intermediate below the Double range", "z = kTiny * kTiny / kTiny", lambda m: m.kTiny * m.kTiny / m.kTiny, KEPT, need=ANY)
q("base.range.store", "a stored result past the Double range", "z = kBig * kBig", lambda m: m.D(m.kBig * m.kBig), KEPT, need=())
q("base.range.edge", "a sum just below the overflow tie, which 64 bits round up to it", "z = kMax + kMaxHalf",
  lambda m: m.D(m.kMax + m.kMaxHalf), KEPT, need=STEP)
q("base.range.cmp", "comparing an intermediate past the range", "s = CStr(kBig * kBig > kBig)",
  lambda m: truth(m.P(m.kBig * m.kBig) > m.kBig), KEPT, "s")

q("dr.add", "one stored sum", "z = kAddX + kAddY", lambda m: m.kAddX + m.kAddY, KEPT, need=STEP)
q("dr.sub", "one stored difference", "z = kSubX - kSubY", lambda m: m.kSubX - m.kSubY, KEPT, need=STEP)
q("dr.mul", "one stored product", "z = kMulX * kMulY", lambda m: m.kMulX * m.kMulY, KEPT, need=STEP)
q("dr.div", "one stored quotient", "z = kDivX / kDivY", lambda m: m.kDivX / m.kDivY, KEPT, need=STEP)
q("dr.mul.subnormal", "one stored product below 2^-1022", "z = kSmX * kSmY", lambda m: m.kSmX * m.kSmY, KEPT, need=STEP)
q("dr.div.subnormal", "one stored quotient below 2^-1022", "z = kSdX / kSdY", lambda m: m.kSdX / m.kSdY, KEPT, need=STEP)
q("dr.sqr", "one stored square root", "z = Sqr(kRootX)", lambda m: m.D(V((E if m.name != "double" else D)(f_sqr(m.kRootX.v)), m)), KEPT, need=STEP)
q("dr.self", "x = x + y", "z = kAddX\nz = z + kAddY", lambda m: m.kAddX + m.kAddY, KEPT, need=STEP)
q("dr.array", "a(i) = a(i) + y", "Dim r(1) As Double\nr(1) = kAddX\nr(1) = r(1) + kAddY\nz = r(1)", lambda m: m.kAddX + m.kAddY, KEPT, need=STEP)
q("dr.return", "a sum as a function's result", "z = AddThem(kAddX, kAddY)", lambda m: m.kAddX + m.kAddY, KEPT, need=STEP,
  subs="Private Function AddThem(ByVal x As Double, ByVal y As Double) As Double\n    AddThem = x + y\nEnd Function")
q("dr.arg", "a sum as a ByVal argument", "z = Same(kAddX + kAddY)", lambda m: m.kAddX + m.kAddY, KEPT, need=STEP,
  subs="Private Function Same(ByVal x As Double) As Double\n    Same = x\nEnd Function")
q("dr.cdbl", "CDbl of a sum", "z = CDbl(kAddX + kAddY)", lambda m: m.kAddX + m.kAddY, KEPT, need=STEP)
q("dr.variant.target", "a typed sum stored in a Variant", "Dim v As Variant\nv = kAddX + kAddY\nz = v", lambda m: m.kAddX + m.kAddY, KEPT, need=STEP)
for op, sym in (("add", "+"), ("sub", "-"), ("mul", "*"), ("div", "/")):
    n = op.capitalize()
    q(f"dr.variant.{op}", f"Variant {sym} Variant, both Doubles", f"Dim v As Variant, w As Variant\nv = k{n}X: w = k{n}Y\nz = v {sym} w",
      lambda m, n=n, op=op: {"add": lambda a, b: a + b, "sub": lambda a, b: a - b, "mul": lambda a, b: a * b,
                             "div": lambda a, b: a / b}[op](getattr(m, f"k{n}X"), getattr(m, f"k{n}Y")), "double", need=STEP)
q("dr.variant.mixed", "Variant + Double", "Dim v As Variant\nv = kAddX\nz = v + kAddY", lambda m: m.kAddX + m.kAddY, "double", need=STEP)

MODULE[0] = "Store"
q("store.local", "a local Double", "Dim x As Double\nx = kA * kB\nz = x - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.sameline", "a local Double, read on the same line", "Dim x As Double\nx = kA * kB: z = x - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.module", "a module-level Double", "gX = kA * kB\nz = gX - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.static", "a Static Double", "Static x As Double\nx = kA * kB\nz = x - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.compare", "a stored product against the same product", "Dim x As Double\nx = kA * kB\ns = CStr(x = kA * kB)",
  lambda m: truth(m.D(m.kA * m.kB) == m.P(m.kA * m.kB)), KEPT, "s")
q("store.array", "an array element", "Dim r(3) As Double\nr(1) = kA * kB\nz = r(1) - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.dynarray", "a dynamic array element", "Dim r() As Double\nReDim r(1 To 3)\nr(2) = kA * kB\nz = r(2) - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.array2", "an element of a two-dimensional array", "Dim r(1, 2) As Double\nr(1, 1) = kA * kB\nz = r(1, 1) - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.record", "a record field", "Dim r As TRec\nr.x = kA * kB\nz = r.x - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.record.array", "a field of a record in an array", "Dim r(2) As TRec\nr(1).y = kA * kB\nz = r(1).y - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.with", "a record field through With", "Dim r As TRec\nWith r\n    .x = kA * kB\n    z = .x - kAB\nEnd With", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.with.object", "an object's field through With", "Dim o As VPrecBox\nSet o = New VPrecBox\nWith o\n    .Amount = kA * kB\n    z = .Amount - kAB\nEnd With", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.variant", "a Variant", "Dim v As Variant\nv = kA * kB\nz = v - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.variant.array", "an element of Array(...)", "Dim v As Variant\nv = Array(kA * kB)\nz = v(0) - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.collection", "an item of a Collection", "Dim c As Collection\nSet c = New Collection\nc.Add kA * kB\nz = c(1) - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.long", "a Long", "Dim l As Long\nl = kHalf + kT\nn = l", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n")
q("store.integer", "an Integer", "Dim i As Integer\ni = kHalf + kT\nn = i", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n")
q("store.byte", "a Byte", "Dim y As Byte\ny = kHalf + kT\nn = y", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n")
q("store.longlong", "a LongLong", "Dim l As LongLong\nl = kHalf + kT\nn = CLng(l)", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n")
q("store.currency", "a Currency", "Dim c As Currency\nc = k32nd + kT\nn = CLng(c * 10000)", lambda m: str(round(m.P(m.k32nd + m.kT).v * 10000)), KEPT, "n")
q("store.single", "a Single", "Dim f As Single\nf = kMid24 + kT\nz = f", lambda m: m.S(m.P(m.kMid24 + m.kT)), KEPT)
q("store.date", "a Date", "Dim t As Date\nt = kA * kB\nz = CDbl(t) - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("store.boolean", "a Boolean, from a product below the Double range", "Dim b As Boolean\nb = kTiny * kTiny\ns = CStr(b)",
  lambda m: truth(m.P(m.kTiny * m.kTiny).v != 0), KEPT, "s")
q("store.string", "a String", "s = kTie - kTieT\ns = Dot(s)", lambda m: digits15(m.P(m.kTie - m.kTieT).v), ROUNDED, "s")

MODULE[0] = "Call"
SUBK = "Private Function {0}({1} x As {2}) As Double\n    {0} = x - kAB\nEnd Function"
q("call.byval", "a ByVal Double argument", "z = LessV(kA * kB)", lambda m: m.P(m.kA * m.kB) - m.kAB, subs=SUBK.format("LessV", "ByVal", "Double"))
q("call.byref", "an expression passed ByRef", "z = LessR(kA * kB)", lambda m: m.P(m.kA * m.kB) - m.kAB, subs=SUBK.format("LessR", "ByRef", "Double"))
q("call.byval.variant", "a ByVal Variant argument", "z = LessVV(kA * kB)", lambda m: m.P(m.kA * m.kB) - m.kAB, subs=SUBK.format("LessVV", "ByVal", "Variant"))
q("call.byref.variant", "a ByRef Variant argument", "z = LessRV(kA * kB)", lambda m: m.P(m.kA * m.kB) - m.kAB, subs=SUBK.format("LessRV", "ByRef", "Variant"))
q("call.byval.single", "a ByVal Single argument", "z = SingV(kMid24 + kT)", lambda m: m.S(m.P(m.kMid24 + m.kT)), KEPT,
  subs="Private Function SingV(ByVal x As Single) As Double\n    SingV = x\nEnd Function")
q("call.byval.long", "a ByVal Long argument", "n = LongV(kHalf + kT)", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n",
  subs="Private Function LongV(ByVal x As Long) As Long\n    LongV = x\nEnd Function")
q("call.optional", "an Optional ByVal Double argument, by name", "z = LessO(x:=kA * kB)", lambda m: m.P(m.kA * m.kB) - m.kAB, subs=SUBK.format("LessO", "Optional ByVal", "Double"))
q("call.paramarray", "a ParamArray element", "z = LessP(kA * kB)", lambda m: m.P(m.kA * m.kB) - m.kAB,
  subs="Private Function LessP(ParamArray x() As Variant) As Double\n    LessP = x(0) - kAB\nEnd Function")
q("call.method", "an object method's ByVal argument", "Dim o As VPrecBox\nSet o = New VPrecBox\nz = o.Less(kA * kB)", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("call.let", "a Property Let value", "Dim o As VPrecBox\nSet o = New VPrecBox\no.Total = kA * kB\nz = o.Total - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("call.outparam", "a ByRef Double assigned by the callee", "Dim x As Double\nGiveR x\nz = x - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB,
  subs="Private Sub GiveR(ByRef r As Double)\n    r = kA * kB\nEnd Sub")
q("call.byref.same", "a ByRef Double assigned and read inside the callee", "Dim x As Double\nz = GiveS(x)", lambda m: m.P(m.kA * m.kB) - m.kAB,
  subs="Private Function GiveS(ByRef r As Double) As Double\n    r = kA * kB\n    GiveS = r - kAB\nEnd Function")
q("ret.double", "a Double function's result", "z = Prod() - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB,
  subs="Private Function Prod() As Double\n    Prod = kA * kB\nEnd Function")
q("ret.variant", "a Variant function's result", "z = ProdV() - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB,
  subs="Private Function ProdV() As Variant\n    ProdV = kA * kB\nEnd Function")
q("ret.single", "a Single function's result", "z = ProdS()", lambda m: m.S(m.P(m.kMid24 + m.kT)), KEPT,
  subs="Private Function ProdS() As Single\n    ProdS = kMid24 + kT\nEnd Function")
q("ret.single.used", "a Single function's result inside a Double expression", "z = ProdT() - kOne", lambda m: m.PS(m.kOne + m.kU) - m.kOne,
  subs="Private Function ProdT() As Single\n    ProdT = kOne + kU\nEnd Function")
q("ret.reread", "the result name read back inside the function", "z = ProdN()", lambda m: m.P(m.kA * m.kB) - m.kAB,
  subs="Private Function ProdN() As Double\n    ProdN = kA * kB\n    ProdN = ProdN - kAB\nEnd Function")
q("ret.property", "a Property Get's result", "Dim o As VPrecBox\nSet o = New VPrecBox\nz = o.Product - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("ret.method.late", "a late-bound method's result", "Dim o As Object\nSet o = New VPrecBox\nz = o.Product - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("ret.compare", "a function result against the same product", "s = CStr(ProdC() = kA * kB)", lambda m: truth(m.D(m.kA * m.kB) == m.P(m.kA * m.kB)), KEPT, "s",
  subs="Private Function ProdC() As Double\n    ProdC = kA * kB\nEnd Function")
for name, call in (("iif", "IIf(kOne > kZero, kA * kB, kZero)"), ("choose", "Choose(1, kA * kB)"),
                   ("switch", "Switch(kOne > kZero, kA * kB)"), ("cvar", "CVar(kA * kB)"), ("cdbl", "CDbl(kA * kB)")):
    q(f"pass.{name}", f"through {name}", f"z = {call} - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("pass.cdbl.op", "CDbl of a sum used in a product", "z = CDbl(kOne + kT) * kOne - kOne", lambda m: m.P(m.kOne + m.kT) * m.kOne - m.kOne)
q("pass.cdate", "through CDate", "z = CDbl(CDate(kA * kB)) - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)

MODULE[0] = "Test"
q("cmp.eq", "= against a Double", "s = CStr(kA * kB = kAB)", lambda m: truth(m.P(m.kA * m.kB) == m.kAB), KEPT, "s")
q("cmp.ne", "<> against a Double", "s = CStr(kA * kB <> kAB)", lambda m: truth(not (m.P(m.kA * m.kB) == m.kAB)), KEPT, "s")
q("cmp.gt", "> in an If", "If kA * kB > kAB Then n = 1", lambda m: str(int(m.P(m.kA * m.kB) > m.kAB)), KEPT, "n")
q("cmp.gt.right", "< with the product on the right, in an If", "If kAB < kA * kB Then n = 1", lambda m: str(int(m.kAB < m.P(m.kA * m.kB))), KEPT, "n")
q("cmp.elseif", "> in an ElseIf", "If kOne < kZero Then\n    n = 5\nElseIf kA * kB > kAB Then\n    n = 1\nEnd If", lambda m: str(int(m.P(m.kA * m.kB) > m.kAB)), KEPT, "n")
q("cmp.both", "the same product on both sides", "s = CStr(kA * kB = kB * kA)", lambda m: truth(m.kA * m.kB == m.P(m.kB * m.kA)), KEPT, "s")
q("cmp.variant", "= against a Variant", "Dim v As Variant\nv = kAB\ns = CStr(kA * kB = v)", lambda m: truth(m.P(m.kA * m.kB) == m.kAB), ROUNDED, "s")
q("cmp.while", "a Do While condition", "Do While kA * kB > kAB\n    n = n + 1\n    If n > 2 Then Exit Do\nLoop", lambda m: "3" if m.P(m.kA * m.kB) > m.kAB else "0", KEPT, "n")
q("cmp.if.value", "a product below the Double range as a condition", "If kTiny * kTiny Then n = 1", lambda m: str(int(m.P(m.kTiny * m.kTiny).v != 0)), KEPT, "n")
q("cmp.not", "Not of a comparison", "s = CStr(Not (kA * kB > kAB))", lambda m: truth(not (m.P(m.kA * m.kB) > m.kAB)), KEPT, "s")
q("case.selector", "the Select Case value", "Select Case kA * kB\n    Case kAB: n = 1\n    Case Else: n = 2\nEnd Select", lambda m: "1" if m.P(m.kA * m.kB) == m.kAB else "2", ROUNDED, "n")
q("case.value", "a Case value", "Select Case kAB\n    Case kA * kB: n = 1\n    Case Else: n = 2\nEnd Select", lambda m: "1" if m.P(m.kA * m.kB) == m.kAB else "2", KEPT, "n")
q("case.is", "Case Is < a product", "Select Case kAB\n    Case Is < kA * kB: n = 1\n    Case Else: n = 2\nEnd Select", lambda m: "1" if m.kAB < m.P(m.kA * m.kB) else "2", KEPT, "n")
q("case.to", "a Case range starting at a product", "Select Case kAB\n    Case kA * kB To kThousand: n = 1\n    Case Else: n = 2\nEnd Select", lambda m: "1" if m.P(m.kA * m.kB) <= m.kAB else "2", KEPT, "n")
q("for.start", "For's start value", "Dim x As Double\nFor x = kA * kB To kThousand\n    z = x - kAB\n    Exit For\nNext x", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("for.limit", "For's limit", "Dim x As Double\nFor x = kOne To kOne - kU\n    n = n + 1\nNext x", lambda m: str(int(m.kOne <= m.P(m.kOne - m.kU))), ROUNDED, "n")
q("for.step", "For's step", "Dim x As Double\nFor x = kStart To kTwo Step kOne + kStep\n    n = n + 1\n    If n = 2 Then z = x\nNext x", lambda m: m.D(m.kStart + m.P(m.kOne + m.kStep)))
q("for.next", "Next's comparison, with the counter's sum or the stored counter", "Dim x As Double\nFor x = kU To kOne\n    n = n + 1\nNext x",
  lambda m: "2" if m.P(m.kU + m.kOne) <= m.kOne else "1", ROUNDED, "n")
q("for.next.single", "the same with a Single counter", "Dim x As Single\nFor x = kU To kOne\n    n = n + 1\nNext x",
  lambda m: "2" if m.PS(m.kU + m.kOne) <= m.kOne else "1", ROUNDED, "n")
q("for.next.variant", "the same with a Variant counter", "Dim x As Variant\nFor x = kU To kOne\n    n = n + 1\nNext x",
  lambda m: "2" if m.P(m.kU + m.kOne) <= m.kOne else "1", ROUNDED, "n")
q("for.long.limit", "a Long counter's limit", "Dim i As Long\nFor i = 1 To kTwoHalf + kT\n    n = n + 1\nNext i", lambda m: str(rint(m.P(m.kTwoHalf + m.kT))), KEPT, "n")


def counted(m):
    x = m.kZero
    while x <= m.kLoopEnd:
        x = m.D(x + m.kLoop)
    return x


q("for.counter", "the counter after a loop whose sums round differently through 64 bits", "For z = kZero To kLoopEnd Step kLoop\nNext z",
  counted, KEPT, need=STEP)

MODULE[0] = "Conv"
q("conv.csng", "CSng", "z = CSng(kMid24 + kT)", lambda m: m.S(m.P(m.kMid24 + m.kT)))
for fn in ("CLng", "CInt", "CByte", "CLngLng"):
    q(f"conv.{fn.lower()}", fn, f"n = CLng({fn}(kHalf + kT))" if fn != "CLng" else "n = CLng(kHalf + kT)", lambda m: str(rint(m.P(m.kHalf + m.kT))), ROUNDED, "n")
q("conv.ccur", "CCur", "n = CLng(CCur(k32nd + kT) * 10000)", lambda m: str(round(m.P(m.k32nd + m.kT).v * 10000)), ROUNDED, "n")
q("conv.cbool", "CBool", "s = CStr(CBool(kTiny * kTiny))", lambda m: truth(m.P(m.kTiny * m.kTiny).v != 0), ROUNDED, "s")
q("conv.cstr", "CStr", "s = Dot(CStr(kTie - kTieT))", lambda m: digits15(m.P(m.kTie - m.kTieT).v), ROUNDED, "s")
q("conv.concat", "&", "s = Dot((kTie - kTieT) & \"\")", lambda m: digits15(m.P(m.kTie - m.kTieT).v), ROUNDED, "s")
q("conv.str", "Str$", "s = Dot(Str$(kTie - kTieT))", lambda m: " " + digits15(m.P(m.kTie - m.kTieT).v), ROUNDED, "s")
q("conv.format", "Format$ to a whole number", "s = Format$(kHalf - kT, \"0\")", lambda m: "0" if m.P(m.kHalf - m.kT).v < F(1, 2) else "1", ROUNDED, "s")
q("conv.intdiv", "\\ operand", "n = (kHalf + kT) \\ 1", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n")
q("conv.mod", "Mod operand", "n = (kHalf + kT) Mod 5", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n")
q("conv.and", "And operand", "n = (kHalf + kT) And 7", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n")
q("conv.index", "an array index", "Dim r(1) As Long\nr(1) = 1\nn = r(kHalf + kT)", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n")
q("conv.count", "a library function's Long argument", "n = Len(Left$(\"abc\", kHalf + kT))", lambda m: str(rint(m.P(m.kHalf + m.kT))), KEPT, "n")
Y = "Dim y As Double\n"
q("arg.abs", "Abs, argument and result", "z = Abs(-(kA * kB)) - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB, KEPT)
q("arg.sgn", "Sgn of a product below the Double range", "n = Sgn(kTiny * kTiny)", lambda m: str(int(m.P(m.kTiny * m.kTiny).v > 0)), KEPT, "n")
q("arg.int", "Int", "z = Int(kOne - kU)", lambda m: V(m.P(m.kOne - m.kU).v // 1, m), KEPT)
q("arg.fix", "Fix", "z = Fix(kOne - kU)", lambda m: V(m.P(m.kOne - m.kU).v // 1, m), KEPT)
q("arg.round", "Round", "z = Round(kTwoHalf + kT)", lambda m: V(rint(m.P(m.kTwoHalf + m.kT)), m))
q("arg.round2", "Round to two places", "z = Round(kEighth + kT, 2)", lambda m: m.D(V(F(round(m.P(m.kEighth + m.kT).v * 100), 100), m)))
q("arg.sqr", "Sqr", "z = Sqr(kSqrU * kSqrV)", lambda m: m.fn(f_sqr, m.P(m.kSqrU * m.kSqrV)), KEPT)
for fn, f in (("Sin", f_sin), ("Cos", f_cos), ("Tan", f_tan), ("Atn", f_atn), ("Exp", f_exp)):
    q(f"arg.{fn.lower()}", fn, f"z = {fn}(k{fn}U * k{fn}V)", lambda m, f=f, fn=fn: m.fn(f, m.P(getattr(m, f"k{fn}U") * getattr(m, f"k{fn}V"))))
q("arg.log", "Log", "z = Log(kOne + kT)", lambda m: m.fn(lambda v: f_log(v) if v != 1 else F(0), m.P(m.kOne + m.kT)))
q("arg.pow.exponent", "^'s exponent", "z = kTwo ^ (kPowU * kPowV)", lambda m: m.fn(lambda v: f_pow(F(2), v), m.P(m.kPowU * m.kPowV)))
q("arg.pow.base", "^'s base", "z = (kFinU * kFinV) ^ kThousand", lambda m: m.fn(lambda v: f_pow(v, F(1000)), m.P(m.kFinU * m.kFinV)))
q("res.sqr", "Sqr's result", Y + "y = Sqr(kA)\nz = Sqr(kA) - y", lambda m: m.fnx(f_sqr, m.kA) - m.D(m.fnx(f_sqr, m.kA)), KEPT)
for fn, f in (("Sin", f_sin), ("Cos", f_cos), ("Tan", f_tan), ("Atn", f_atn), ("Exp", f_exp), ("Log", f_log)):
    q(f"res.{fn.lower()}", f"{fn}'s result", Y + f"y = {fn}(kA)\nz = {fn}(kA) - y", lambda m, f=f: m.fnx(f, m.kA) - m.D(m.fnx(f, m.kA)))
q("res.pow", "^'s result", Y + "y = kA ^ kB\nz = kA ^ kB - y", lambda m: m.fnx(lambda v: f_pow(v, K["kB"]), m.kA) - m.D(m.fnx(lambda v: f_pow(v, K["kB"]), m.kA)))

MODULE[0] = "Mixed"
q("var.sub", "a typed product minus a Variant", "Dim v As Variant\nv = kAB\nz = kA * kB - v", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("var.mul", "Variant * Double, minus a Double", "Dim v As Variant\nv = kA\nz = v * kB - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("var.var", "Variant * Variant, minus a Double", "Dim v As Variant, w As Variant\nv = kA: w = kB\nz = v * w - kAB", lambda m: m.P(m.kA * m.kB) - m.kAB)
q("var.cdbl", "CDbl(Variant) * Double, minus a Double", "Dim v As Variant\nv = kA\nz = CDbl(v) * kB - kAB", lambda m: m.kA * m.kB - m.kAB, KEPT, need=ANY)
q("var.neg", "minus a Variant product", "Dim v As Variant\nv = kA\nz = -(v * kB) + kAB", lambda m: m.P(-(m.kA * m.kB)) + m.kAB)

raw = lambda name: K[name]
q("sng.mul", "Single * Single stored as a Double", "z = sA * sB", lambda m: m.D(m.PS(m.sA * m.sB)), KEPT)
q("sng.mul3", "three Singles stored as a Double", "z = sA * sB * sC", lambda m: m.D(m.PS(m.PS(m.sA * m.sB) * m.sC)), KEPT,
  alts={"once": lambda: bits(D(S(K["sA"] * K["sB"]) * K["sC"]))})
q("sng.mul3.residual", "three Singles minus the Double product", "z = sA * sB * sC - kSABC", lambda m: m.PS(m.PS(m.sA * m.sB) * m.sC) - m.kSABC, KEPT,
  alts={"fifty-three": lambda: bits(F(0))})
q("sng.mul3.store", "three Singles stored as a Single", "Dim f As Single\nf = sA * sB * sC\nz = f", lambda m: m.S(m.PS(m.PS(m.sA * m.sB) * m.sC)), KEPT)
q("sng.div", "Single / Single stored as a Double", "z = sA / sB", lambda m: m.D(m.PS(m.sA / m.sB)), KEPT)
q("sng.div.residual", "Single / Single minus the Double quotient", "z = sA / sB - kSQ", lambda m: m.PS(m.sA / m.sB) - m.kSQ, KEPT,
  alts={"fifty-three": lambda: bits(F(0))})
q("sng.add", "Single + Single stored as a Double", "Dim f As Single\nf = kU\nz = (f + sOne) - sOne", lambda m: m.PS(m.kU + m.kOne) - m.kOne, KEPT)
q("sng.integer", "Single * Integer stored as a Double", "Dim i As Integer\ni = 12347\nz = sA * i", lambda m: m.D(m.PS(m.sA * V(12347, m))), KEPT)
q("sng.long", "Single * Long stored as a Double", "Dim l As Long\nl = 123456789\nz = sA * l", lambda m: m.D(m.sA * V(123456789, m)), KEPT, need=(),
  alts={"single": lambda: bits(S(K["sA"] * 123456789))})
q("sng.double", "Single * Double, minus a Double", "z = sA * kB - CDbl(sA * kB)", lambda m: m.sA * m.kB - m.D(m.sA * m.kB), KEPT, need=ANY)
q("sng.compare", "a Single product against its Single value", "Dim f As Single\nf = sA * sB\ns = CStr(f = sA * sB)", lambda m: truth(m.S(m.sA * m.sB) == m.PS(m.sA * m.sB)), KEPT, "s")
q("sng.csng", "CSng of a Single product", "z = CSng(sA * sB) - sA * sB", lambda m: m.S(m.sA * m.sB) - m.PS(m.sA * m.sB), KEPT)
q("sng.byval", "a Single product as a ByVal Single argument", "z = TakeS(sA * sB)", lambda m: m.D(m.PS(m.sA * m.sB)), ROUNDED,
  subs="Private Function TakeS(ByVal x As Single) As Double\n    TakeS = x\nEnd Function")
q("sng.neg", "minus a Single product", "z = -(sA * sB)", lambda m: m.D(-m.PS(m.sA * m.sB)), KEPT)
q("sng.sqr", "Sqr of a Single stored as a Double", "z = Sqr(sA)", lambda m: m.fn(f_sqr, m.sA), KEPT, need=(), alts={"single": lambda: bits(S(f_sqr(K["sA"])))})

q("cur.load", "a Currency times a Double, minus a Double", "z = cA * kOne - kCurD", lambda m: m.load(CUR) * m.kOne - m.kCurD, KEPT,
  alts={"times-tenthousandth": lambda: bits(E(CUR * 10000 * E(F(1, 10000))) - D(CUR))})
q("cur.cdbl", "CDbl of a Currency, minus a Double", "z = CDbl(cA) * kOne - kCurD", lambda m: m.load(CUR) * m.kOne - m.kCurD)
q("cur.div", "Currency / Currency, minus a Double", "z = cA / cB - kCurQ", lambda m: m.P(V(E(m.load(CUR).v / m.load(CUR3).v), m)) - m.kCurQ, KEPT)
q("cur.add", "Currency + a Double sum", "Dim c As Currency\nc = 0\nn = CLng((c + (k32nd + kT)) * 10000)", lambda m: str(round(m.P(m.k32nd + m.kT).v * 10000)), KEPT, "n")
q("cur.compare", "a Currency against its Double value", "s = CStr(cA = kCurD)", lambda m: truth(m.load(CUR) == m.kCurD), ROUNDED, "s")
q("int.longlong", "a LongLong times a Double, minus a Double", "Dim l As LongLong\nl = CLngLng(k62) + 1\nz = l * kOne - k62", lambda m: m.load(F(2 ** 62 + 1)) * m.kOne - m.k62, KEPT)
q("int.longlong.cdbl", "CDbl of a LongLong, minus a Double", "Dim l As LongLong\nl = CLngLng(k62) + 1\nz = CDbl(l) - k62", lambda m: m.load(F(2 ** 62 + 1)) - m.k62)
q("int.longlong.store", "a LongLong stored as a Double", "Dim l As LongLong\nl = CLngLng(k62) + 257\nz = l", lambda m: m.D(V(F(2 ** 62 + 257), m)), KEPT, need=())
q("int.div.integer", "Integer / Integer, minus a Double", "Dim i As Integer, k As Integer\ni = 1: k = 3\nz = i / k - kThird", lambda m: V(1, m) / V(3, m) - m.kThird, KEPT, need=ANY,
  alts={"single": lambda: bits(S(F(1, 3)) - K["kThird"])})
q("int.div", "Long / Long, minus a Double", "Dim l As Long, k As Long\nl = 1: k = 3\nz = l / k - kThird", lambda m: V(1, m) / V(3, m) - m.kThird, KEPT, need=ANY)
q("date.mul", "a Date times a Double, minus a Double", "Dim t As Date\nt = kA\nz = t * kB - kAB", lambda m: m.kA * m.kB - m.kAB, KEPT, need=ANY)
q("date.add", "a Date plus a Double, minus a Double", "Dim t As Date\nt = kOne\nz = (t + kU) - kOne", lambda m: m.P(m.kOne + m.kU) - m.kOne, KEPT)
q("const.literals", "literals only", "z = 0.1 * 0.1 - 0.01", lambda m: (m.kTenth * m.kTenth) - V(D(F(1, 100)), m), KEPT, need=ANY)
q("const.sum", "a sum of literals", "z = 0.1 + 0.2 - 0.3", lambda m: (m.kTenth + V(D(F(1, 5)), m)) - V(D(F(3, 10)), m), KEPT, need=ANY)
q("const.declared", "a Const of a product of literals", "Const cP As Double = 0.1 * 0.1\nz = cP - 0.01", lambda m: m.P(m.kTenth * m.kTenth) - V(D(F(1, 100)), m))
q("const.variable", "a variable times a literal", "z = kTenth * 0.1 - 0.01", lambda m: (m.kTenth * m.kTenth) - V(D(F(1, 100)), m), KEPT, need=ANY)
q("const.integers", "integer literals", "z = 1 / 3 - kThird", lambda m: V(1, m) / V(3, m) - m.kThird, KEPT, need=ANY)

MODULE[0] = "Deep"


def deep(m, n, last=None):
    def pending(i):
        s = m.kOne + getattr(m, f"kP{i}") if i <= 11 else m.kOne + m.kZero
        return m.P(s) if i < n else s
    acc = last if last is not None else pending(n)
    for i in range(n if last is not None else n - 1, 0, -1):
        acc = pending(i) - acc if last is None or i < n else m.P(m.kOne + getattr(m, f"kP{i}")) - acc
    return acc


def deep_text(n, last=None):
    def part(i):
        return f"(kOne + kP{i})" if i <= 11 else "(kOne + kZero)"
    text = last or part(n)
    for i in range(n if last else n - 1, 0, -1):
        text = f"({part(i)} - {text})"
    return text


for n in (2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 16, 24):
    odd = n % 2 == 1
    if n == 9:
        # VBA may refuse these as too complex, so they stand in a module that is asked last.
        MODULE[0] = "Deepest"
    q(f"deep.{n:02}", f"{n} sums waiting in a right-nested expression; bit 2^-(52+i) of the answer is sum i's",
      "z = " + deep_text(n) + (" - kOne" if odd else ""), lambda m, n=n, odd=odd: deep(m, n) - m.kOne if odd else deep(m, n), KEPT)
MODULE[0] = "Deep"
q("deep.balanced", "four products in a balanced tree", "z = ((kA * kB - kA / kB) - (kB * kC1 - kC2 * kC3)) - ((kC1 * kC3 - kA * kC2) - (kB / kC3 - kC1 / kC2))",
  lambda m: ((m.P(m.kA * m.kB) - m.P(m.kA / m.kB)) - (m.P(m.kB * m.kC1) - m.P(m.kC2 * m.kC3))) - ((m.P(m.kC1 * m.kC3) - m.P(m.kA * m.kC2)) - (m.P(m.kB / m.kC3) - m.P(m.kC1 / m.kC2))), KEPT)
ONE = "Private Function OneF() As Double\n    OneF = 1\nEnd Function\nPrivate Function OneV() As Variant\n    OneV = 1#\nEnd Function\nPrivate Function OneArg(ByVal x As Double) As Double\n    OneArg = x\nEnd Function"
q("wait.call", "a sum waiting while a user function runs", "z = (kOne + kT) - OneF()", lambda m: m.P(m.kOne + m.kT) - m.kOne, subs=ONE)
q("wait.call.arg", "a sum waiting while a user function with an argument runs", "z = (kOne + kT) - OneArg(kOne)", lambda m: m.P(m.kOne + m.kT) - m.kOne)
q("wait.call.variant", "a sum waiting while a Variant user function runs", "z = (kOne + kT) - CDbl(OneV())", lambda m: m.P(m.kOne + m.kT) - m.kOne)
q("wait.call.two", "two sums waiting while a user function runs", "z = ((kOne + kP8) - ((kOne + kP6) - OneF())) - kOne",
  lambda m: (m.P(m.kOne + m.kP8) - (m.P(m.kOne + m.kP6) - m.kOne)) - m.kOne)
q("wait.property", "a sum waiting while a Property Get runs", "Dim o As VPrecBox\nSet o = New VPrecBox\nz = (kOne + kT) - o.Unit", lambda m: m.P(m.kOne + m.kT) - m.kOne)
q("wait.deep.call", "six sums waiting while a user function runs", "z = " + deep_text(6, "OneF()") + " - kOne", lambda m: deep(m, 6, m.kOne) - m.kOne)
for name, text in (("abs", "Abs(kOne)"), ("sqr", "Sqr(kOne)"), ("int", "Int(kOne)"), ("exp", "Exp(kZero)"), ("cos", "Cos(kZero)"),
                   ("pow", "kOne ^ kTwo"), ("round", "Round(kOne)"), ("clng", "CLng(kOne)"), ("len", 'Len("a")'),
                   ("cdblvariant", "CDbl(vOne)"), ("variantop", "CDbl(vOne * vOne)"), ("index", "gOnes(kOne)"),
                   ("iif", "CDbl(IIf(kOne > kZero, kOne, kZero))"), ("val", 'Val("1")')):
    q(f"wait.{name}", f"a sum waiting while {text.replace(chr(34), chr(39))} is worked out", f"z = (kOne + kT) - {text}", lambda m: m.P(m.kOne + m.kT) - m.kOne,
      KEPT if name in ("abs", "sqr", "int", "index", "clng", "len") else ROUNDED)
q("swap.call", "a user function first, then a sum", "z = OneF() - (kOne + kT)", lambda m: m.kOne - m.P(m.kOne + m.kT), KEPT)

BUMP = "Private Function Bump() As Double\n    gX = gX + 1\n    Bump = 10\nEnd Function\nPrivate Function BumpR(ByRef r As Double) As Double\n    r = r + 1\n    BumpR = 10\nEnd Function\nPrivate Function Say(ByVal c As String, ByVal x As Double) As Double\n    gLog = gLog & c\n    Say = x\nEnd Function"


def order(cid, ask, body, before, after, predict, subs=""):
    q(cid, ask, body, None, predict, alts={"before": lambda: bits(F(before)), "after": lambda: bits(F(after))}, need=("before", "after"), subs=subs)


order("order.module", "x + f() where f changes the module variable x", "gX = 1\nz = gX + Bump()", 11, 12, "before", BUMP)
order("order.module.paren", "(x) + f()", "gX = 1\nz = (gX) + Bump()", 11, 12, "before")
order("order.module.op", "x * 1 + f()", "gX = 1\nz = gX * kOne + Bump()", 11, 12, "before")
order("order.local.byref", "x + f(x) where f changes x ByRef", "Dim x As Double\nx = 1\nz = x + BumpR(x)", 11, 12, "before")
order("order.right", "f() + x", "gX = 1\nz = Bump() + gX", 11, 12, "after")
order("order.array", "a(1) + f(a(1))", "Dim r(1) As Double\nr(1) = 1\nz = r(1) + BumpR(r(1))", 11, 12, "before")
for cid, ask, expr, alts, predict in (
        ("order.log.sum", "the order of A * B + C", 'Say("A", 2) * Say("B", 3) + Say("C", 4)', {"left": "ABC", "sum-right-first": "CAB"}, "left"),
        ("order.log.nested", "the order of A - B * C", 'Say("A", 9) - Say("B", 2) * Say("C", 3)', {"left": "ABC", "deeper-first": "BCA"}, "left"),
        ("order.log.compare", "the order of A > B", 'CDbl(Say("A", 9) > Say("B", 2))', {"left": "AB", "right": "BA"}, "left"),
        ("order.log.power", "the order of A ^ B", 'Say("A", 2) ^ Say("B", 3)', {"left": "AB", "right": "BA"}, "left")):
    q(cid, ask, f"gLog = \"\"\nz = {expr}\ns = gLog", None, predict, "s", {k: (lambda t=t: t) for k, t in alts.items()}, tuple(alts))

# ---- output --------------------------------------------------------------------------------

HYPOTHESES = (KEPT, ROUNDED, "step", "double")


def answer(case, name):
    if case["model"] is None:
        return None
    try:
        r = case["model"](M(name))
        return r if isinstance(r, str) else bits(D(r.v))
    except Vba as e:
        return f"err {e}"


def write(name, text):
    with open(os.path.join(HERE, name), "w", encoding="ascii", newline="\n") as f:
        f.write(text)


def hexes(v):
    h = bits(v)
    return f'"{h[:8]}", "{h[8:]}"'


def main():
    seen = set()
    lines = ["id\tmodule\tasks about\tkept\trounded\tstep\tdouble\tothers\tpredicted\tpredicted answer"]
    for c in CASES:
        assert c["id"] not in seen, c["id"]
        seen.add(c["id"])
        got = {h: answer(c, h) for h in HYPOTHESES} if c["model"] else {}
        got.update({k: f() for k, f in c["alts"].items()})
        need = c["need"]
        assert len({got[h] for h in need}) == len(need), (c["id"], got)
        for h in need:
            assert got[h] is not None
        c["got"] = got
        others = ";".join(f"{k}={got[k]}" for k in c["alts"])
        lines.append("\t".join([c["id"], "VPrec" + c["module"], c["ask"]] + [got.get(h) or "-" for h in HYPOTHESES]
                               + [others or "-", c["predict"], got[c["predict"]]]))
    write("predictions.tsv", "\n".join(lines) + "\n")

    core = ['Attribute VB_Name = "VPrecCore"', "Option Explicit",
            "' Operands and helpers of the extended-precision questions (dc-77u9b). Written by gen.py.",
            "Public Type TRec", "    x As Double", "    y As Double", "    w As Double", "End Type",
            "Private Type TDouble", "    v As Double", "End Type",
            "Private Type TWords", "    lo As Long", "    hi As Long", "End Type"]
    core += ["Public gOut As String", "",
             "Public Function Made(ByVal hi As String, ByVal lo As String) As Double",
             "    Dim w As TWords, d As TDouble", '    w.hi = CLng("&H" & hi)', '    w.lo = CLng("&H" & lo)',
             "    LSet d = w", "    Made = d.v", "End Function", "",
             "Public Function Bits(ByVal x As Double) As String",
             "    Dim w As TWords, d As TDouble", "    d.v = x", "    LSet w = d",
             '    Bits = Right$("0000000" & Hex$(w.hi), 8) & Right$("0000000" & Hex$(w.lo), 8)', "End Function", "",
             "Public Function Dot(ByVal t As String) As String", '    Dot = Replace(t, ",", ".")', "End Function", "",
             "Public Sub Reply(ByVal id As String, ByVal text As String)",
             "    gOut = gOut & id & vbTab & text & vbLf", "End Sub", ""]
    write("VPrecCore.bas", "\n".join(core))
    write("VPrecBox.cls", "\n".join([
        "Option Explicit", "Public Amount As Double", "Private mTotal As Double", "Private kA As Double", "Private kB As Double",
        "Private kAB As Double", "", "Private Sub Class_Initialize()"] + [f"    {k} = Made({hexes(K[k])})" for k in ("kA", "kB", "kAB")]
        + ["End Sub", "",
        "Public Property Get Total() As Double", "    Total = mTotal", "End Property",
        "Public Property Let Total(ByVal x As Double)", "    mTotal = x", "End Property",
        "Public Property Get Product() As Double", "    Product = kA * kB", "End Property",
        "Public Property Get Unit() As Double", "    Unit = 1", "End Property",
        "Public Function Less(ByVal x As Double) As Double", "    Less = x - kAB", "End Function", ""]))
    for module in dict.fromkeys(c["module"] for c in CASES):
        mine = [c for c in CASES if c["module"] == module]
        text = "\n".join(c["body"] + "\n" + c["subs"] for c in mine)
        # A module holds only the operands it uses: the JIT's compile time grows with module-level
        # variables times procedures.
        used = {**{k: ("Single" if k in SING else "Double", f"Made({hexes(v)})") for k, v in K.items()},
                "sOne": ("Single", "1"), "cA": ("Currency", f"{float(CUR)}@"), "cB": ("Currency", f"{float(CUR3)}@"),
                "vOne": ("Variant", "1#"), "gX": ("Double", "0"), "gLog": ("String", '""')}
        used = {k: v for k, v in used.items() if re.search(rf"\b{k}\b", text)}
        ones = ["Private gOnes(2) As Double"] if "gOnes" in text else []
        out = [f'Attribute VB_Name = "VPrec{module}"', "Option Explicit",
               "' Where does VBA round a Double expression? (dc-77u9b) Written by gen.py; predictions.tsv has", "' each case's question and the answers that would settle it."]
        out += [f"Private {k} As {t}" for k, (t, _) in used.items()] + ones + ["", "Private Sub Setup()", '    gOut = ""']
        out += [f"    {k} = {v}" for k, (_, v) in used.items()] + (["    gOnes(1) = 1"] if ones else [])
        out += ["End Sub", "", "Public Function Run() As String", "    Setup"]
        out += [f"    Ask{i}" for i in range(1, len(mine) + 1)] + ["    Run = gOut", "End Function", ""]
        for i, c in enumerate(mine, 1):
            assert all(len(l) < 900 for l in c["body"].split("\n"))
            decl = {"z": "Dim z As Double", "n": "Dim n As Long", "s": "Dim s As String"}
            uses = [c["out"]] + (["z"] if c["out"] == "s" and "\nz = " in c["body"] else []) + (["n"] if c["id"] == "for.step" else [])
            shown = {"z": "Bits(z)", "n": "CStr(n)", "s": "s"}[c["out"]]
            out += [f"Private Sub Ask{i}()"] + [f"    {decl[u]}" for u in uses] + ["    On Error GoTo Failed"]
            out += ["    " + l for l in c["body"].split("\n")]
            out += [f'    Reply "{c["id"]}", {shown}', "    Exit Sub", "Failed:", f'    Reply "{c["id"]}", "err " & Err.Number', "End Sub", ""]
        for c in mine:
            if c["subs"]:
                out += [c["subs"], ""]
        write(f"VPrec{module}.bas", "\n".join(out))
    modules = list(dict.fromkeys(c["module"] for c in CASES))
    for name, chosen in (("spec.json", [m for m in modules if m != "Deepest"]), ("spec-deepest.json", ["Deepest"])):
        spec = {"cases": [{"id": "VPrec" + m, "entry": f"VPrec{m}.Run", "cell": "=Run()", "modules": [
            {"name": "VPrecCore", "kind": 1, "path": "VPrecCore.bas"}, {"name": "VPrecBox", "kind": 2, "path": "VPrecBox.cls"},
            {"name": "VPrec" + m, "kind": 1, "path": f"VPrec{m}.bas"}]} for m in chosen]}
        write(name, json.dumps(spec, indent=1) + "\n")
    print(len(CASES), "cases")


def save(paths):
    answers, cells = {}, {}
    for path in paths:
        with open(path, encoding="utf-8-sig") as f:
            results = json.load(f)
        for r in results if isinstance(results, list) else [results]:
            for text, into in ((r["run_value"], answers), (r["cell_value"], cells)):
                into.update(l.split("\t", 1) for l in (text or "").replace("\r", "").split("\n") if "\t" in l)
    with open(os.path.join(HERE, "predictions.tsv"), encoding="ascii") as f:
        rows = [l.rstrip("\n").split("\t") for l in f][1:]
    write("excel.tsv", "# Excel's answers to predictions.tsv, id and answer\n" + "".join(f"{r[0]}\t{answers[r[0]]}\n" for r in rows if r[0] in answers))
    for r in rows:
        have = answers.get(r[0])
        names = [n for n, v in zip(HYPOTHESES, r[3:7]) if v == have] + [o.split("=")[0] for o in r[7].split(";") if o.split("=")[-1] == have]
        note = "" if have == r[9] else "  prediction was " + r[8]
        note += "" if cells.get(r[0]) == have else f"  in a cell: {cells.get(r[0])}"
        print(r[0], have, "/".join(names) or "NONE OF THE CANDIDATES", note)


if __name__ == "__main__":
    save(sys.argv[2:]) if sys.argv[1:2] == ["save"] else main()
