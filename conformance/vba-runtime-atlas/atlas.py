"""The VBA runtime atlas's file side (dc-759hh.2; README.md). Standard library only.

  python -I atlas.py rows                     rewrite the generated row sets (rows/maths-edges.rows, the shape sets,
                                              rows/probe-cells.rows, rows/pow-shape.rows)
  python -I atlas.py spec <run-dir> [set ..]  Excel side: batch files, batches.txt, AtlasRun.bas and
                                              spec.json for scripts/run-excel-probe-session.ps1
                                              (default: every set without Excel answers, and mathshape)
  python -I atlas.py save <run-dir>           Excel side: the .out files into excel/<set>.tsv with the
                                              reading and digests, one line per set in excel/runs.tsv
  python -I atlas.py score-crt [set ..]      Windows: Excel's answers against msvcr100/110/120 and
                                              ucrtbase sin cos atan exp log sqrt pow (ctypes)
  python -I atlas.py judge <report-dir> [--status] [--show] [--bank <dir> --lane <lane>]
                                              Excel's answers against CalcVBA's (the files written by
                                              VBA_ATLAS_REPORT=<report-dir> cargo test -p
                                              calcvba-differential --test it vba_runtime_atlas::): counts per
                                              function and backend; --status rewrites status.tsv;
                                              --bank writes a WitnessSet per set and function for the
                                              rows that differ; --show prints each differing row
                                              readably (numbers in decimal, text quoted)
  python -I atlas.py digests <report-dir> [--against <file>]
                                              one answers digest per set and backend of a CalcVBA
                                              run, with its answered-row count and rows digest, to
                                              compare hosts; --against prints the differences, the
                                              incomplete pairs and the sets only one side ran, and
                                              counts as equal only sets both answered in full over
                                              the same rows (tests: test_atlas.py)
"""

import csv
import datetime
import glob
import hashlib
import json
import math
import os
import platform
import random
import struct
import subprocess
import sys
from fractions import Fraction

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.normpath(os.path.join(HERE, "..", ".."))
ROWS = os.path.join(HERE, "rows")
EXCEL = os.path.join(HERE, "excel")
MATHSHAPE = os.path.join(REPO, "docs", "research", "math-shape", "MathShape.excel.txt")
BATCH_ROWS = 2000
ROWS_TAG = "dnacalc-vba-atlas-rows/1"
ANSWERS_TAG = "dnacalc-vba-atlas-answers/1"
BACKENDS = ("vm3", "jit")
CLASSES = ["exact", "last_bit", "numeric", "gross", "structural"]


# ---- files ----------------------------------------------------------------------------------

def data_lines(text):
    for line in text.replace("\r", "").split("\n"):
        if line and not line.startswith("#") and not line.startswith("id\t"):
            yield line


def read_rows(path):
    with open(path, encoding="utf-8") as f:
        return [tuple((line.split("\t", 2) + ["", ""])[:3]) for line in data_lines(f.read())]


def read_answers(path):
    """(meta, {id: (result, err)}) from an answers file; meta from its '# key<TAB>value' lines."""
    meta, answers = {}, {}
    with open(path, encoding="utf-8") as f:
        text = f.read()
    for line in text.replace("\r", "").split("\n"):
        if line.startswith("# ") and "\t" in line:
            key, value = line[2:].split("\t", 1)
            meta[key] = value
    for line in data_lines(text):
        parts = line.split("\t")
        answers[parts[0]] = (parts[1], parts[2] if len(parts) > 2 else "")
    return meta, answers


def mathshape():
    """The words MathShape.bas captured (2026-11-20) as rows and Excel answers."""
    names = {"sin": "Sin", "cos": "Cos", "tan": "Tan", "atn": "Atn", "exp": "Exp", "log": "Log"}
    rows, answers = [], {}
    with open(MATHSHAPE, encoding="utf-8") as f:
        for i, line in enumerate(f.read().split("\n")):
            if not line.strip():
                continue
            fn, x, y = line.split()
            rid = f"mathshape.{i + 1}"
            rows.append((rid, names[fn], "r8:" + x.lower()))
            answers[rid] = ("-", y[3:]) if y.startswith("ERR") else ("r8:" + y.lower(), "0")
    meta = {"source": "docs/research/math-shape/MathShape.bas", "excel_build": "16.0.20527",
            "platform": "Windows", "bitness": "64-bit", "cpu": "AMD Ryzen 7 4800H",
            "capture_date": "2026-11-20"}
    return rows, answers, meta


def all_sets():
    """{name: (rows, answers or None, meta)}: mathshape and every rows/<set>.rows."""
    out = {"mathshape": mathshape()}
    for path in sorted(glob.glob(os.path.join(ROWS, "*.rows"))):
        name = os.path.splitext(os.path.basename(path))[0]
        answers_path = os.path.join(EXCEL, name + ".tsv")
        meta, answers = read_answers(answers_path) if os.path.exists(answers_path) else ({}, None)
        out[name] = (read_rows(path), answers, meta)
    return out


def digest(tag, lines):
    h = hashlib.sha256((tag + "\n").encode("utf-8"))
    for line in lines:
        h.update((line + "\n").encode("utf-8"))
    return h.hexdigest()


def rows_digest(rows):
    return digest(ROWS_TAG, ("\t".join(r) for r in rows))


def answers_digest(rows, answers):
    return digest(ANSWERS_TAG, ("\t".join((r[0],) + tuple(answers.get(r[0], ("<missing>", "")))) for r in rows))


# ---- generated row sets ---------------------------------------------------------------------

def r8w(bits):
    return "r8:%016x" % (bits & 0xFFFFFFFFFFFFFFFF)


def r8(x):
    return r8w(struct.unpack("<Q", struct.pack("<d", x))[0])


def bits(x):
    return struct.unpack("<Q", struct.pack("<d", x))[0]


SPECIAL = [0x0, 0x8000000000000000, 0x7FF0000000000000, 0xFFF0000000000000, 0x7FF8000000000000,
           0xFFF8000000000000, 0x7FF0000000000001, 0x1, 0x000FFFFFFFFFFFFF, 0x0010000000000000,
           0x7FEFFFFFFFFFFFFF, 0xFFEFFFFFFFFFFFFF, 0x3FF0000000000000, 0xBFF0000000000000,
           0x3FE0000000000000, 0x4000000000000000]


def maths_edges():
    """Edge inputs for the maths family that Excel has not answered yet (README, "Canaries")."""
    calls = []
    unary = ["Sin", "Cos", "Tan", "Atn", "Exp", "Log", "Sqr", "Abs", "Sgn", "Int", "Fix", "Round",
             "CInt", "CLng", "CByte", "CCur", "CSng", "Hex", "Oct"]
    for fn in unary:
        calls += [(fn, r8w(w)) for w in SPECIAL]
    for fn in ["Sin", "Cos", "Tan"]:
        for k in range(1, 17):
            w = bits(k * math.pi / 2)
            calls += [(fn, r8w(w + d)) for d in (-2, -1, 0, 1, 2)]
        calls += [(fn, r8(2.0 ** k)) for k in range(-30, 63)]
        for w in (0x43DFFFFFFDDAD22F, 0x43DFFFFFFDDAD230, 0xC3DFFFFFFDDAD22F, 0xC3DFFFFFFDDAD230,
                  0x43E0000000000000):
            calls.append((fn, r8w(w)))
    for w in (0x40862E42FEFA39EF, 0xC086232BDD7ABCD2, 0xC0874910D52D3051, 0xC0874910D52D3052):
        calls += [("Exp", r8w(w + d)) for d in range(-3, 4)]
    calls += [("Exp", r8(float(k))) for k in range(-750, 711, 10)]
    calls += [("Log", r8w(0x3FF0000000000000 + d)) for d in (-4, -3, -2, -1, 1, 2, 3, 4)]
    calls += [("Log", r8(2.0 ** k)) for k in [-1074, -1073, -1050] + list(range(-1022, 1024, 31))]
    calls += [("Log", r8(x)) for x in (math.e, 10.0, 0.1, 1e-300, 1e300)]
    calls += [("Atn", r8(2.0 ** k)) for k in range(-30, 61, 2)]
    calls += [("Atn", r8w(w)) for w in (0x3FF0000000000001, 0x3FEFFFFFFFFFFFFF)]
    calls += [("Atn", r8(x)) for x in (math.sqrt(2) - 1, 1e300, -1e300)]
    calls += [("Sqr", r8(x)) for x in (2.0, 3.0, 5.0, 1e-310, 0.5)]
    calls += [("Sqr", r8w(w)) for w in (0x4010000000000001, 0x400FFFFFFFFFFFFF, 0x8000000000000001)]
    for fn in ["Abs", "Sgn", "Int", "Fix", "Round", "CInt", "CLng", "CByte", "CCur", "Hex", "Oct"]:
        calls += [(fn, r8(x)) for x in (0.5, -0.5, 1.5, -1.5, 2.5, -2.5, 254.5, 255.5, 32767.5,
                                         -32768.5, 2147483647.5, -2147483648.5, 4503599627370495.5,
                                         1e15 + 0.5, 1e300, 0.00005, 0.00015, -0.00005)]
    for fn in ["Abs", "Int", "Fix", "Sgn", "Hex", "Oct"]:
        calls += [(fn, c) for c in ("i2:8000", "i2:7fff", "i4:80000000", "i4:7fffffff",
                                    "cy:8000000000000000", "cy:7fffffffffffffff", "cy:0000000000000005",
                                    "cy:fffffffffffffffb", "ui1:ff", "bool:ffff", "empty", "date:bff8000000000000")]
    calls += [("CSng", r8w(w)) for w in (0x3FF0000010000000, 0x3FF0000030000000, 0x3FF000000FFFFFFF,
                                         0x47EFFFFFE0000000, 0x47EFFFFFDFFFFFFF, 0x36A0000000000000,
                                         0x3690000000000000, 0x3690000000000001)]
    for x, d in ((2.675, 2), (1.005, 2), (0.125, 2), (0.375, 2), (2.5, 0), (3.5, 0), (-2.5, 0),
                 (1234.5678, 2), (1234.5678, -1), (0.1 + 0.2, 15), (math.pi, 22), (1e300, 2), (2.5, 1)):
        calls.append(("Round", r8(x) + " i4:%08x" % (d & 0xFFFFFFFF)))
    pairs = [(0.0, 0.0), (0.0, -1.0), (0.0, 0.5), (-8.0, 1 / 3), (-2.0, 3.0), (-2.0, 0.5), (2.0, 1024.0),
             (2.0, 1023.0), (2.0, -1074.0), (2.0, -1075.0), (10.0, 308.0), (10.0, 309.0), (1.0, 1e308),
             (-1.0, 1e308), (-1.0, 1e15 + 1), (2.0, 0.5), (3.0, -2.0), (1.0000001, 1e9), (0.5, 1074.0),
             (0.5, 1075.0), (math.e, 709.0), (-0.0, -1.0), (-0.0, 3.0), (-0.0, 0.5)]
    pairs += [(10.0, float(k)) for k in range(-10, 26)]
    pairs += [(1.1, float(k)) for k in range(1, 41)]
    calls += [("^", r8(a) + " " + r8(b)) for a, b in pairs]
    calls += [("^", c) for c in ("i2:0002 i2:000a", "i2:0002 i2:0010", "i4:00000003 r8:" + "%016x" % bits(0.5),
                                 "cy:0000000000004e20 i2:0003", "i2:fffe i2:0003")]
    ops = ["+", "-", "*", "/", "\\", "Mod"]
    operands = ["i2:7fff i2:0001", "i2:8000 i2:ffff", "i4:7fffffff i4:00000001", "i4:00010000 i4:00010000",
                "cy:7fffffffffffffff cy:0000000000002710", "cy:0000000000000001 cy:0000000000000001",
                "cy:0000000000004e20 cy:0000000000007530", r8(2.5) + " " + r8(1.5), r8(-2.5) + " " + r8(1.5),
                r8(0.0) + " " + r8(0.0), r8(1.0) + " " + r8(0.0), r8(1e308) + " " + r8(1e308),
                "i2:0007 r4:40000000", "r4:3f800000 r4:33800000", "bool:ffff i2:0001", "empty i2:0005"]
    for op in ops:
        calls += [(op, o) for o in operands]
    calls += [("Neg", c) for c in ("i2:8000", "i4:80000000", "cy:8000000000000000", r8(0.0), "empty")]
    calls += [("Rnd", r8(x)) for x in (-1.0, -0.5, -2.0 ** -30, -1e300, -12345.678)]
    return [(f"maths-edges.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def pow_shape():
    """`^` over a dense spread of Double operands, to identify the C runtime pow (as MathShape did
    for Sin..Log): fractional exponents, integer exponents, wide magnitudes, negative bases."""
    exponents = [0.5, 1.5, 2.37, -1.3, 7.7, 30.1, -45.3, 100.7, 0.01, 3.0]
    pairs = [(k * 0.0107, exponents[k % len(exponents)]) for k in range(1, 1001)]
    pairs += [(1.0 + k * 0.0137, float(k % 41 - 10)) for k in range(1, 501)]
    pairs += [(10.0 ** (k / 10.0) * 1.1, [1.37, -0.73, 2.0][k % 3]) for k in range(1, 201)]
    pairs += [(-(k * 0.37), float(k % 9)) for k in range(1, 301)]
    return [(f"pow-shape.{i + 1}", "^", r8(a) + " " + r8(b)) for i, (a, b) in enumerate(pairs)]


def pow_tie_shape():
    """`^` where the exact power lies within 0.012 units in the last place of the tie between two
    Doubles, so the answer shows the error of the C runtime's pow (dc-q6brh.112): integer powers
    of decimals, compound growth, fractional exponents and wide magnitudes. pow-shape has only a
    few such pairs: they tell Excel's pow from AMD's win-libm and AOCL-LibM, but not from two
    builds of Arm's."""
    from decimal import Decimal, localcontext
    pairs = [(k * 0.01, float(y)) for k in range(1, 1500) for y in (2, 3, 4, 5, 7, 10, 13)]
    pairs += [(1.0 + k * 0.0025 / 12.0, float(n)) for k in range(1, 81) for n in range(2, 361)]
    pairs += [(k * 0.37, y) for k in range(1, 1500) for y in (1.0 / 3.0, 0.25, 1.5, -0.5, 0.1, -1.0)]
    pairs += [(10.0 ** (k / 37.0), y) for k in range(-3000, 3001) for y in (1.1, -0.7, 3.3)]
    rows = []
    with localcontext() as context:
        context.prec = 50
        for a, b in pairs:
            exact = Decimal(a) ** Decimal(b)
            if not Decimal("1e-307") < exact < Decimal("1e308"):
                continue
            position = exact / Decimal(math.ulp(float(exact)))
            if abs(position % 1 - Decimal("0.5")) < Decimal("0.012"):
                rows.append(("^", r8(a) + " " + r8(b)))
    return [(f"pow-tie-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(dict.fromkeys(rows))]


def cy(units):
    """A Currency cell of `units` ten-thousandths."""
    return "cy:%016x" % (units & 0xFFFFFFFFFFFFFFFF)


def i8(n):
    return "i8:%016x" % (n & 0xFFFFFFFFFFFFFFFF)


def i2(n):
    return "i2:%04x" % (n & 0xFFFF)


def i4(n):
    return "i4:%08x" % (n & 0xFFFFFFFF)


def round_shape():
    """Round: decimal ties as stored Doubles, exact .5 ties, near ties, many digit counts, Currency."""
    calls = [("Round", r8(k * 0.005) + " " + i4(2)) for k in range(1, 401)]
    calls += [("Round", r8(k * 0.05) + " " + i4(1)) for k in range(1, 201)]
    calls += [("Round", r8(k + 0.5)) for k in range(-100, 101)]
    for k in range(0, 51):
        w = bits(k + 0.5)
        calls += [("Round", r8w(w - 1)), ("Round", r8w(w + 1))]
    calls += [("Round", r8(1.23456789012345 * 10.0 ** e) + " " + i4(d)) for e in range(-10, 21) for d in (0, 3, 6, 9, 12)]
    calls += [("Round", r8(math.pi * 10.0 ** e) + " " + i4(d)) for e in range(-3, 4) for d in range(15, 23)]
    calls += [("Round", cy(5 * k) + " " + i4(3)) for k in range(-100, 101)]
    return [(f"round-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def conv_shape():
    """The integer, Currency and Single conversions over ties and near ties, LongLong edges, Hex/Oct."""
    calls = []
    for fn in ("CInt", "CLng", "CByte", "CLngLng", "CCur"):
        calls += [(fn, r8(k + 0.5)) for k in range(-10, 11)]
        calls += [(fn, r8(k * 0.1)) for k in range(-30, 31)]
    calls += [("CCur", r8(k * 0.00005)) for k in range(1, 301)]
    calls += [("CSng", r8w(0x3FF0000000000000 + (2 * k + 1) * 0x10000000)) for k in range(0, 101)]
    calls += [("CSng", r8(k * 0.1)) for k in range(1, 101)]
    calls += [("CLngLng", r8w(0x43E0000000000000 - k)) for k in range(0, 5)]
    calls += [("CLngLng", r8w(0xC3E0000000000000 + d)) for d in (-1, 0, 1)]
    calls += [("CLngLng", c) for c in (cy(-(2 ** 63)), cy(2 ** 63 - 1), cy(5), cy(15), cy(25), cy(-5))]
    for fn in ("Hex", "Oct", "Abs", "Int", "Fix", "Sgn", "CDbl", "CLng", "CCur", "Neg"):
        calls += [(fn, i8(n)) for n in (-(2 ** 63), 2 ** 63 - 1, -1, 0, 2 ** 53 + 1, -(2 ** 31) - 1)]
    for fn in ("Hex", "Oct"):
        calls += [(fn, r8(x)) for x in (2.0 ** 31, 2.0 ** 32, 2.0 ** 53, 2.0 ** 31 - 0.5, -(2.0 ** 31) - 0.5,
                                          2.0 ** 63 - 1024, 4294967295.5, -0.5, 0.5, 1.5)]
    # CDec: the digits kept from Double and Single sources, and whether text keeps the scale.
    calls += [("CStr(CDec)", r8(x)) for x in (0.1, 1 / 3, 2 / 3, 1e-5, 123456789012345678.0, 0.1 + 0.2,
                                              1e28, 7.9e28, 1e-28, 5e-29, math.pi, -2.5, 1e15 + 0.3)]
    calls += [("CStr(CDec)", r8(k * 0.1)) for k in range(1, 31)]
    calls += [("CStr(CDec)", "r4:%08x" % struct.unpack("<I", struct.pack("<f", x))[0]) for x in (0.1, 1 / 3, 16777217.0)]
    calls += [("CStr(CDec)", bstr) for bstr in (
        "bstr:" + "".join("%04x" % ord(c) for c in s) for s in (
            "1.10", "1.1", "1.100000", "100", "1E2", "0.000", "-0.0", "79228162514264337593543950335",
            "7.9228162514264337593543950335", "0.0000000000000000000000000001", "0.00000000000000000000000000001",
            "12345678901234567890.123456789"))]
    calls += [("CStr(CDec)", c) for c in (cy(1), cy(-15), cy(2 ** 63 - 1), i8(2 ** 63 - 1), i4(-(2 ** 31)))]
    return [(f"conv-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def cy_shape():
    """Currency arithmetic and the integer operators: rounding of products and quotients, operand
    rounding of \\ and Mod, overflow promotion of Integer and Long."""
    calls = []
    for a in range(1, 41):
        for b in (5000, 3, 12345, -1, 7):
            calls += [("*", cy(a * 7) + " " + cy(b)), ("/", cy(a * 7) + " " + cy(b))]
    calls += [("*", cy(12345) + " " + r8(k * 0.1)) for k in range(1, 101)]
    calls += [("/", cy(12345) + " " + r8(k * 0.1)) for k in range(1, 101)]
    calls += [("+", cy(1) + " " + r8(k * 0.00001)) for k in range(1, 101)]
    for fn in ("Int", "Fix", "Abs", "Round"):
        calls += [(fn, cy(k * 7)) for k in range(-25, 26)]
    for op in ("\\", "Mod"):
        calls += [(op, r8(k * 0.5) + " " + r8(b)) for k in range(-20, 21) for b in (2.5, -1.5, 3.0, 0.5)]
    for op in ("+", "-", "*"):
        calls += [(op, i2(32767 - a) + " " + i2(b)) for a in range(0, 3) for b in (1, 2, 3, -32768)]
        calls += [(op, i4(2 ** 31 - 1 - a) + " " + i4(b)) for a in range(0, 3) for b in (1, 2, -(2 ** 31))]
        calls += [(op, i2(300) + " " + i2(200)), (op, i4(65536) + " " + i4(65536)),
                  (op, i2(32767) + " r4:3f800000"), (op, i4(2 ** 31 - 1) + " " + cy(10000))]
    return [(f"cy-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def rnd_shape():
    """Rnd(-x): the seed each negative argument gives (Double and Single arguments)."""
    calls = [("Rnd", r8(-k * 0.37)) for k in range(1, 301)]
    calls += [("Rnd", r8(-(2.0 ** k))) for k in range(-40, 61)]
    calls += [("Rnd", "r4:%08x" % (0x80000000 | struct.unpack("<I", struct.pack("<f", k * 0.37))[0]))
              for k in range(1, 51)]
    return [(f"rnd-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def round_bits(v, precision, emin):
    """The exact Fraction v to `precision` significant bits, ties to even, subnormal below 2^emin."""
    if v == 0:
        return v
    a = abs(v)
    e = a.numerator.bit_length() - a.denominator.bit_length()
    if Fraction(2) ** e > a:
        e -= 1
    quantum = Fraction(2) ** (max(e, emin) - precision + 1)
    r = round(a / quantum) * quantum
    return r if v > 0 else -r


def rounds_twice(v):
    """Whether rounding v to 64 bits (an x87 register) and then to a Double gives another Double."""
    once = round_bits(v, 53, -1022)
    return round_bits(round_bits(v, 64, -16382), 53, -1022) != once


def root_beside_tie(rng):
    """x whose square root is so close below the middle of two Doubles that 64 bits reach the middle:
    M*M - r = x * 2^55 with M an odd 54-bit number and r small."""
    while True:
        r = rng.getrandbits(38) * 8 + 1
        m = 1
        for k in range(3, 56):  # a square root of r modulo 2^k, one bit at a time
            if (m * m - r) >> k & 1:
                m += 1 << (k - 1)
        for middle in (m % 2 ** 54, (2 ** 55 - m) % 2 ** 54):
            if middle.bit_length() != 54 or (middle * middle - r) % 2 ** 55:
                continue
            word = (middle * middle - r) >> 55
            # Half to even: the middle is (middle + 1) / 2 or (middle - 1) / 2; only the first is wrong.
            if word.bit_length() == 53 and (middle + 1) // 2 % 2 == 0:
                return math.ldexp(word, 2 * rng.randint(-30, 30) - 51)


def arith_shape():
    """Single arithmetic operations whose Double result differs when the operation runs with 64
    significant bits and is rounded again on the store (x87), as Variants and as typed variables;
    Single operands beside every subtype; Currency and LongLong into Double and Single."""
    rng = random.Random(20261222)
    calls = []

    def near_tie(a, b, op, eb):
        """Whether bits 54 to 64 of a op b * 2^eb are those of a tie, or one below: only then can it round twice."""
        a, b = a << 80, b << (80 + eb)
        n = {"+": a + b, "-": a - b, "*": a * b, "/": (a << 80) // b}[op]
        return n >> (n.bit_length() - 64) & 0x7FF in (0x3FF, 0x400)

    work = {"+": lambda a, b: a + b, "-": lambda a, b: a - b, "*": lambda a, b: a * b, "/": lambda a, b: a / b}

    def pairs(op, count, exponents, limit=None):
        while count:
            a, b = (rng.getrandbits(52) | 1 << 52 for _ in exponents)
            ea, eb = (rng.randint(*e) for e in exponents)
            if limit is None and not near_tie(a, b, op, eb if op in "+-" else 0):
                continue
            a, b = math.ldexp(a, ea - 52), math.ldexp(b, eb - 52)
            if op in "+-" and rng.random() < 0.5:
                a, b = b, a
            v = work[op](Fraction(a), Fraction(b))
            if rounds_twice(v) and (limit is None or abs(v) < limit):
                count -= 1
                yield a, b

    subnormal = Fraction(1, 2 ** 1022)
    for op in work:
        found = list(pairs(op, 60, ((0, 0), (-30, -14)) if op in "+-" else ((-40, 40), (-40, 40))))
        if op in "*/":
            found += pairs(op, 20, ((-512, -512), (-512, -512)) if op == "*" else ((-1000, -1000), (23, 23)), subnormal)
        for a, b in found:
            calls += [(op, r8(a) + " " + r8(b)), (op + ":DD", r8(a) + " " + r8(b))]
        if op != "/":
            calls += [(op + "=:DD", r8(a) + " " + r8(b)) for a, b in found[:20]]
    for _ in range(40):
        x = root_beside_tie(rng)
        calls += [("Sqr", r8(x)), ("Sqr:D", r8(x))]
    singles = ["r4:%08x" % (0x3F800000 + rng.getrandbits(25)) for _ in range(12)]
    others = ["i2:3039", "i2:0003", "i4:075bcd15", "i4:00000003", "ui1:07", "bool:ffff", "cy:0000000000007531",
              r8(1.1), "date:40e5b2a666666666", "i8:0000000000000007", "empty", "bstr:" + "".join("%04x" % ord(c) for c in "1.1")]
    for op in work:
        for i, f in enumerate(singles):
            g, other = singles[(i + 5) % len(singles)], others[i]
            calls += [(op, f + " " + g), (op + ":FF", f + " " + g), (op, f + " " + other), (op, other + " " + f)]
    # Currency into Double. n / 10000 is never within 1/1250 of a unit in the last place of a tie, so
    # working with 64 bits cannot change it; multiplying by the Double 0.0001 would.
    for _ in range(60):
        n = rng.getrandbits(rng.randint(20, 63))
        calls += [(fn, cy(n)) for fn in ("CDbl", "CSng")] + [("*", cy(n) + " " + r8(1.0)), ("/", cy(n) + " " + r8(1.0))]
    # LongLong into Single: just above a tie, which rounding to a Double first turns into the tie.
    for _ in range(40):
        n = (1 << 23 | rng.getrandbits(23)) << 39 | 1 << 38 | rng.randint(1, 255)
        calls += [("CSng", i8(n)), ("CDbl", i8(n))]
    return [(f"arith-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def maths_wide_shape():
    """Sin Cos Tan Atn Exp Log over their whole argument ranges with random significands (MathShape
    has few arguments past 2^16 and none of the subnormal ones)."""
    rng = random.Random(20261223)
    calls = []

    def word(e):
        return math.copysign(math.ldexp(1 + rng.random(), e), rng.random() - 0.5)

    for fn in ("Sin", "Cos", "Tan"):
        calls += [(fn, r8(word(e))) for e in range(-30, 62) for _ in range(8)]
    calls += [("Atn", r8(word(e))) for e in list(range(-30, 70)) * 6 + [-1074, -1030, -600, 300, 1000]]
    calls += [("Exp", r8(rng.uniform(-745.2, 709.8))) for _ in range(600)]
    calls += [("Exp", r8(rng.uniform(-745.2, -708.3))) for _ in range(150)]
    calls += [("Exp", r8(word(e))) for e in range(-60, 0) for _ in range(3)]
    calls += [("Log", r8(abs(word(e)))) for e in range(-1070, 1024, 3)]
    calls += [("Log", r8(1 + word(e))) for e in range(-52, -1) for _ in range(4)]
    return [(f"maths-wide-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def round_large_shape():
    """Round with digits on values too large to have them, where scaling by a power of ten can change
    the Double, and digit counts whose power of ten is not exact."""
    rng = random.Random(20261224)
    calls = []
    for e in range(44, 70, 2):
        for d in (0, 1, 2, 3, 6, 9, 15, 22):
            calls += [("Round", r8(math.ldexp(1 + rng.random(), e)) + " " + i4(d)) for _ in range(3)]
    for e in range(-10, 44, 6):
        for d in (12, 14, 15, 16, 17, 20, 22):
            calls += [("Round", r8(math.ldexp(1 + rng.random(), e)) + " " + i4(d)) for _ in range(2)]
    calls += [("Round", r8(x) + " " + i4(d)) for x in (1e100, 1e290, 1e300, 1.7976931348623157e308) for d in (0, 1, 5, 9, 15, 22)]
    calls += [("Round", "r4:%08x" % (0x3F000000 + rng.getrandbits(27)) + " " + i4(d)) for d in range(0, 8) for _ in range(6)]
    return [(f"round-large-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def randomize_shape():
    """Rnd -1, Randomize x, then the next Rnd: the seed VBA takes from x (`Randomize` in the probe)."""
    rng = random.Random(20261225)
    calls = [("Randomize", r8(math.copysign(math.ldexp(1 + rng.random(), rng.randint(-60, 60)), rng.random() - 0.5))) for _ in range(120)]
    calls += [("Randomize", r8(x)) for x in (0.0, -0.0, 1.0, 86399.99, 43200.5, 5e-324, 1.7976931348623157e308)]
    calls += [("Randomize", "r4:%08x" % rng.randint(0x30000000, 0x50000000)) for _ in range(30)]
    calls += [("Randomize", i4(rng.getrandbits(32))) for _ in range(20)] + [("Randomize", i2(rng.getrandbits(16))) for _ in range(10)]
    calls += [("Randomize", cy(rng.getrandbits(40))) for _ in range(15)]
    calls += [("Randomize", c) for c in ("ui1:07", "bool:ffff", "bool:0000", "i8:0000000200000001", "date:40e5b2a666666666",
                                         "null", "empty", "error:000007d7", "bstr:", "bstr:0031002e0035", "bstr:0061")]
    return [(f"randomize-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


PROBE_CELLS = ["empty", "null", "i2:0000", "i2:8000", "i2:ffff", "i4:80000000", "i4:7fffffff",
               "i8:8000000000000000", "i8:7fffffffffffffff", "ui1:ff",
               "bool:ffff", "bool:0000", "error:000007d7", "r4:ff7fffff", "r4:80000000", "r4:00000001",
               "r4:7fc00000", "r8:8000000000000000", "r8:7fefffffffffffff", "r8:0000000000000001",
               "r8:7ff8000000000000", "r8:7ff0000000000000", "cy:8000000000000000", "cy:00000000000186a0",
               "date:c0f2d5a000000000", "bstr:", "bstr:0041d83dde00ffff"]


def logic_edges():
    """The inventory's later additions (dc-759hh.1): Not And Or Xor Eqv Imp over subtype pairs
    (the result's type, operand rounding to Long, Null's rules, text operands), CLngPtr over ties
    and the LongLong edges, and IsArray IsEmpty IsError IsNull IsObject IsMissing of every cell."""
    operands = ["empty", "null", "bool:0000", "bool:ffff", "i2:0000", "i2:ffff", "i2:7fff", "i4:80000000",
                i8(2 ** 32), "ui1:0f", r8(2.5), r8(-1.5), r8(2147483647.5), r4(1.5), cy(25000), date(2.5),
                bstr("3"), bstr("True"), bstr("x"), "error:000007d7"]
    calls = [(op, a + " " + b) for op in ("And", "Or", "Xor", "Eqv", "Imp") for a in operands for b in operands]
    nots = operands + ["ui1:00", "ui1:ff", "i2:8000", "i4:7fffffff", i8(-1), r8(0.5), r8(-0.5), r8(32767.5),
                       r8(-2147483648.5), r8(2147483648.0), r8(1e10), r4(2.5), cy(15000), cy(-5000),
                       bstr("2.5"), bstr("&HFFFF"), bstr("False"), bstr("")]
    calls += [("Not", c) for c in nots]
    calls += [("CLngPtr", r8(k + 0.5)) for k in range(-5, 6)]
    calls += [("CLngPtr", c) for c in (r8w(0x43E0000000000000), r8w(0x43DFFFFFFFFFFFFF), r8w(0xC3E0000000000000),
                                       r8w(0xC3E0000000000001), r8(2147483648.0), r8(-2147483649.0),
                                       cy(-(2 ** 63)), cy(25), i8(2 ** 63 - 1), bstr("2.5"), bstr("&H80000000"),
                                       "bool:ffff", "empty", "null", "error:000007d7")]
    cells = PROBE_CELLS + ["error:80020004", "error:000001c0", "error:00000000"]
    for fn in ("IsArray", "IsEmpty", "IsError", "IsNull", "IsObject", "IsMissing"):
        calls += [(fn, c) for c in cells]
    return [(f"logic-edges.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def typed_values():
    """Operand values per typed variable kind (typed_shape)."""
    return {
    "S": [bstr(t) for t in ("-0", "2.5", " 3 ", "&HFFFF", "1d2", "x", "", "2147483648", "0.1", "True")],
    "D": [r8(x) for x in (0.0, -0.0, 1.5, 2.5, -2.5, 0.1, 1e300, 32767.5)],
    "L": [i4(n) for n in (0, 1, -1, 3, 2147483647, -2147483648)],
    "I": [i2(n) for n in (0, 1, -1, 3, 32767, -32768)],
    "C": [cy(u) for u in (0, 15000, -25000, 1, 9223372036854775807)],
    "Y": ["ui1:00", "ui1:01", "ui1:03", "ui1:ff"],
    "F": [r4(x) for x in (0.0, 1.5, 2.5, 0.1, 3.4e38)],
    "T": [date(x) for x in (0.0, 1.5, -0.5, 36526.75)],
    "B": ["bool:0000", "bool:ffff"],
    }


TYPED_OPS = ["+", "-", "*", "/", "\\", "Mod", "^", "&", "=", "<"]
TYPED_LOGIC = ["And", "Or", "Xor", "Eqv", "Imp"]
# Arithmetic Let back into the first typed variable ("+=:LL" is l1 = l1 + l2).
TYPED_BACK = ["+", "-", "*", "\\", "Mod"]


def typed_shape():
    """Operators on typed variables (dc-759hh.4): String with each numeric type in both orders and
    each type with itself; both operands are Let into typed variables first (AtlasProbe.ApplyTyped)."""
    pairs = [("S", t) for t in "DLICYFTB"] + [(t, "S") for t in "DLICYFTB"] + [(t, t) for t in "SDLICYFTB"]
    calls, values = [], typed_values()

    def operands(x, y):
        # Against a String, three values of the other type; a type with itself, every pair (five
        # Strings).
        xs = values[x][:3] if y == "S" and x != "S" else values[x][:5] if x == y == "S" else values[x]
        ys = values[y][:3] if x == "S" and y != "S" else values[y][:5] if x == y == "S" else values[y]
        return [a + " " + b for a in xs for b in ys]

    for x, y in pairs:
        calls += [(f"{op}:{x}{y}", args) for op in TYPED_OPS for args in operands(x, y)]
    # One-argument functions and unary operators of a typed variable (AtlasProbe.ApplyTypedFn).
    unary = {
        "D": [r8w(w) for w in SPECIAL] + [r8(x) for x in (0.5, 1.5, 2.5, -0.5, -2.5, 0.1, 1e15 + 0.3, 123456789012345.6,
                                                         1e-5, 32767.5, 2147483647.5, 1e300)],
        "F": [r4(x) for x in (0.0, -0.0, 0.5, 2.5, -2.5, 0.1, 1e7, 16777217.0, 3.4e38, 1e-45)],
        "C": [cy(u) for u in (0, 5000, 15000, 25000, -25000, 1, 2 ** 63 - 1, -(2 ** 63))],
        "T": [date(x) for x in (0.0, -0.5, -1.5, 0.5, 36526.75, 2958465.99999, 1.0 / 86400, -657434.0)],
        "L": [i4(n) for n in (0, -1, 2147483647, -2147483648, 255)],
        "I": [i2(n) for n in (0, -1, 32767, -32768, 255)],
        "Y": ["ui1:00", "ui1:ff", "ui1:7f"],
        "B": ["bool:0000", "bool:ffff"],
        "S": [bstr(t) for t in ("", "-0", "2.5", "&HFFFF", "1d2", "x", " 3 ", "1e309", "\u00e9\U0001f600", "True")],
    }
    fns = {
        "D": ["CStr", "Str", "Format", "Len", "LenB", "Hex", "Oct", "Abs", "Int", "Fix", "Sgn", "Round", "CInt", "CLng",
              "CByte", "CCur", "CSng", "CBool", "CDate", "Sqr", "Exp", "Log", "Atn", "Sin", "Neg", "Not"],
        "F": ["CStr", "Str", "Format", "Len", "Abs", "Int", "Fix", "Round", "CDbl", "CInt", "Neg"],
        "C": ["CStr", "Str", "Format", "Len", "Abs", "Int", "Fix", "Round", "CDbl", "CLng", "Neg"],
        "T": ["CStr", "Format", "Len", "Int", "Fix", "CDbl", "Abs", "Neg"],
        "L": ["CStr", "Len", "Abs", "Hex", "Neg", "Not", "CDbl"],
        "I": ["CStr", "Len", "Abs", "Hex", "Neg", "Not", "CDbl"],
        "Y": ["CStr", "Len", "Hex", "Neg", "Not"],
        "B": ["CStr", "Len", "Neg", "Not", "CDbl"],
        "S": ["Len", "LenB", "CDbl", "Val", "Abs", "Int", "Neg", "Not"],
    }
    for t, names in fns.items():
        calls += [(f"{fn}:{t}", v) for fn in names for v in unary[t]]
    # Text functions of typed String and Long variables.
    texts = [bstr(t) for t in ("", "abc", "aXbXc", "ABC", "\u00e9\u00df", "a*c", "[", "\U0001f600x")]
    patterns = [bstr(t) for t in ("", "a*", "*X*", "[a-c]*", "?b?", "*", "[", "\U0001f600?", "X", "b")]
    for fn in ("Like:SS", "InStr:SS", "InStrRev:SS", "StrComp:SS"):
        calls += [(fn, a + " " + b) for a in texts for b in patterns]
    counts = [i4(n) for n in (0, 1, 3, -1, 2147483647)]
    for fn in ("Left:SL", "Right:SL", "Mid:SL", "LeftB:SL"):
        calls += [(fn, a + " " + b) for a in texts for b in counts]
    calls += [("String:LS", i4(n) + " " + b) for n in (0, 1, 3, -1) for b in texts]
    # Logical operators on typed variables, then arithmetic Let back into the first typed variable
    # (the compiled code's typed destinations: overflow and rounding of the stored result).
    for x, y in pairs:
        calls += [(f"{op}:{x}{y}", args) for op in TYPED_LOGIC for args in operands(x, y)]
    for x, y in pairs:
        calls += [(f"{op}=:{x}{y}", args) for op in TYPED_BACK for args in operands(x, y)]
    # A typed variable as a condition (`If x Then`; Infinity and NaN cannot be Let into a Double
    # on VM3, dc-759hh.3), and CBool of a String variable beside it.
    def finite(cell):
        return not (cell.startswith("r8:") and int(cell[3:], 16) & 0x7FF0000000000000 == 0x7FF0000000000000)

    for t in "SDFCTLIYB":
        calls += [(f"If:{t}", v) for v in unary[t] if finite(v)]
    calls += [("CBool:S", v) for v in unary["S"]]
    return [(f"typed-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def probe_cells():
    """CVar of every cell kind: Excel's answers must repeat the arguments (the probe's own check)."""
    rows = [(f"probe-cells.{i + 1}", "CVar", c) for i, c in enumerate(PROBE_CELLS)]
    rows.append((f"probe-cells.{len(rows) + 1}", "Sin", "r8:4415af1d78b58c40"))
    return rows


# ---- conversion and Format (dc-759hh.4) -----------------------------------------------------

def bstr(text):
    """A String cell: UTF-16 units of `text`."""
    units = text.encode("utf-16-le", "surrogatepass")
    return "bstr:" + "".join("%04x" % (units[k] | units[k + 1] << 8) for k in range(0, len(units), 2))


def r4(x):
    return "r4:%08x" % struct.unpack("<I", struct.pack("<f", x))[0]


def date(x):
    return "date:%016x" % bits(x)


def next_up(x):
    return struct.unpack("<d", struct.pack("<Q", bits(x) + 1))[0]


def tie_doubles():
    """Doubles whose decimal expansion sits on or next to a rounding tie at the 15th significant
    digit (CStr, Str and Format keep 15): exact binary ties (n + 0.5 with 15 integer digits), and
    16-digit decimal ties stored just above or below, so exact and 17-digit intermediate rounding
    give different digits."""
    from decimal import Decimal
    xs = [100000000000000.5, 100000000000001.5, 999999999999999.5, 123456789012345.5,
          123456789012344.5, 1000000000000000.5, 450359962737049.5, 562949953421311.5]
    for text in ("0.1234567890123455", "0.1234567890123465", "1.000000000000005", "1.000000000000015",
                 "2.675000000000005", "9.999999999999995", "0.9999999999999995", "1234567.890123455",
                 "1.234567890123455E-10", "1.234567890123455E+20", "5.000000000000005", "0.3000000000000005"):
        x = float(text)
        xs += [x, next_up(x), -next_up(-x)]
    # Doubles whose 17-digit rounding lands on a 15-digit tie that the exact value does not.
    k, found = 1, 0
    while found < 24 and k < 200000:
        x = 1.0 + k * 1.1102230246251565e-16 * 7919
        exact = Decimal(x)
        seventeen = Decimal("%.16e" % x)
        q = lambda d: d.scaleb(-d.adjusted()).quantize(Decimal("1e-14"))
        if q(exact) != q(seventeen) or str(seventeen.scaleb(-seventeen.adjusted()))[16:18] == "50":
            xs.append(x)
            found += 1
        k += 1
    return xs


NUMBER_TEXTS = [
    "0", "-0", "1", "+1", " 1 ", "\t1", "1\t", "\n1", "1\n", " 1", "1 ", "　1", "１２",
    "12abc", "abc", "", " ", "1.5", ".5", "5.", "-.5", "1e3", "1E3", "1e+3", "1e-3", "1d3", "1D-3",
    "1e", "1e+", "e3", "1.2.3", "1,000", "1,000.5", "1,00", ",5", "1 000", "(5)", "5-", "-5-", "--5",
    "+-5", "- 5", "$5", "R5", "5%", "&H10", "&h10", "&HFFFF", "&H7FFF", "&H8000", "&HFFFFFFFF",
    "&H7FFFFFFF", "&H80000000", "&H100000000", "&HFFFFFFFFFFFFFFFF", "&O777", "&O17777777777",
    "&O37777777777", "&O", "&H", "&HG", "&B101", "0x10", "1_000", "True", "False", "true", "#TRUE#",
    "Yes", "1e308", "1e309", "-1e309", "1e-324", "1e-400", "2.2250738585072011e-308",
    "4.9406564584124654e-324", "2.4703282292062327e-324", "2.4703282292062328e-324",
    "1.7976931348623157e308", "1.7976931348623158e308", "1.7976931348623159e308",
    "9007199254740993", "9007199254740993.0000001", "9007199254740995", "9007199254740992.5",
    "0.1", "0.30000000000000004", "123456789012345678901234567890", "0.000000000000000000001",
    "1." + "0" * 30 + "1", "3.14159265358979323846264338327950288", "32767.5", "32768", "-32768.5",
    "2147483647.5", "2147483648", "255.5", "256", "-0.5", "0.5", "1.5", "2.5", "922337203685477.5807",
    "922337203685477.58075", "-922337203685477.5808", "922337203685477.5808", "0.00005", "0.00015",
    "1/2", "2020/01/02", "1:30", "12:00 PM", "Infinity", "NaN", "1.#INF", "-1.#IND",
]

DATE_TEXTS = [
    "2020/01/02", "2020-01-02", "01/02/2020", "13/02/2020", "02/13/2020", "1/2/3", "1/2", "2/30/2020",
    "2020/02/30", "Jan 2, 2020", "2 January 2020", "January 2020", "2020 Jan 2", "Sept 1, 2020",
    "1:30", "1:30:45", "13:30", "25:00", "1:30 PM", "1:30 pm", "1:30 a", "12:00 AM", "12:00 PM",
    "0:00", "2020/01/02 13:30", "1 2 3", "99/12/31", "29/12/31", "30/12/31", "100/1/1", "9999/12/31",
    "10000/1/1", "1899/12/30", "1/1/100", "1/1/99", "31/12/1899", "Monday", "#1/2/2020#", "1.2.2020",
    "2020.01.02", "12", "12:", ":30", "1:60", "1:30:60", "23:59:59.5", "noon",
]

DOUBLES_TO_TEXT = [0.0, -0.0, 1.0, -1.0, 0.5, 0.1, 0.1 + 0.2, 1 / 3, 2 / 3, 10 / 3, 100.0, 123.456,
                   -123.456, 1e14, 1e15 - 1, 1e15, 1e15 + 1, 1e16, 1.5e15, 2.0 ** 53, 2.0 ** 53 + 2, 1e21,
                   1e22, 1e100, 1.7976931348623157e308, 1e-4, 1e-5, 1.5e-5, 9.9999999999999e-5, 1e-6,
                   1e-300, 5e-324, 2.2250738585072014e-308, 4.4501477170144023e-308, 255.5, 32767.5,
                   2147483647.5, -2147483648.0, 9.5, 1.05, 2.675, 1e-10, 1.23456789012345e-7, 0.000123456789012345678,
                   12345678901234567890.0, 999999999999999.4, 0.999999999999999, 0.9999999999999999]


def conv_edges():
    """Conversion and Format canaries (dc-759hh.4): numbers to text (CStr, Str, Format), text to
    numbers and dates (CDbl, Val, CCur, CSng, CLng, CInt, CBool, CDate, IsNumeric, IsDate),
    named formats, FormatNumber/Currency/Percent/DateTime, comparisons, & and the small helpers."""
    calls = []
    to_text = ["CStr", "Str", "Format"]
    for fn in to_text:
        calls += [(fn, r8w(w)) for w in SPECIAL]
        calls += [(fn, r8(x)) for x in DOUBLES_TO_TEXT]
        calls += [(fn, r8(x)) for x in tie_doubles()]
        calls += [(fn, r4(x)) for x in (0.1, 1 / 3, 16777217.0, 1234566.5, 1234567.5, 1e-45, 3.4e38, 1e7, 9999999.0,
                                         99999995.0, 0.00001, 1.5e-5, -0.0)]
        calls += [(fn, c) for c in ("r4:7f800000", "r4:7fc00000", "r4:00000001")]
        calls += [(fn, cy(u)) for u in (0, 1, -15, 10000, 123456789, 2 ** 63 - 1, -(2 ** 63), 5, 50000)]
        calls += [(fn, date(x)) for x in (0.0, 0.5, 1.0, -1.0, -0.5, -1.5, 36526.5, 2958465.0, 2958465.99999,
                                          -657434.0, 1.0 / 86400, 0.5 / 86400, 1.5 / 86400, 43831.999994212963,
                                          43831.99999999, 60.0, 61.0, 2.0 / 3)]
        calls += [(fn, c) for c in ("empty", "null", "bool:ffff", "bool:0000", "i2:8000", "i4:7fffffff",
                                    "ui1:ff", "error:0000000d", "i8:8000000000000000", "i8:7fffffffffffffff",
                                    bstr("abc"), bstr(""), bstr("1.50"))]
    from_text = ["CDbl", "Val", "CCur", "CSng", "CLng", "CInt", "CByte", "CBool", "CDate", "IsNumeric", "IsDate"]
    for fn in from_text:
        calls += [(fn, bstr(s)) for s in NUMBER_TEXTS]
    for fn in ("CDate", "IsDate", "CDbl"):
        calls += [(fn, bstr(s)) for s in DATE_TEXTS]
    numbers = [r8(x) for x in (0.0, -0.0, 1.0, -1.0, 0.5, 1234.5678, -1234.5678, 0.005, 0.015, 0.025, 2.5, 1e15,
                               1e-5, 123456789.987654, 36526.75, -0.4, 0.6, 1e300, 5e-324)]
    numbers += ["empty", "null", "bool:ffff", "bool:0000", "i2:8000", cy(123456789), cy(-5), date(36526.75),
                bstr("1234.5"), bstr("abc"), bstr("2020/01/02"), "r8:7ff0000000000000", "r8:7ff8000000000000"]
    names = ["General Number", "Currency", "Fixed", "Standard", "Percent", "Scientific", "Yes/No", "True/False",
             "On/Off", "General Date", "Long Date", "Medium Date", "Short Date", "Long Time", "Medium Time",
             "Short Time", "general number", "CURRENCY", " Fixed", "Standard ", "c", "ttttt", "ddddd", "dddddd"]
    calls += [("Format", v + " " + bstr(m)) for m in names for v in numbers]
    for fn in ("FormatNumber", "FormatCurrency", "FormatPercent"):
        calls += [(fn, v) for v in numbers]
        for d in (-1, 0, 1, 2, 3, 6, 15, 20, 255, 256, -2):
            calls += [(fn, v + " " + i4(d)) for v in (r8(1234.5678), r8(-0.125), r8(0.005), r8(0.015), r8(2.5),
                                                      r8(0.0), cy(15), bstr("0.5"))]
        for lead in (-2, -1, 0):
            for paren in (-2, -1, 0):
                for group in (-2, -1, 0):
                    calls += [(fn, v + " " + i4(2) + " " + i4(lead) + " " + i4(paren) + " " + i4(group))
                              for v in (r8(-0.5), r8(-1234567.891), r8(0.25))]
        calls += [(fn, r8(1.0) + " " + i4(2) + " " + i4(t) + " " + i4(t) + " " + i4(t)) for t in (1, -3, 2)]
    for named_format in range(-1, 6):
        calls += [("FormatDateTime", v + " " + i4(named_format)) for v in (
            date(0.0), date(0.5), date(1.0), date(36526.75), date(-1.25), date(2958465.99999), r8(36526.75),
            bstr("2020/01/02 13:30"), "empty", "null")]
    calls += [("FormatDateTime", v) for v in (date(36526.75), date(0.0), r8(1.5), bstr("13:30"), bstr("abc"))]
    # Comparisons and &: the mixed-subtype rules (numeric text against numbers, Empty, Null, signed zero).
    pairs = [(r8(1.0), bstr("1")), (bstr("10"), r8(9.0)), (bstr("10"), bstr("9")), (bstr("abc"), r8(1.0)),
             (r8(0.0), r8(-0.0)), ("empty", bstr("")), ("empty", r8(0.0)), ("empty", "null"), ("null", "null"),
             (bstr("a"), bstr("A")), (bstr("a"), bstr("b")), (bstr(""), bstr("\u0000")), (date(1.0), r8(1.0)),
             (cy(1), r8(0.0001)), (r4(0.1), r8(0.1)), ("bool:ffff", r8(-1.0)), ("bool:ffff", bstr("True")),
             ("bool:ffff", bstr("-1")), (bstr(" 1"), r8(1.0)), (bstr("1e1"), "i2:000a"), (bstr("&H10"), "i2:0010"),
             ("i8:7fffffffffffffff", r8(9.2233720368547758e18)), (r8(9.2233720368547758e18), "i8:7fffffffffffffff"),
             (bstr("2020/01/02"), date(43832.0)), (r8(float("nan")), r8(float("nan"))), ("error:0000000d", "i4:0000000d"),
             (bstr("é"), bstr("é")), (bstr("Ａ"), bstr("A")), (bstr("1,5"), r8(15.0)), (bstr("1.5"), r8(1.5))]
    for op in ("=", "<>", "<", ">", "<=", ">="):
        calls += [(op, a + " " + b) for a, b in pairs]
    calls += [("&", a + " " + b) for a, b in pairs]
    calls += [("&", c + " " + bstr("|")) for c in (r8(0.1), r8(1e15), r4(0.1), cy(15), date(36526.75), "bool:0000",
                                                   "error:0000000d", "i8:7fffffffffffffff", r8(-0.0))]
    for fn in ("IsNumeric", "IsDate", "VarType", "TypeName", "CVErr", "CVDate", "Str$", "QBColor"):
        calls += [(fn, c) for c in PROBE_CELLS]
    calls += [("CVErr", c) for c in (r8(5.5), r8(6.5), "i4:0000ffff", "i4:00010000", "i4:ffffffff", bstr("7"))]
    calls += [("QBColor", r8(x)) for x in (0.5, 1.5, 15.4, 15.5, -0.5, 16.0)]
    calls += [("RGB", " ".join(r8(x) for x in t)) for t in ((255, 255, 255), (256, 0, 0), (-1, 0, 0), (0.5, 1.5, 2.5),
                                                              (255.5, 0, 0), (1e10, 0, 0), (-0.5, 0, 0), (-1e10, 0, 0))]
    calls += [("Partition", " ".join(r8(x) for x in t)) for t in (
        (5, 0, 100, 10), (-5, -100, 100, 10), (100, 0, 100, 10), (101, 0, 100, 10), (-1, 0, 100, 10), (2.5, 0, 10, 1),
        (3.5, 0, 10, 1), (5, 0.5, 9.5, 2.5), (5, 0, 9, 20), (0, 0, 0, 1), (5, 10, 0, 1), (5, 0, 10, 0), (5, -1, 10, 1),
        (99999, 0, 99999, 1000), (2147483647, 0, 2147483647, 1))]
    calls += [("IIf", c + " " + bstr("T") + " " + bstr("F")) for c in (
        r8(0.0), r8(-0.0), r8(float("nan")), r8(0.4), bstr("True"), bstr("0"), bstr("x"), "null", "empty", cy(1))]
    calls += [("Choose", r8(x) + " " + bstr("A") + " " + bstr("B")) for x in (1.0, 1.5, 2.5, 0.5, 2.6, -0.5, 3.0, 0.4999)]
    # Error's message table: every number up to 1100, then the edges of its argument.
    calls += [("Error", i4(n)) for n in range(0, 1101)]
    calls += [("Error", c) for c in (i4(-1), i4(-2147483648), i4(2147483647), i4(31001), i4(31004), i4(32767),
                                     i4(32768), i4(65535), i4(65536), r8(5.5), r8(6.5), r8(-0.5), bstr("9"),
                                     bstr("x"), "bool:ffff", "empty", "null", "error:0000000d", cy(130000))]
    calls += [("Error$", c) for c in (i4(5), i4(0), i4(65536), "null", "empty")]
    calls += [("Switch", " ".join(t)) for t in (
        ("bool:0000", bstr("A"), "bool:ffff", bstr("B")), ("bool:0000", bstr("A"), "bool:0000", bstr("B")),
        ("null", bstr("A"), "bool:ffff", bstr("B")), (r8(0.4), bstr("A"), "bool:ffff", bstr("B")),
        (bstr("True"), bstr("A"), "bool:ffff", bstr("B")), (bstr("x"), bstr("A"), "bool:ffff", bstr("B")),
        ("empty", bstr("A"), "null", bstr("B")), ("error:0000000d", bstr("A"), "bool:ffff", bstr("B")),
        (r8(float("nan")), bstr("A"), "bool:0000", bstr("B")), ("bool:ffff", "null", "bool:ffff", bstr("B")))]
    # Implicit String <-> number coercion in the arithmetic operators.
    text_pairs = [(bstr("1"), "i2:0002"), (bstr("1"), bstr("2")), (bstr("1.5"), "i2:0001"), (bstr("1,5"), "i2:0001"),
                  (bstr("&H10"), "i2:0001"), (bstr(" 1 "), "i2:0001"), (bstr("1e3"), "i2:0001"), (bstr("1d2"), "i2:0001"),
                  (bstr("x"), "i2:0001"), (bstr(""), "i2:0001"), (bstr("True"), "i2:0001"), ("bool:ffff", bstr("1")),
                  (date(1.5), bstr("1")), (cy(1), bstr("0.00005")), ("null", bstr("1")), ("empty", bstr("1")),
                  (bstr("32767"), "i2:0001"), (bstr("2147483647"), "i4:00000001"), (bstr("-0"), r8(0.0)),
                  (bstr("1E400"), "i2:0001"), (bstr("$1"), "i2:0001"), (bstr("(1)"), "i2:0001")]
    for op in ("+", "-", "*", "/", "\\", "Mod", "^"):
        calls += [(op, a + " " + b) for a, b in text_pairs]
    # Let to a typed variable ("t = a(1)"): the implicit coercion, over the number texts, ties
    # and every other subtype.
    let_values = [bstr(s) for s in NUMBER_TEXTS]
    let_values += [r8(x) for x in (0.5, 1.5, 2.5, -0.5, -1.5, 254.5, 255.5, 32767.5, -32768.5, 2147483647.5,
                                   -2147483648.5, 1e15 + 0.5, 0.1, 1 / 3, 3.4028235677973366e38, 1e-46, -0.0, 1e300)]
    let_values += ["empty", "null", "bool:ffff", "bool:0000", "i2:8000", "i4:7fffffff", "ui1:ff", "error:0000000d",
                   "i8:7fffffffffffffff", r4(2.5), cy(25000), cy(-5), date(36526.75), date(-0.5),
                   bstr("2020/01/02"), bstr("13:30"), bstr("True")]
    for fn in ("LetByte", "LetInteger", "LetLong", "LetLongLong", "LetSingle", "LetDouble", "LetCurrency",
               "LetDate", "LetBoolean", "LetString"):
        calls += [(fn, v) for v in let_values]
    return [(f"conv-edges.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def conv_text_edges():
    """Questions behind conv-edges' open rows (dc-759hh.4): &H and &O text of every width into
    every numeric target (Excel reads "&H100000000" as 0 into an Integer and Byte, 6 into a Long,
    and "&HFFFFFFFFFFFFFFFF" as -1 into a Double but 13 into a Single); decimal text on and beside
    the ties between neighbouring Doubles at 16 to 40 significant digits (Excel reads
    "2.4703282292062328e-324" as 0 and CDbl("9007199254740993.0000001") as 9007199254740992, Val
    as ...994); the one-letter time designators; NaN, infinities and the Date range edges from a
    Variant into a Date."""
    from decimal import Decimal, getcontext
    getcontext().prec = 1200
    calls = []
    radix = []
    for n in range(1, 18):
        radix += ["&H" + "F" * n, "&H1" + "0" * (n - 1)]
    for n in range(1, 17):
        radix += ["&H7" + "F" * (n - 1), "&H8" + "0" * (n - 1)]
    radix += ["&H" + "0" * k + "1" for k in (15, 16, 19)]
    radix += ["&H100000001", "&HFFFFFFFF00000000", "&H00000000FFFFFFFF", "&H0000FFFFFFFFFFFF", "&H00000000FFFF",
              "&HFFFFFFFF0", "-&H1", "-&HFFFF", "-&H100000000", "&h7fffffffffffffff"]
    for n in range(1, 24):
        radix += ["&O" + "7" * n, "&O1" + "0" * (n - 1)]
    radix += ["&O37777777777", "&O40000000000", "&O1777777777777777777777", "&O2000000000000000000000",
              "&O777777777777777777777", "&O177777", "&O100000", "&O77777"]
    radix = list(dict.fromkeys(radix))
    targets = ["CByte", "CInt", "CLng", "CLngLng", "CSng", "CDbl", "CCur", "CDate", "CBool", "Val", "IsNumeric",
               "LetByte", "LetInteger", "LetLong", "LetLongLong", "LetSingle", "LetDouble", "LetCurrency", "LetDate",
               "LetBoolean"]
    for fn in targets:
        calls += [(fn, bstr(s)) for s in radix]
    calls += [("+", bstr(s) + " i2:0001") for s in radix]

    def sig(d, n, up):
        """`d` (a positive Decimal) to `n` significant digits, cut toward zero or away."""
        e = d.adjusted()
        q = Decimal(1).scaleb(e - n + 1)
        r = d.quantize(q, rounding="ROUND_UP" if up else "ROUND_DOWN")
        return format(r, "E").replace("E+", "E")

    bases = [1.0, 0.1, 1 / 3, 2.0 / 3, 123456.789, 9007199254740992.0, 1e15, 1e16, 1e17, 1e22, 1e23,
             9.2233720368547758e18, 1.7976931348623157e308, 8.98846567431158e307, 1e300, 1e-300,
             2.2250738585072014e-308, 2.2250738585072009e-308, 1e-310, 5e-324, 1e-323, 4.4501477170144028e-308,
             0.5, 2.5, 922337203685477.5, 3.4028234663852886e38, 1.1754943508222875e-38, 0.0001, 65535.0,
             2147483647.0, 4294967296.0, 1e-5, 6.02214076e23, 299792458.0, 1.4142135623730951]
    texts = []
    for x in bases:
        lo = Decimal(x)
        up = next_up(x)
        # Past the largest Double, the tie is half an ulp above it (the overflow threshold).
        hi = Decimal(up) if math.isfinite(up) else lo + (lo - Decimal(struct.unpack("<d", struct.pack("<Q", bits(x) - 1))[0]))
        mid = (lo + hi) / 2
        for n in (16, 17, 18, 19, 20, 21, 25, 30, 40):
            texts += [sig(mid, n, False), sig(mid, n, True)]
        exact = format(mid.normalize(), "E").replace("E+", "E")
        if len(exact) <= 60:
            texts.append(exact)
    texts += ["0." + "0" * 30 + "1", "0" * 25 + "1", "1" + "0" * 30 + "1", "1." + "0" * 40 + "1",
              "123456789012345678901234567890E-10", "9007199254740993", "9007199254740993" + "0" * 10 + "1E-10",
              "4.9406564584124654E-324", "2.4703282292062327E-324", "2.4703282292062328E-324",
              "2.47032822920623272E-324", "2.470328229206232720882E-324", "1.7976931348623158E308",
              "1.79769313486231580793728971405E308", "1.7976931348623157999E308"]
    texts = list(dict.fromkeys(texts))
    for fn in ("CDbl", "Val", "LetDouble", "CSng", "CCur", "CDate"):
        calls += [(fn, bstr(s)) for s in texts]
    times = ["1:30 a", "1:30 p", "1:30a", "1:30p", "1:30 A", "1:30 P", "13:30 a", "13:30 p", "0:30 a", "0:30 p",
             "12:30 a", "12:30 p", "1 a", "1 p", "1:30:15 a", "1:30:15 p", "2020/01/02 1:30 a", "2020/01/02 1:30 p",
             "2020/01/02 1 p", "1:30 am", "1:30 x", "a", "p", "1:30 a.m.", "1:30 aa", "1:30 ap", "1:30 pa",
             "1:30  a", "1.30 p", "1:30 a 2020/01/02", "Jan 5 1:30 p", "5 a", "25 a", "1:30 m"]
    for fn in ("CDate", "CVDate", "IsDate", "TimeValue", "DateValue", "LetDate"):
        calls += [(fn, bstr(s)) for s in times]
    variants = ["r8:7ff8000000000000", "r8:fff8000000000000", "r8:7ff0000000000000", "r8:fff0000000000000",
                "r4:7fc00000", "r4:7f800000", r8(-657434.5), r8(-657434.99999999), r8(-657435.0),
                r8(2958465.99999999), r8(2958466.0), r8(2958466.0 - 2 ** -20), cy(2 ** 63 - 1), cy(-(2 ** 63)),
                "i8:7fffffffffffffff", "i4:7fffffff", r4(3.4e38), "bool:ffff", bstr("1E300")]
    for fn in ("CDate", "CVDate", "LetDate", "IsDate"):
        calls += [(fn, v) for v in variants]
    return [(f"conv-text-edges.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def numtext_shape():
    """Questions conv-text-edges left open (dc-759hh.4). Number text at the ties of tiny Doubles:
    Excel reads CDbl("4.4501477170144033E-308"), "7.4109846876186982E-324" and
    "2.4703282292062328E-324" below the nearest Double, but the ties at 2^-1022 and 1e-310 as
    the nearest. Number text 2^-54 to 2^-104 either side of a tie, over the exponent range (Excel's
    Val reads a tie 2^-85 low at 2^1023 and 2^-81 high at 1e-300), and Val at 26 to 45 digits (some
    digits past the thirtieth decide nothing). Dotted date text:
    CDate of "1." + "0" * 30 + "1" is the time 1:01, with forty zeros the number 1. And a time before
    the date ("1:30 a 2020/01/02" is 2 January 2020 1:30)."""
    from decimal import Decimal, getcontext
    getcontext().prec = 1400

    def sig(d, n, up):
        q = Decimal(1).scaleb(d.adjusted() - n + 1)
        return format(d.quantize(q, rounding="ROUND_UP" if up else "ROUND_DOWN"), "E").replace("E+", "E")

    def tie(mantissa, exponent):
        """The tie above `mantissa * 2^exponent`."""
        return (Decimal(mantissa) + Decimal("0.5")) * Decimal(2) ** exponent

    calls = []
    ties = [tie(n, -1074) for n in (0, 1, 2, 3, 4, 5, 6, 7, 8, 15, 16, 31, 32, 255, 256, 2 ** 20, 2 ** 31, 2 ** 32,
                                    2 ** 40, 2 ** 44, 2 ** 51, 2 ** 52 - 1)]
    for exponent in (-1074, -1073, -1072, -1071, -1070, -1060, -1040, -1000, -900):
        ties += [tie(m, exponent) for m in (2 ** 52, 2 ** 52 + 1, 2 ** 53 - 1)]
    tiny = []
    for x in ties:
        for n in (17, 18, 20, 25):
            tiny += [sig(x, n, False), sig(x, n, True)]
        for k in (50, 52, 53, 54, 55, 56, 57, 58, 60):
            step = Decimal(2) ** -k
            tiny += [sig(x * (1 - step), 20, False), sig(x * (1 + step), 20, False)]
    for fn in ("CDbl", "Val"):
        calls += [(fn, bstr(t)) for t in dict.fromkeys(tiny)]
    near, digits = [], []
    for mantissa in (2 ** 52, 6004799503160661, 6369051672525773):
        for exponent in (-1040, -800, -400, -200, -120, -80, -60, -52, -40, -20, 0, 20, 60, 120, 400, 800, 970):
            x = tie(mantissa, exponent)
            for k in range(54, 106, 2):
                step = Decimal(2) ** -k
                near += [(k, x * (1 - step)), (k, x * (1 + step))]
            if exponent in (-52, 20):
                for n in range(26, 46):
                    digits += [sig(x, n, False), sig(x, n, True)]
    calls += [("CDbl", bstr(sig(x, 20, False))) for k, x in near if k <= 66]
    calls += [("Val", bstr(sig(x, 34, False))) for k, x in near if k >= 62]
    calls += [("Val", bstr(t)) for t in digits]
    dotted = []
    for k in range(26, 46):
        dotted += ["1." + "0" * k + "1", "0" * k + "1.5", "1:" + "0" * k + "1"]
    first = ["1:30 2020/01/02", "13:30 2020/01/02", "1:30 pm 2020/01/02", "1:30p 2020/01/02", "1 p 2020/01/02",
             "1.30 2020/01/02", "1.30 p 2020/01/02", "1:30:15 2 Jan 2020", "1:30 Jan 5", "1:30 5 Jan",
             "1:30  2020/01/02", "1:30 a  2020/01/02", "1:30 a, 2020/01/02", "1:30, 2020/01/02", "1:30 2020/01/02 2:30",
             "1:30 2020", "1:30 5", "1:30 Jan", "Jan 1:30 5", "5 1:30 Jan 2020", "2020/01/02  1:30", "1:30 1899/12/29"]
    for fn in ("CDate", "IsDate", "TimeValue", "DateValue"):
        calls += [(fn, bstr(t)) for t in dotted + first]
    return [(f"numtext-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(dict.fromkeys(calls))]


def numtie_shape():
    """Questions numtext-shape left open (dc-759hh.4): where Excel's tie point lies beside each of
    the tiniest Doubles (about 2^-1128 off, mostly above, below at 15.5 * 2^-1074), in steps of
    2^-1131; and Val of 34 digits 2^-72 to 2^-88 either side of a tie, at decimal exponents where
    numtext-shape's answers are 2^-76 to 2^-84 off. One `^` row (dc-q6brh.112) tells a fused from an
    unfused logarithm in Excel's pow."""
    from decimal import Decimal, localcontext
    calls = []
    with localcontext() as context:
        context.prec = 1400

        def sig(d, n):
            q = Decimal(1).scaleb(d.adjusted() - n + 1)
            return format(d.quantize(q, rounding="ROUND_DOWN"), "E").replace("E+", "E")

        for n in [*range(0, 48), *range(48, 320, 8)]:
            x = (Decimal(n) + Decimal("0.5")) * Decimal(2) ** -1074
            for k in (-16, -8, -6, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 16):
                text = sig(x + k * Decimal(2) ** -1131, 20)
                calls.append(("CDbl", bstr(text)))
                if n < 16:
                    calls.append(("Val", bstr(text)))
        for ten in (*range(-45, -18, 2), -15, 45, *range(50, 61, 2), *range(64, 140, 8)):
            for lead in ("1.1", "2.7", "4.3", "6.1", "8.9"):
                exponent = math.frexp(float(f"{lead}E{ten}"))[1] - 53
                mantissa = int(Decimal(f"{lead}E{ten}") / Decimal(2) ** exponent)
                x = (Decimal(mantissa) + Decimal("0.5")) * Decimal(2) ** exponent
                for k in range(72, 89, 2):
                    step = Decimal(2) ** -k
                    calls += [("Val", bstr(sig(x * (1 - step), 34))), ("Val", bstr(sig(x * (1 + step), 34)))]
    calls.append(("^", r8(159.02) + " " + r8(12.0)))
    return [(f"numtie-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(dict.fromkeys(calls))]


def week_shape():
    """Week numbers around each year end (dc-759hh.4): Format "ww" and DatePart "ww" for 24
    December to 8 January of 2009/10 to 2029/30, every first day of the week and first week of
    the year (Excel: Format(#2019-12-31#, "ww", vbTuesday, vbFirstFourDays) is 53, DatePart 1)."""
    calls = []
    epoch = datetime.date(1899, 12, 30)
    days = []
    for year in range(2009, 2030):
        start = datetime.date(year, 12, 24)
        days += [(start + datetime.timedelta(days=k) - epoch).days for k in range(16)]
    for serial in days:
        for fdw in range(1, 8):
            for fw in range(1, 4):
                calls.append(("Format", " ".join([date(float(serial)), bstr("ww"), i4(fdw), i4(fw)])))
                calls.append(("DatePart", " ".join([bstr("ww"), date(float(serial)), i4(fdw), i4(fw)])))
    return [(f"week-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


FORMAT_MASKS = ["0", "0.0", "0.00", "0.000", "#", "#.##", "#,##0", "#,##0.00", "0.00%", "0%", "0.00E+00",
                "0.000E-00", "##0.0E+0", "0.0e+0", "$#,##0.00;($#,##0.00)", "0;-0;\"zero\"", "0.00;;\"z\"",
                "#,##0,", "#,##0,,", "0.0000000000", "0." + "0" * 20, "#." + "#" * 20, "00000", "000.000",
                "\"x\"0", "0 \"m\"", "\\$0.00", "0.0#", "0.#0", "#,#", "#,##0.00 ;(#,##0.00)", "@", "@@@@@@",
                "!@@@@@@", ">", "<", "&&&&&", "@;\"empty\"", "0;0;0;\"null\"", "0.00_)"]


def format_shape():
    """Format over custom masks: decimal ties as stored Doubles at each digit count, exponent
    forms, sections, grouping, string masks (dc-759hh.4)."""
    calls = []
    values = [r8(k * 0.005) for k in range(1, 61)] + [r8(k + 0.5) for k in range(-5, 6)]
    values += [r8(x) for x in (0.0, -0.0, 1e15 + 0.5, 1e16, 1e20, 1.23456789012345e-12, 123456789.5, 0.125, 0.375,
                               2.675, 1.005, 1e-7, 9.999999, 99999.99999, 1e300, -1e300, 5e-324)]
    values += [cy(15), cy(25), cy(-25), r4(0.1), r4(2.5), "i2:7fff", "bool:ffff", bstr("12.345"), bstr("abc"),
               "empty", "null", date(1.5)]
    for m in FORMAT_MASKS:
        calls += [("Format", v + " " + bstr(m)) for v in values]
    for d in range(0, 23):
        mask = "0." + "0" * d if d else "0"
        calls += [("Format", r8(x) + " " + bstr(mask)) for x in (1 / 3, 2 / 3, 0.1, math.pi * 1e5, 1.5e-10)]
    # Date masks (dc-759hh.6 owns the date values; the mask grammar is Format's).
    date_masks = ["yyyy-mm-dd", "d/m/yy", "dddd, mmmm d, yyyy", "ddd mmm", "h:nn:ss", "hh:mm:ss AM/PM", "h:mm a/p",
                  "h:mm AMPM", "ttttt", "c", "q", "w", "ww", "y", "yy", "yyyy", "m", "mm", "mmm", "mmmm", "n", "s",
                  "h", "dd/mm/yyyy hh:nn", "\"day \"d", "[h]:mm", "mm:ss", "h:m", "Hh:Nn", "aaaa", "oooo", "ddddd",
                  "dddddd"]
    dates = [date(x) for x in (0.0, 0.5, 1.0, -1.0, -1.25, 36526.75, 43831.999994212963, 2958465.99999, 60.0, 61.0,
                                 0.999994212962963, 1.0 / 86400 * 0.5, 45000.123456)] + [r8(36526.75), bstr("13:30")]
    for m in date_masks:
        calls += [("Format", v + " " + bstr(m)) for v in dates]
    for fd in range(0, 8):
        for fw in range(0, 4):
            calls += [("Format", v + " " + bstr(m) + " " + i4(fd) + " " + i4(fw))
                      for v in (date(43831.0), date(43830.0), date(44196.0)) for m in ("ww", "w")]
    return [(f"format-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


# ---- text and Like (dc-759hh.5) ------------------------------------------------------------

TEXTS = ["", "a", "abc", "ABC", "aBc", " a b ", "\ta\t", "　a　", " a ", "a\u0000b",
         "é", "é", "É", "ß", "SS", "ss", "æ", "ae", "ı", "I", "İ", "i",
         "σςΣ", "ǅ", "Ａｂ", "аБ", "€", "ā", "😀",
         "\ud83d", "\ude00", "￿", "co-op", "coop", "it's", "its", "a1", "a10", "a2", "カタ",
         "かた", "ｶﾀ", "o'neil mc-donald", "hello\tworld\nnew", "x.y_z"]


def text_edges():
    """Text canaries (dc-759hh.5): lengths, slicing and argument rounding, searches and their compare
    modes, case and StrConv tables, character codes, trimming, Split/Filter/Join, Like, the Mid,
    LSet and RSet statements."""
    calls = []
    t = [bstr(x) for x in TEXTS]
    for fn in ("Len", "LenB"):
        calls += [(fn, c) for c in PROBE_CELLS + t[:8]]
    for fn in ("LCase", "UCase", "Trim", "LTrim", "RTrim", "StrReverse", "Asc", "AscW", "AscB"):
        calls += [(fn, c) for c in t]
        calls += [(fn, c) for c in ("null", "empty", r8(12.5), "bool:ffff", date(1.5), cy(15))]
    counts = [r8(x) for x in (0, 1, 2, 3, 10, -1, 1.5, 2.5, 0.5, -0.5, 2147483647, 2147483648.0)]
    counts += ["null", "empty", bstr("2"), bstr("x"), "bool:ffff", "i2:0001"]
    for fn in ("Left", "Right", "LeftB", "RightB", "Left$"):
        calls += [(fn, bstr("abcdef") + " " + n) for n in counts]
        calls += [(fn, c + " " + r8(2)) for c in ("null", "empty", r8(12345.678), date(1.5), "bool:0000",
                                                    bstr("😀x"))]
    starts = [r8(x) for x in (1, 2, 6, 7, 100, 0, -1, 1.5, 2.5, 0.5)] + ["null", bstr("3")]
    calls += [("Mid", bstr("abcdef") + " " + st) for st in starts]
    for fn in ("Mid", "Mid$", "MidB"):
        calls += [(fn, bstr("abcdef") + " " + st + " " + n) for st in starts[:6] + [starts[7], starts[8]]
                  for n in (r8(0), r8(2), r8(10), r8(-1), r8(1.5), "null")]
    calls += [("Mid", c + " " + r8(2) + " " + r8(2)) for c in ("null", "empty", r8(12345.678), "bool:ffff")]
    hay = ["abcabc", "ABCabc", "", "aßb", "Straße", "æon", "co-op", "😀😀"]
    needles = ["", "b", "B", "bc", "abcd", "ss", "SS", "ae", "Æ", "coop", "-", "\ude00", "x"]
    for h in hay:
        for nd in needles:
            calls += [("InStr", bstr(h) + " " + bstr(nd)), ("InStrRev", bstr(h) + " " + bstr(nd))]
            calls += [("InStr", r8(1) + " " + bstr(h) + " " + bstr(nd) + " " + i4(1)),
                      ("InStrRev", bstr(h) + " " + bstr(nd) + " " + r8(-1) + " " + i4(1)),
                      ("InStrText", bstr(h) + " " + bstr(nd))]
    for st in (r8(x) for x in (0, 1, 3, 6, 7, 8, 100, -1, 1.5, 2.5)):
        calls += [("InStr", st + " " + bstr("abcabc") + " " + bstr(nd)) for nd in ("", "c", "abc")]
        calls += [("InStrRev", bstr("abcabc") + " " + bstr(nd) + " " + st) for nd in ("", "c", "abc")]
        calls += [("InStrB", st + " " + bstr("abcabc") + " " + bstr(nd)) for nd in ("", "c", "挀")]
    for cmp in (r8(x) for x in (-1, 0, 1, 2, 3, 0.5, 1.5)):
        calls += [("InStr", r8(1) + " " + bstr("ABCabc") + " " + bstr("bc") + " " + cmp),
                  ("InStrRev", bstr("ABCabc") + " " + bstr("bc") + " " + r8(-1) + " " + cmp),
                  ("StrComp", bstr("abc") + " " + bstr("ABC") + " " + cmp)]
    calls += [("InStr", c) for c in ("null " + bstr("a"), bstr("a") + " null", r8(1) + " null " + bstr("a"),
                                     "null " + bstr("a") + " " + bstr("a"), r8(12345) + " " + r8(3),
                                     "empty " + bstr(""), bstr("abc") + " empty")]
    reps = [("abcabc", "b", "X"), ("abcabc", "", "X"), ("abcabc", "bc", ""), ("ABCabc", "b", "X"),
            ("aaaa", "aa", "b"), ("", "a", "b"), ("abc", "abc", "abcabc")]
    for h, f, r in reps:
        calls.append(("Replace", bstr(h) + " " + bstr(f) + " " + bstr(r)))
        for st in (1, 2, 3, 6, 7, 0):
            for cnt in (-1, 0, 1, 2):
                for cmp in (0, 1):
                    calls.append(("Replace", " ".join([bstr(h), bstr(f), bstr(r), r8(st), r8(cnt), i4(cmp)])))
    calls += [("Replace", c) for c in ("null " + bstr("a") + " " + bstr("b"), bstr("a") + " null " + bstr("b"),
                                       r8(12.5) + " " + bstr(".") + " " + bstr(","))]
    pairs = [("a", "b"), ("b", "a"), ("a", "A"), ("A", "a"), ("a", "B"), ("abc", "abcd"), ("", "a"), ("", ""),
             ("co-op", "coop"), ("coop", "co-op"), ("it's", "its"), ("a1", "a10"), ("a10", "a2"),
             ("é", "é"), ("é", "f"), ("ß", "ss"), ("æ", "ae"), ("Ａ", "A"),
             ("😀", "￿"), ("カ", "か"), ("ｶ", "カ"), ("_", "a"), ("Z", "a"),
             ("ı", "i"), ("İ", "i")]
    for a_, b_ in pairs:
        pa = bstr(a_) + " " + bstr(b_)
        calls += [("StrComp", pa), ("StrComp", pa + " " + i4(1)), ("=Text", pa), ("<Text", pa), ("LikeText", pa)]
    calls += [("StrComp", c) for c in ("null " + bstr("a"), bstr("a") + " null", r8(10) + " " + r8(9),
                                       r8(10) + " " + bstr("9"), "empty " + bstr(""), "bool:ffff " + bstr("True"))]
    for conv in (1, 2, 3, 4, 8, 16, 32, 64, 128, 0, 256, 3 + 64, 1 + 4, 2 + 8, 1024, -1):
        calls += [("StrConv", c + " " + i4(conv)) for c in (
            bstr("hello wORLD"), bstr("o'neil mc-donald x.y_z"), bstr("hello\tworld\nnew x"), bstr("été"),
            bstr("Ａｂｃ abc 123"), bstr("カタかたｶﾀ"), bstr("ıİ"),
            bstr("ab"), "null", r8(12.5))]
    for lcid in (0, 1033, 1031, 1055, 1041, 2052, 1, 0x7FFFFFFF):
        calls += [("StrConv", bstr(x) + " " + i4(conv) + " " + i4(lcid)) for x in ("ıiİI", "ß") for conv in (1, 2, 3)]
    for code in (0, 9, 65, 127, 128, 129, 141, 159, 255, 256, -1, 32767, 32768, -32768, -32769, 65535, 65536, 65.5,
                 66.5, 0x8140, -32447):
        c = r8(code)
        calls += [("Chr", c), ("ChrW", c), ("ChrB", c)]
    calls += [(fn, c) for fn in ("Chr", "ChrW", "ChrB") for c in ("null", "empty", bstr("65"), bstr("x"), "bool:ffff")]
    calls += [("Space", r8(x)) for x in (0, 1, 3, -1, 2.5, 3.5, 0.5)] + [("Space", c) for c in ("null", bstr("2"))]
    for n_ in (r8(0), r8(3), r8(-1), r8(2.5)):
        calls += [("String", n_ + " " + c) for c in (bstr("ab"), bstr(""), r8(65), r8(321), r8(-1), r8(65.5),
                                                      r8(66.5), r8(65535), r8(65536), r8(-32768), "null",
                                                      bstr("😀"))]
    for src in ("a,b,,c", "", ",", "a", "a b  c", "aXbxc", "a::b::c"):
        for d in (",", "", " ", "x", "::"):
            calls.append(("Split", bstr(src) + " " + bstr(d)))
            for lim in (-1, 0, 1, 2):
                calls.append(("Split", " ".join([bstr(src), bstr(d), r8(lim), i4(1)])))
    calls += [("Split", c) for c in ("null " + bstr(","), bstr("a,b") + " null", r8(1.5) + " " + bstr("."),
                                     "empty " + bstr(","))]
    for src in ("apple,Apple,banana,,APPLE", "a,b", ""):
        for m in ("app", "", "A", "z"):
            for inc in ("bool:ffff", "bool:0000"):
                for cmp in (0, 1):
                    calls.append(("Filter", " ".join([bstr(src), bstr(m), inc, i4(cmp)])))
    calls += [("Join", " ".join(c)) for c in ((bstr("a"), bstr("b"), bstr(",")), (bstr("a"), bstr("b"), bstr("")),
                                              (r8(1.5), "null", bstr("-")), ("empty", "bool:ffff", bstr("|")),
                                              (bstr("a"), bstr("b"), r8(0)))]
    for s0, st, ln, rep in (("abcdef", 2, 2, "XYZ"), ("abcdef", 5, 9, "XYZ"), ("abcdef", 7, 1, "X"),
                            ("abcdef", 0, 1, "X"), ("abcdef", 1, 0, "X"), ("abcdef", 2, -1, "X"), ("abcdef", 1.5, 2, "XY"),
                            ("abcdef", 2.5, 2.5, "XYZ"), ("", 1, 1, "X"), ("abc", 1, 3, "😀")):
        calls.append(("MidSet", " ".join([bstr(s0), r8(st), r8(ln), bstr(rep)])))
        calls.append(("MidSet", " ".join([bstr(s0), r8(st), bstr(rep)])))
    for s0, v in (("abcdef", "XY"), ("ab", "XYZ"), ("abc", ""), ("", "X"), ("abcd", r8(1.5)), ("abcd", "null")):
        val = v if v == "null" or v.startswith("r8:") else bstr(v)
        calls += [("LSet", bstr(s0) + " " + val), ("RSet", bstr(s0) + " " + val)]
    # The $ forms (String results; Null is error 94 where the Variant form gives Null) beside
    # their Variant forms, over Null, Empty, numbers, Boolean, Date, Error and text.
    dollar_args = ["null", "empty", r8(1.5), r8(-0.0), "bool:ffff", date(36526.75), "error:0000000d", cy(15),
                   bstr(" aB c "), bstr(""), bstr("\u00e9\u00df")]
    for fn in ("LCase", "UCase", "Trim", "LTrim", "RTrim", "Hex", "Oct", "Str"):
        calls += [(f, c) for c in dollar_args for f in (fn, fn + "$")]
    for fn in ("Chr", "ChrW", "ChrB", "Space"):
        calls += [(f, c) for c in ("null", "empty", r8(65.5), bstr("66"), "bool:0000")
                  for f in (fn, fn + "$")]
    for fn in ("Left", "Right", "LeftB", "RightB"):
        calls += [(f, a + " " + b) for a, b in (("null", r8(1)), (bstr("abc"), "null"), (r8(1.5), r8(2)),
                                               ("bool:ffff", r8(3)), ("empty", r8(1)))
                  for f in (fn, fn + "$")]
    calls += [(f, a + " " + b) for a, b in ((r8(3), bstr("ab")), (r8(2), "null"), ("null", bstr("x")),
                                           (r8(2), r8(65)), (r8(2), "bool:ffff"))
              for f in ("String", "String$")]
    calls += [(f, a + " " + b + " " + c) for a, b, c in (("null", r8(1), r8(1)), (bstr("abc"), r8(2), "null"),
                                                        (r8(12.5), r8(2), r8(2)), (bstr("abc"), r8(4), r8(1)))
              for f in ("MidB", "MidB$")]
    return [(f"text-edges.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


LIKE_PATTERNS = ["*", "?", "#", "a*", "*a", "a?c", "a#c", "[a-c]", "[!a-c]", "[a-cx-z]", "[]", "[!]", "[a-]",
                 "[-a]", "[z-a]", "[", "]", "[*]", "[?]", "[#]", "[[]", "[]]", "a*b*c", "*b*", "**", "?*?",
                 "[!]*", "[a-a]", "[A-Z]", "[a-z]", "[à-ÿ]", "é", "e", "E", "ss", "ß", "[!b]*",
                 "#*", "##", "[0-9]#", "*[!a-z]*", "?\ude00", "\ud83d?", "??", "[😀]", "a[b", "a]b",
                 "[-]", "[!-]", "[a!]", "[^a]", "\\a", "a\\*"]
LIKE_TEXTS = ["", "a", "A", "abc", "ABC", "aXbYc", "a1c", "b", "-", "!", "*", "?", "#", "[", "]", "é",
              "É", "e", "ss", "ß", "SS", "12", "1a", "😀", "😀😀", "abc def",
              "a[b", "a]b", "^", "\\a", "z"]


def like_shape():
    """Like over every pattern and text pair, in binary and text compare (dc-759hh.5)."""
    calls = []
    for p in LIKE_PATTERNS:
        for t in LIKE_TEXTS:
            calls += [("Like", bstr(t) + " " + bstr(p)), ("LikeText", bstr(t) + " " + bstr(p))]
    calls += [("Like", c) for c in ("null " + bstr("*"), bstr("a") + " null", r8(12) + " " + bstr("##"),
                                    r8(1.5) + " " + bstr("#.#"), "bool:ffff " + bstr("T*"), "empty " + bstr(""),
                                    date(1.5) + " " + bstr("*/*"))]
    return [(f"like-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


# ---- date and time (dc-759hh.6) -------------------------------------------------------------

INTERVALS = ["yyyy", "q", "m", "y", "d", "w", "ww", "h", "n", "s"]

# Serials: ordinary, month ends, leap days, the 1900 boundary, negative serials (the time part
# counts forward from the day), the range edges, and half-second ties.
SERIALS = [0.0, 0.5, 1.0, -1.0, -0.5, -1.5, -1.75, 2.0 / 3, 59.0, 60.0, 61.0, 366.0, 36526.0, 36526.75,
           43830.0, 43831.0, 43861.0, 43890.0, 43891.0, 44196.0, 44197.0, 2958465.0, 2958465.99999,
           2958465.9999999, -657434.0, -657434.99999, 43831.999994212963, 43831.99999999,
           43831.0 + 0.5 / 86400, 43831.0 + 1.5 / 86400, 43831.0 + 59.5 / 86400, 43831.0 + 3599.5 / 86400,
           -1.0 - 0.5 / 86400, 45000.123456789]


def date_edges():
    """Date and time canaries (dc-759hh.6): DateSerial and TimeSerial carries and range errors,
    DateAdd/DateDiff/DatePart over every interval and week option, Weekday, the part functions of
    fractional and negative serials, DateValue and TimeValue, MonthName and WeekdayName, Date
    arithmetic."""
    calls = []
    for y in (-1, 0, 29, 30, 99, 100, 1899, 1900, 2000, 9999, 10000, 32767, 32768, 1.5, 2.5):
        for m in (1, 0, 13, -11):
            calls.append(("DateSerial", " ".join([r8(y), r8(m), r8(1)])))
    for m in (-1, 0, 1, 12, 13, 25, -11, -12, -13, 1.5, 2.5, 0.5, 32767, -32768, 32768):
        for d in (-1, 0, 1, 28, 29, 31, 32, 60, -365, 1.5, 0.5, 2.5):
            calls.append(("DateSerial", " ".join([r8(2020), r8(m), r8(d)])))
    calls += [("DateSerial", c) for c in ("null " + r8(1) + " " + r8(1), bstr("2020") + " " + bstr("1") + " " + bstr("1"),
                                          "empty empty empty", date(1.5) + " " + r8(1) + " " + r8(1),
                                          r8(9999) + " " + r8(12) + " " + r8(32), r8(100) + " " + r8(1) + " " + r8(0))]
    for h in (0, 23, 24, -1, 25, 32767, -32768, 32768, 1.5, 2.5):
        for mi in (0, 59, 60, -1, 1440, 2.5):
            for s in (0, 59, 60, -1, 86400, 0.5, 1.5):
                if (h, mi) == (0, 0) or s == 0:
                    calls.append(("TimeSerial", " ".join([r8(h), r8(mi), r8(s)])))
    for iv in INTERVALS + ["YYYY", "D", "x", "", "yy", "ms"]:
        for n in (1, -1, 0, 0.5, 1.5, 2.5, -0.5, -1.5, 12, 1e6, 3e6, -3e6):
            for x in (43861.0, 43890.0, 2958465.0, -657434.0, -0.5, 36526.75, 43831.999994212963):
                if n in (1, -1, 0.5, 1.5, 2.5, -0.5) or x in (43861.0, 2958465.0):
                    calls.append(("DateAdd", " ".join([bstr(iv), r8(n), date(x)])))
    calls += [("DateAdd", c) for c in (bstr("d") + " " + r8(1) + " " + bstr("2020/01/31"),
                                       bstr("d") + " null " + date(1.0), bstr("d") + " " + r8(1) + " null",
                                       bstr("m") + " " + bstr("1") + " " + date(43861.0), "null " + r8(1) + " " + date(1.0),
                                       bstr("d") + " " + r8(1) + " " + r8(1.5), bstr("d") + " " + cy(15000) + " " + date(1.0))]
    pairs = [(43831.0, 43831.0), (43830.0, 43831.0), (43831.0, 43830.0), (43830.99, 43831.01), (-0.5, 0.5),
             (-1.5, 1.5), (-1.25, -0.75), (0.25, 0.75), (43831.0, 44197.0), (43900.0, 43960.0), (-657434.0, 2958465.0),
             (43831.999994212963, 43832.0), (0.0, 1.0 / 86400 * 0.5), (36526.75, 36526.0), (43838.0, 43845.0)]
    for iv in INTERVALS:
        calls += [("DateDiff", " ".join([bstr(iv), date(a_), date(b_)])) for a_, b_ in pairs]
    for iv in ("ww", "w", "d", "yyyy"):
        for fd in range(0, 8):
            for fw in range(0, 4):
                calls += [("DateDiff", " ".join([bstr(iv), date(a_), date(b_), i4(fd), i4(fw)]))
                          for a_, b_ in ((43830.0, 43845.0), (44195.0, 44200.0))]
    calls += [("DateDiff", c) for c in (bstr("d") + " null " + date(1.0), bstr("x") + " " + date(1.0) + " " + date(2.0),
                                        bstr("d") + " " + bstr("2020/01/01") + " " + bstr("2020/03/01"),
                                        bstr("d") + " " + r8(1.5) + " " + r8(2.25),
                                        bstr("ww") + " " + date(1.0) + " " + date(30.0) + " " + i4(8) + " " + i4(1),
                                        bstr("ww") + " " + date(1.0) + " " + date(30.0) + " " + i4(1) + " " + i4(4))]
    for iv in INTERVALS:
        calls += [("DatePart", bstr(iv) + " " + date(x)) for x in SERIALS]
    for iv in ("ww", "w", "y", "d", "q"):
        for fd in range(0, 8):
            for fw in range(0, 4):
                calls += [("DatePart", " ".join([bstr(iv), date(x), i4(fd), i4(fw)]))
                          for x in (43830.0, 43831.0, 43834.0, 44196.0, 44561.0)]
    for x in SERIALS:
        d = date(x)
        calls += [(fn, d) for fn in ("Year", "Month", "Day", "Hour", "Minute", "Second", "Weekday")]
    for fd in range(-1, 9):
        calls += [("Weekday", date(x) + " " + i4(fd)) for x in (43831.0, -1.5, 0.0)]
    others = [r8(43831.75), r8(-0.5), cy(15000), "i4:0000ab17", bstr("2020/01/02 13:30:45"), bstr("13:30:45"),
              bstr("abc"), "null", "empty", "bool:ffff", r8(2958466.0), r8(-657435.0), r8(1e10)]
    for fn in ("Year", "Month", "Day", "Hour", "Minute", "Second", "Weekday", "DateValue", "TimeValue"):
        calls += [(fn, c) for c in others]
    for fn in ("DateValue", "TimeValue"):
        calls += [(fn, bstr(s)) for s in DATE_TEXTS]
    for k in (-1, 0, 1, 2, 9, 12, 13, 32767, 32768, 1.5, 2.5, 2147483648.0, -2147483649.0):
        calls += [("MonthName", r8(k)), ("MonthName", r8(k) + " bool:ffff")]
    calls += [("MonthName", c) for c in ("null", bstr("3"), "empty", r8(9) + " null")]
    for k in (0, 1, 7, 8, -1, 32768, 1.5, 2147483648.0):
        for fd in (0, 1, 2, 7, 8, -1):
            calls.append(("WeekdayName", " ".join([r8(k), "bool:0000", i4(fd)])))
        calls.append(("WeekdayName", r8(k)))
    for a_, b_ in ((date(43831.0), r8(1.5)), (date(-0.5), r8(1.0)), (date(-1.25), r8(0.5)), (date(2958465.5), r8(1.0)),
                   (date(-657434.0), r8(-1.0)), (date(43831.0), date(43831.0)), (date(1.5), cy(5000)),
                   (date(1.0), bstr("1")), (date(1.0), "i2:0001"), (date(1.0), "bool:ffff"), (date(1.0), "null"),
                   (r8(1.0), date(-1.5)), (date(0.0), r8(-0.25)), (date(-0.25), r8(0.5))):
        calls += [("+", a_ + " " + b_), ("-", a_ + " " + b_)]
    calls += [(op, date(43831.5) + " " + r8(2.0)) for op in ("*", "/", "\\", "Mod", "^")]
    calls += [("Neg", date(x)) for x in (1.5, -1.5, 0.0)]
    calls += [("CDate", r8(x)) for x in (-657434.0, -657434.5, -657434.9999999, -657435.0, 2958465.9999999,
                                          2958466.0, 2958465.99999999999, 1e300, float("nan"))]
    return [(f"date-edges.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def date_shape():
    """Date and time bulk rows (dc-759hh.6): the part functions over a dense spread of serials
    (fractional days at every second tie, negative serials), DateAdd month arithmetic at month
    ends, and week numbers over ten years."""
    calls = []
    xs = [43831.0 + k / 86400.0 + 0.5 / 86400.0 * (k % 2) for k in range(0, 200)]
    xs += [-k * 0.3 - 0.0001 for k in range(1, 101)]
    xs += [k * 1234.567891 for k in range(1, 101)]
    for x in xs:
        d = date(x)
        calls += [(fn, d) for fn in ("Hour", "Minute", "Second", "Day", "Weekday")]
    for y in range(2018, 2023):
        for mo in range(1, 13):
            for dd in (28, 29, 30, 31):
                x = (datetime.date(y, mo, 1) - datetime.date(1899, 12, 30)).days + dd - 1
                for n in (1, -1, 12, 13):
                    calls.append(("DateAdd", bstr("m") + " " + r8(n) + " " + date(float(x))))
    for k in range(0, 3650, 3):
        x = 42000.0 + k
        calls += [("DatePart", bstr("ww") + " " + date(x) + " " + i4(fd) + " " + i4(fw)) for fd, fw in ((1, 1), (2, 2), (2, 3), (1, 3))]
    return [(f"date-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


# ---- financial (dc-759hh.7) -----------------------------------------------------------------

RATES = [0.0, 1e-300, 1e-17, 1e-12, 1e-10, 1e-6, 0.05 / 12, 0.1, 0.5, 1.0, 10.0, -0.5, -0.99, -1.0, -1.5, -1e-12]
FLOW_SETS = [[-1000, 300, 400, 500], [-100, 0, 0, 150], [100, -50, -60], [-1, 1], [-1, 2, -1], [1000],
             [0, 0, 0], [-1e300, 1e300, 1e300], [-500, 100, 100, 100, 100, 100, 100], [-10, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
             [-1000, 2000, -1100], [5, 5, 5], [-5, -5, -5], [-1e6, 1, 1, 1], [-100, 1e-300]]


def fin_edges():
    """Financial canaries (dc-759hh.7): the annuity functions over edge rates, period counts and Due
    values, IPmt and PPmt periods, NPer and Rate without solutions, NPV IRR MIRR over sign patterns
    and guesses, SLN SYD DDB edges, and every argument as another subtype."""
    calls = []
    for r in RATES:
        for n in (12.0, 0.5, -10.0, 0.0):
            for due in (0, 1):
                calls.append(("Pmt", " ".join([r8(r), r8(n), r8(1000), r8(500), r8(due)])))
                calls.append(("PV", " ".join([r8(r), r8(n), r8(-100), r8(500), r8(due)])))
                calls.append(("FV", " ".join([r8(r), r8(n), r8(-100), r8(1000), r8(due)])))
    for due in (2.0, -1.0, 0.5, 1e300):
        calls += [(fn, " ".join([r8(0.1), r8(12), r8(1000), r8(0), r8(due)])) for fn in ("Pmt", "PV", "FV", "NPer")]
    for r in (0.0, 0.1, 1e-12, -0.5, -1.0):
        for per in (1.0, 2.0, 12.0, 0.0, 13.0, 1.5, 0.5, 12.5):
            for due in (0, 1):
                calls += [(fn, " ".join([r8(r), r8(per), r8(12), r8(1000), r8(100), r8(due)])) for fn in ("IPmt", "PPmt")]
    for r in RATES:
        for pmt_ in (-100.0, 100.0, 0.0):
            for due in (0, 1):
                calls.append(("NPer", " ".join([r8(r), r8(pmt_), r8(1000), r8(0), r8(due)])))
    for n in (12.0, 360.0, 1.0, 0.5, 0.0, -12.0):
        for pmt_ in (-100.0, 100.0, 0.0):
            for guess in (0.1, -0.5, 0.0, 10.0, -1.0, -0.99):
                calls.append(("Rate", " ".join([r8(n), r8(pmt_), r8(1000), r8(0), r8(0), r8(guess)])))
    calls += [("Rate", " ".join(r8(x) for x in t)) for t in ((360, -1073.64, 200000), (10, -100, 1000), (1, -110, 100),
                                                               (2, -60, 100), (1e6, -1, 1000), (12, -1e-300, 1))]
    for r in (0.0, 0.1, -0.5, -1.0, -0.99, 1e-10, 10.0, -2.0):
        calls += [("NPV", " ".join([r8(r)] + [r8(v) for v in flows])) for flows in FLOW_SETS]
    for flows in FLOW_SETS:
        calls.append(("IRR", " ".join(r8(v) for v in flows)))
        for g in (0.0, 0.5, -0.5, -0.99, -1.0, 1.0, 10.0):
            calls.append(("IRRGuess", " ".join([r8(g)] + [r8(v) for v in flows])))
        for fin, rei in ((0.1, 0.1), (0.0, 0.0), (-1.0, 0.1), (0.1, -1.0), (-0.5, 1.0)):
            calls.append(("MIRR", " ".join([r8(fin), r8(rei)] + [r8(v) for v in flows])))
    for cost, salv, life in ((30000, 7500, 10), (100, 0, 3), (1, 0, 0), (1e308, -1e308, 1), (0, 0, -1), (5, 10, 0.5)):
        calls.append(("SLN", " ".join(r8(x) for x in (cost, salv, life))))
        for per in (1, 2, 0.5, 2.5, 0, -1, life, life + 1):
            calls.append(("SYD", " ".join(r8(x) for x in (cost, salv, life, per))))
            for factor in (2.0, 1.5, 0.5, 10.0, 0.0):
                calls.append(("DDB", " ".join(r8(x) for x in (cost, salv, life, per, factor))))
    calls += [("DDB", " ".join(r8(x) for x in t)) for t in ((2400, 300, 10, 10), (2400, 3000, 10, 1), (-2400, 300, 10, 1),
                                                              (1000, 0, 5, 5), (1, 0, 3, 2), (2400, 300, 10, 1.5),
                                                              (1e15, 1, 12, 6), (2400, 300, 1, 1), (2400, 300, 2, 1),
                                                              (2400, 300, 2, 2), (2400, 300, 1.5, 1), (2400, 300, 10.5, 10.5))]
    subs = [bstr("0.1"), bstr("x"), "null", "empty", "bool:ffff", cy(1000), date(1.5), "i2:000c", r4(0.1)]
    for k in range(3):
        for c in subs:
            base = [r8(0.1), r8(12), r8(1000)]
            base[k] = c
            calls += [(fn, " ".join(base)) for fn in ("Pmt", "PV", "FV", "NPer", "Rate", "SLN")]
    calls += [(fn, " ".join([r8(0.1), r8(12), r8(1000), c, r8(0)])) for fn in ("Pmt", "PV") for c in subs]
    calls += [("NPV", r8(0.1) + " " + c) for c in subs]
    return [(f"fin-edges.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


# The inputs the CalcDb project put to the Access database engine (ACE 16.0.20625, 64-bit; its evidence
# records r-q93, r-def-expr-sql and r-expr-1), whose expression service has the same functions.
ACE_CALLS = [
    ("FV", (0.05, 10, -100, 0, 0)), ("FV", (0.05, 10, -100, -1000, 0)), ("FV", (0.05, 10, -100, -1000, 1)),
    ("FV", (0.05, 10, 100, 1000, 0)), ("FV", (0, 10, -100, -1000, 0)), ("FV", (0, 10, -100, -1000, 1)),
    ("FV", (0.05, 10, -100, 0, 2)), ("FV", (0.01, 12, -100, 0, 0)),
    ("PV", (0.05, 10, -100, 0, 0)), ("PV", (0.05, 10, -100, -1000, 0)), ("PV", (0.05, 10, -100, -1000, 1)),
    ("PV", (0.05, 10, 100, 1000, 0)), ("PV", (0, 10, -100, -1000, 0)), ("PV", (0, 10, -100, -1000, 1)),
    ("PV", (0.01, 12, -100, 0, 0)),
    ("Pmt", (0.05, 10, 1000, 0, 0)), ("Pmt", (0.05, 10, 1000, -500, 0)), ("Pmt", (0.05, 10, 1000, -500, 1)),
    ("Pmt", (0.05, 10, -1000, 0, 0)), ("Pmt", (0, 10, 1000, 0, 0)), ("Pmt", (0.05 / 12, 12, 10000, 0, 0)),
    ("Pmt", (0, 12, 1000, 0, 0)), ("Pmt", (0.01, 12, 1000, 0, 0)),
    ("IPmt", (0.05, 1, 10, 1000, 0, 0)), ("IPmt", (0.05, 5, 10, 1000, -200, 0)),
    ("IPmt", (0.05, 1, 10, 1000, 0, 1)), ("IPmt", (0.05, 5, 10, 1000, -200, 1)),
    ("IPmt", (0, 3, 10, 1000, 0, 0)), ("IPmt", (0.05 / 12, 1, 12, 10000, 0, 0)),
    ("IPmt", (0.01, 1, 12, 1000, 0, 0)),
    ("PPmt", (0.05, 1, 10, 1000, 0, 0)), ("PPmt", (0.05, 5, 10, 1000, -200, 0)),
    ("PPmt", (0.05, 1, 10, 1000, 0, 1)), ("PPmt", (0.05, 5, 10, 1000, -200, 1)),
    ("PPmt", (0, 3, 10, 1000, 0, 0)), ("PPmt", (0.05 / 12, 1, 12, 10000, 0, 0)),
    ("PPmt", (0.05 / 12, 12, 12, 10000, 0, 0)), ("PPmt", (0, 1, 12, 10000, 0, 0)),
    ("PPmt", (-0.01, 1, 12, 10000, 0, 0)), ("PPmt", (-1, 1, 12, 10000, 0, 0)),
    ("PPmt", (0.05 / 12, 1, 12, 10000, 500, 0)), ("PPmt", (0.05 / 12, 1, 12, 10000, 0, 1)),
    ("PPmt", (0.05 / 12, 1, 12, 10000, 0, 2)), ("PPmt", (0.05 / 12, 1, 12, 0, 0, 0)),
    ("PPmt", (0.05 / 12, 1.5, 12, 10000, 0, 0)), ("PPmt", (0.05 / 12, 1, 12.5, 10000, 0, 0)),
    ("PPmt", (1e-300, 1, 12, 10000, 0, 0)), ("PPmt", (0.05 / 12, 1, 1, 10000, 0, 0)),
    ("NPer", (0.05, -100, 1000, 0, 0)), ("NPer", (0.05, -100, 1000, 200, 0)),
    ("NPer", (0.05, -100, 1000, 200, 1)), ("NPer", (0, -100, 1000, 0, 0)), ("NPer", (0.01, -100, 1000, 0, 0)),
    ("Rate", (10, -150, 1000, 0, 0, 0.1)), ("Rate", (10, -150, 1000, 0, 1, 0.1)),
    ("Rate", (10, -150, 1000, -200, 0, 0.1)), ("Rate", (12, -100, 1000, 0, 0, 0.1)),
    ("Rate", (10, -100, 1000, 0, 0, 0.05)),
    ("DDB", (1000, 100, 5, 1, 2)), ("DDB", (1000, 100, 5, 5, 2)), ("DDB", (1000, 100, 5, 2, 1.5)),
    ("DDB", (-1000, 100, 5, 1, 2)), ("SLN", (1000, 100, 5)), ("SLN", (1000, 1000, 5)),
    ("SYD", (1000, 100, 5, 1)), ("SYD", (1000, 100, 5, 3)), ("SYD", (1000, 100, 5, 5)),
]


def fin_ace():
    """CalcDb's ACE questions put to VBA, then what the captured answers leave open: how Due and Factor
    are read, the ends of IPmt's and PPmt's periods, and which overflows and divisions by zero raise."""
    calls = [(fn, " ".join(r8(float(x)) for x in args)) for fn, args in ACE_CALLS]
    dues = [r8(x) for x in (0.5000000001, 1.5, -0.5, -0.6, 32767.0, 32768.0, 65536.0, 2147483647.0, 2147483648.0,
                            -2147483649.0, 1e18, 1e19)]
    dues += ["bool:ffff", "empty", bstr("1"), bstr("0.4"), bstr("x"), "null"]
    for due in dues:
        calls += [("Pmt", " ".join([r8(0.1), r8(12), r8(1000), r8(0), due])),
                  ("NPer", " ".join([r8(0.1), r8(-200), r8(1000), r8(0), due])),
                  ("IPmt", " ".join([r8(0.1), r8(3), r8(12), r8(1000), r8(0), due])),
                  ("Rate", " ".join([r8(12), r8(-100), r8(1000), r8(0), due, r8(0.1)]))]
    for per, nper in ((1e-9, 12), (-1e-9, 12), (12.999999, 12), (1, 0.5), (1.4, 0.5), (1.5, 0.5), (0.5, 0), (0.5, -0.4),
                      (0.5, -0.5), (1, 0), (-2, -3), (1, 1e-300)):
        for due in (0, 1):
            calls += [(fn, " ".join(r8(x) for x in (0.1, per, nper, 1000, 100, due))) for fn in ("IPmt", "PPmt")]
    for r in (1e-300, 1e-17):
        for per in (1, 5):
            for due in (0, 1):
                calls += [(fn, " ".join(r8(x) for x in (r, per, 12, 1000, 100, due))) for fn in ("IPmt", "PPmt")]
    # (1 + rate) ^ nper past the Double range; a result past it from a power within; tiny results.
    for r, n in ((5, 500), (-3, 501), (5, -500), (0.5, 1745), (-1.5, 3), (-2, 2), (-2, 3)):
        for due in (0, 1):
            calls += [("Pmt", " ".join(r8(x) for x in (r, n, 1000, 500, due))),
                      ("Pmt", " ".join(r8(x) for x in (r, n, 0, 500, due))),
                      ("PV", " ".join(r8(x) for x in (r, n, -100, 500, due))),
                      ("PV", " ".join(r8(x) for x in (r, n, 0, 500, due))),
                      ("FV", " ".join(r8(x) for x in (r, n, -100, 1000, due))),
                      ("FV", " ".join(r8(x) for x in (r, n, -100, 0, due))),
                      ("FV", " ".join(r8(x) for x in (r, n, 0, 1000, due)))]
    calls += [(fn, " ".join(r8(x) for x in args)) for fn, args in (
        ("FV", (0, 1e200, 1e200, 0, 0)), ("PV", (0, 1e200, 1e200, 0, 0)), ("Pmt", (0, 1e-200, 1e200, 0, 0)),
        ("FV", (1, 1000, -1e200, 0, 0)), ("PV", (1e-10, 1e10, 1e308, 0, 0)), ("Pmt", (1, 1000, 1e308, 1e308, 0)),
        ("Pmt", (1e200, 2, 1e200, 0, 0)), ("IPmt", (1e200, 1, 1, 1e200, 0, 0)), ("NPer", (0, 1e-200, 1e200, 0, 0)),
        ("NPer", (-1, -100, 1000, 0, 0)), ("NPer", (-1.5, -100, 1000, 0, 0)), ("NPer", (1e-200, -1e200, 1, 0, 0)),
        ("NPer", (0.1, -100, 1000, 0, 0)), ("NPer", (0.1, -90, 1000, 0, 0)), ("NPer", (-0.1, 100, 1000, 0, 0)),
        ("SLN", (0, 0, 0)), ("SLN", (1e308, -1e308, 1)), ("SYD", (1e308, 0, 5, 1)), ("SYD", (1e308, 0, 1e200, 1)),
        ("DDB", (1e308, 0, 5, 2, 5)), ("DDB", (1e308, 0, 5, 1, 5)), ("DDB", (1000, 0, 5, 1.5, 6)),
        ("DDB", (1000, 0, 5, 2, 6)), ("DDB", (1000, 0, 5, 2, 5)))]
    return [(f"fin-ace.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def fin_shape():
    """Financial bulk rows (dc-759hh.7): the annuity functions over a dense grid of rates and periods
    (x87 intermediates and the cancellation at tiny rates), IPmt/PPmt over every period of a loan,
    NPV and IRR over growing flow lists, Rate over a grid that converges."""
    calls = []
    rates = [k * 0.0013 for k in range(1, 61)] + [10.0 ** -k for k in range(3, 16)] + [-k * 0.013 for k in range(1, 21)]
    for r in rates:
        for n in (1, 7, 12, 60, 360):
            calls += [("Pmt", " ".join([r8(r), r8(n), r8(10000.55), r8(100.25), r8(due)])) for due in (0, 1)]
            calls += [("PV", " ".join([r8(r), r8(n), r8(-123.45), r8(1000), r8(due)])) for due in (0, 1)]
            calls += [("FV", " ".join([r8(r), r8(n), r8(-123.45), r8(1000), r8(due)])) for due in (0, 1)]
            calls += [("NPer", " ".join([r8(r), r8(-150.0 - n), r8(5000), r8(10), r8(due)])) for due in (0, 1)]
    for per in range(1, 61):
        for due in (0, 1):
            calls += [(fn, " ".join([r8(0.0725 / 12), r8(per), r8(60), r8(25000.55), r8(100.25), r8(due)]))
                      for fn in ("IPmt", "PPmt")]
    for n in range(2, 41):
        flows = [-1000.0] + [37.0 + k * 3.1 for k in range(1, n)]
        calls.append(("NPV", " ".join([r8(0.0425)] + [r8(v) for v in flows])))
        calls.append(("IRR", " ".join(r8(v) for v in flows)))
        calls.append(("MIRR", " ".join([r8(0.05), r8(0.08)] + [r8(v) for v in flows])))
    for n in (6, 12, 24, 60, 120, 360):
        for k in range(1, 31):
            pmt_ = -(1000.0 / n) * (1 + k * 0.01)
            calls.append(("Rate", " ".join([r8(n), r8(pmt_), r8(1000)])))
    for life in range(3, 13):
        for per in range(1, life + 1):
            calls += [("DDB", " ".join(r8(x) for x in (2400.55, 300.25, life, per))),
                      ("SYD", " ".join(r8(x) for x in (2400.55, 300.25, life, per)))]
    return [(f"fin-shape.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


# ---- declared parameter types (VBE7 type library) ------------------------------------------

# Integer parameters as VBE7's type library declares them (vba-library/functions.tsv): each value
# coerces to that type as the call is made, so past the type's range it should overflow (6).
TYPE_RANGES = {"I2": (-32768, 32767), "I4": (-2147483648, 2147483647), "INT": (-2147483648, 2147483647),
               "UI1": (0, 255)}
TYPELIB_CALLS = [  # (function, argument cells with one "{}" for the probed parameter, declared type)
    ("Left", "{s} {}", "I4"), ("Right", "{s} {}", "I4"), ("LeftB", "{s} {}", "I4"), ("RightB", "{s} {}", "I4"),
    ("Mid", "{s} {}", "I4"), ("Mid", "{s} {one} {}", None), ("MidB", "{s} {} {one}", "I4"),
    ("InStrRev", "{s} {b} {}", "I4"), ("Replace", "{s} {b} {x} {} {neg} {zero}", "I4"),
    ("Replace", "{s} {b} {x} {one} {} {zero}", "I4"), ("Split", "{s} {b} {} {zero}", "I4"),
    ("StrConv", "{s} {one} {}", "I4"), ("Round", "{d} {}", "I4"), ("Space", "{}", "I4"), ("String", "{} {s}", "I4"),
    ("Chr", "{}", "I4"), ("ChrW", "{}", "I4"), ("ChrB", "{}", "UI1"), ("QBColor", "{}", "I2"),
    ("RGB", "{} {zero} {zero}", "I2"), ("RGB", "{zero} {zero} {}", "I2"), ("DateSerial", "{} {one} {one}", "I2"),
    ("DateSerial", "{y} {} {one}", "I2"), ("DateSerial", "{y} {one} {}", "I2"), ("TimeSerial", "{} {zero} {zero}", "I2"),
    ("TimeSerial", "{zero} {zero} {}", "I2"), ("MonthName", "{}", "INT"), ("WeekdayName", "{}", "INT"),
    ("FormatNumber", "{d} {}", "INT"), ("FormatCurrency", "{d} {}", "INT"), ("FormatPercent", "{d} {}", "INT"),
]


ALLOCATES = {"Space", "String", "FormatNumber", "FormatCurrency", "FormatPercent"}


def typelib_edges():
    """Each integer parameter of the runtime (as VBE7's type library declares it) at the edges of
    its type: the extremes, one past them, and halves next to them (rounded as they coerce)."""
    fill = {"s": bstr("abcabc"), "b": bstr("b"), "x": bstr("X"), "one": r8(1), "zero": r8(0), "neg": r8(-1),
            "d": r8(1234.5678), "y": r8(2020)}
    calls = []
    for fn, pattern, kind in TYPELIB_CALLS:
        lo, hi = TYPE_RANGES[kind or "I4"]
        values = [hi, hi + 1, lo, lo - 1, hi + 0.5, hi + 0.49, lo - 0.5, lo - 0.51]
        if fn in ALLOCATES:
            # Never ask for a 2^31-unit string or 2^31 decimals: only the values that overflow
            # or are negative.
            values = [v for v in values if v > hi + 0.5 or v < 0 or v == hi + 0.5]
        for v in values:
            calls.append((fn, pattern.replace("{}", r8(float(v))).format(**fill)))
        calls += [(fn, pattern.replace("{}", c).format(**fill)) for c in (bstr(str(hi + 1)), cy((hi + 1) * 10000))]
    return [(f"typelib-edges.{i + 1}", fn, args) for i, (fn, args) in enumerate(calls)]


def write_rows(name, rows, why, origin="generated by atlas.py rows"):
    os.makedirs(ROWS, exist_ok=True)
    with open(os.path.join(ROWS, name + ".rows"), "w", encoding="utf-8", newline="\n") as f:
        f.write(f"# {ROWS_TAG}\n# {why}\n# {origin}\nid\tfunction\targs\n")
        f.writelines("\t".join(r) + "\n" for r in rows)
    print(name, len(rows), "rows", rows_digest(rows))


def cmd_rows():
    write_rows("maths-edges", maths_edges(),
               "maths edges: special words, k*pi/2, 2^k, the trig error-5 words, Exp and Log ranges, ties, ^ and operators")
    write_rows("probe-cells", probe_cells(), "the probe's own check: CVar returns every cell unchanged")
    write_rows("pow-shape", pow_shape(), "^ over 2,000 Double pairs, to identify the C runtime pow (score-crt)")
    write_rows("pow-tie-shape", pow_tie_shape(), "^ beside the ties between Doubles, to identify the C runtime pow")
    write_rows("round-shape", round_shape(), "Round: decimal and .5 ties, near ties, digit counts 0..22, Currency")
    write_rows("conv-shape", conv_shape(), "CInt CLng CByte CLngLng CCur CSng ties; LongLong edges; Hex and Oct")
    write_rows("cy-shape", cy_shape(), "Currency * / + rounding; Int Fix Abs Round of Currency; \\ and Mod operand rounding; Integer and Long overflow")
    write_rows("rnd-shape", rnd_shape(), "Rnd(-x) seeds for Double and Single arguments")
    write_rows("arith-shape", arith_shape(),
               "single operations that round differently through 64 bits, Variant and typed; Single operands; Currency and"
               " LongLong into Double and Single")
    write_rows("maths-wide-shape", maths_wide_shape(), "Sin Cos Tan Atn Exp Log over their whole argument ranges")
    write_rows("round-large-shape", round_large_shape(), "Round with digits on large values and with 12 to 22 digits")
    write_rows("randomize-shape", randomize_shape(), "Rnd -1: Randomize x: the next Rnd")
    write_rows("conv-edges", conv_edges(),
               "conversion canaries: CStr Str Format of every subtype and 15-digit ties; text to numbers and dates; named"
               " formats; FormatNumber/Currency/Percent/DateTime; comparisons and &; IsNumeric IsDate VarType TypeName")
    write_rows("text-edges", text_edges(),
               "text canaries: lengths, slicing and argument rounding, InStr/InStrRev/Replace/StrComp compare modes,"
               " case and StrConv, character codes, trimming, Split/Filter/Join, Mid/LSet/RSet statements")
    write_rows("like-shape", like_shape(), "Like over 53 patterns and 31 texts, binary and text compare")
    write_rows("date-edges", date_edges(),
               "date canaries: DateSerial/TimeSerial carries and ranges, DateAdd/DateDiff/DatePart intervals and week"
               " options, part functions of fractional and negative serials, DateValue/TimeValue, names, Date arithmetic")
    write_rows("date-shape", date_shape(), "part functions over dense serials, DateAdd at month ends, week numbers")
    write_rows("fin-edges", fin_edges(),
               "financial canaries: edge rates, periods and Due values; IPmt/PPmt periods; NPer and Rate without"
               " solutions; NPV IRR MIRR sign patterns and guesses; SLN SYD DDB edges; other subtypes as arguments")
    write_rows("fin-ace", fin_ace(),
               "financial questions CalcDb put to the Access database engine; how Due is read, period ends, overflows")
    write_rows("fin-shape", fin_shape(), "annuity functions over a dense rate grid, every loan period, growing flow lists")
    write_rows("typelib-edges", typelib_edges(),
               "integer parameters at the edges of the type VBE7's type library declares (I2, I4, INT, UI1)")
    write_rows("format-shape", format_shape(),
               "Format over custom masks: decimal ties per digit count, exponents, sections, string and date masks")
    write_rows("typed-shape", typed_shape(),
               "operators on typed variables: String with each numeric type both ways, each type with itself;"
               " functions of typed variables; logical operators; arithmetic Let back into a typed variable")
    write_rows("conv-text-edges", conv_text_edges(),
               "conversion questions: &H/&O text of every width into every target, decimal text beside Double ties"
               " at 16-40 digits, one-letter time designators, NaN and range edges from a Variant into a Date")
    write_rows("week-shape", week_shape(), "Format and DatePart ww around 21 year ends, every week option")
    write_rows("numtext-shape", numtext_shape(),
               "number text at and beside the ties of Doubles, Val at 26-45 digits, dotted date text, a time before a date")
    write_rows("numtie-shape", numtie_shape(),
               "number text in fine steps around the ties of the tiniest Doubles, and of 34 digits by decimal exponent")
    write_rows("logic-edges", logic_edges(),
               "Not And Or Xor Eqv Imp over subtype pairs; CLngPtr ties and edges; IsArray IsEmpty IsError IsNull"
               " IsObject IsMissing of every cell")


def cmd_score_crt(*names):
    """Windows only: how many Excel answers of each set equal each C runtime's function (ctypes,
    documented CRT exports), per function; Tan is scored as sin/cos (score_crts.py)."""
    import ctypes
    libs = {}
    for n in ["msvcr100", "msvcr110", "msvcr120", "ucrtbase"]:
        try:
            libs[n] = ctypes.CDLL(n)
        except OSError as e:
            print("skip", n, e)
    crt = {"Sin": "sin", "Cos": "cos", "Atn": "atan", "Exp": "exp", "Log": "log", "Sqr": "sqrt", "^": "pow"}
    sets = all_sets()
    for name in names or [n for n, s in sets.items() if s[1] is not None]:
        rows, answers, _ = sets[name]
        for lib_name, lib in libs.items():
            for f in set(crt.values()):
                fn = getattr(lib, f)
                fn.restype = ctypes.c_double
                fn.argtypes = [ctypes.c_double] * (2 if f == "pow" else 1)
            counts = {}
            for rid, fn, args in rows:
                cells = args.split()
                if (fn not in crt and fn != "Tan") or not all(c.startswith("r8:") for c in cells):
                    continue
                result, err = answers.get(rid, ("", ""))
                if err != "0" or not result.startswith("r8:"):
                    continue
                xs = [struct.unpack("<d", struct.pack("<Q", int(c[3:], 16)))[0] for c in cells]
                y = lib.sin(xs[0]) / lib.cos(xs[0]) if fn == "Tan" else getattr(lib, crt[fn])(*xs)
                got = r8w(struct.unpack("<Q", struct.pack("<d", y))[0])
                n, same = counts.get(fn, (0, 0))
                counts[fn] = (n + 1, same + (got == result))
            print(name, lib_name, {f: f"{s}/{n}" for f, (n, s) in sorted(counts.items())})


# ---- Excel side -----------------------------------------------------------------------------

def cmd_spec(run_dir, *names):
    run_dir = os.path.abspath(run_dir)
    sets = all_sets()
    if not names:
        names = [n for n, (_, answers, _) in sets.items() if answers is None or n == "mathshape"]
    batches_dir = os.path.join(run_dir, "batches")
    os.makedirs(batches_dir, exist_ok=True)
    listed, manifest = [], {"run": os.path.basename(run_dir), "sets": []}
    for name in names:
        rows = sets[name][0]
        entry = {"name": name, "rows": len(rows), "rows_digest": rows_digest(rows), "batches": []}
        for k in range(0, len(rows), BATCH_ROWS):
            batch = f"{name}-{k // BATCH_ROWS + 1:04d}"
            path = os.path.join(batches_dir, batch + ".rows")
            with open(path, "w", encoding="ascii", newline="\r\n") as f:
                f.writelines("\t".join(r) + "\n" for r in rows[k:k + BATCH_ROWS])
            listed.append(path)
            entry["batches"].append(batch)
            entry.setdefault("batch_rows_digests", []).append(rows_digest(rows[k:k + BATCH_ROWS]))
        manifest["sets"].append(entry)
    list_path = os.path.join(run_dir, "batches.txt")
    with open(list_path, "w", encoding="ascii", newline="\r\n") as f:
        f.writelines(p + "\n" for p in listed)
    runner = os.path.join(run_dir, "AtlasRun.bas")
    with open(runner, "w", encoding="ascii", newline="\r\n") as f:
        f.write('Attribute VB_Name = "AtlasRun"\nOption Explicit\n\n'
                "Public Function Run() As String\n"
                '    Run = AtlasProbe.RunList("' + list_path.replace('"', '""') + '") & " " & AtlasProbe.Bitness()\n'
                "End Function\n")
    spec = {"cases": [{"id": "atlas", "entry": "AtlasRun.Run", "modules": [
        {"name": "AtlasProbe", "kind": 1, "path": os.path.join(HERE, "AtlasProbe.bas")},
        {"name": "AtlasText", "kind": 1, "path": os.path.join(HERE, "AtlasText.bas")},
        {"name": "AtlasRun", "kind": 1, "path": runner}]}]}
    with open(os.path.join(run_dir, "spec.json"), "w", encoding="utf-8") as f:
        json.dump(spec, f, indent=1)
    with open(os.path.join(run_dir, "sets.json"), "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=1)
    print(len(listed), "batches,", sum(s["rows"] for s in manifest["sets"]), "rows:", ", ".join(names))


def newest(pattern):
    paths = sorted(glob.glob(pattern), key=os.path.getmtime)
    return paths[-1] if paths else None


def cmd_save(run_dir):
    run_dir = os.path.abspath(run_dir)
    with open(os.path.join(run_dir, "sets.json"), encoding="utf-8") as f:
        manifest = json.load(f)
    env_path = newest(os.path.join(run_dir, "session-*", "excel-environment.json"))
    env = json.load(open(env_path, encoding="utf-8-sig")) if env_path else {}
    results_path = newest(os.path.join(run_dir, "session-*", "results.json"))
    summary = ""
    if results_path:
        results = json.load(open(results_path, encoding="utf-8-sig"))
        results = results if isinstance(results, list) else [results]
        summary = " ".join(str(r.get("run_value") or r.get("run_error") or r.get("compile_status")) for r in results)
    print("session:", summary)
    meta = {
        "source": f"conformance/vba-runtime-atlas/AtlasProbe.bas, run {manifest['run']}",
        "excel_build": f"{env.get('version', '?')}.{env.get('build', '?')}",
        "platform": "Windows",
        "bitness": "64-bit" if "win64" in summary else ("32-bit" if "win32" in summary else "?"),
        "cpu": os.environ.get("PROCESSOR_IDENTIFIER") or platform.processor() or "?",
        "capture_date": datetime.date.today().isoformat(),
    }
    sets = all_sets()
    os.makedirs(EXCEL, exist_ok=True)
    ledger = os.path.join(EXCEL, "runs.tsv")
    if not os.path.exists(ledger):
        with open(ledger, "w", encoding="utf-8", newline="\n") as f:
            f.write("run\tset\texcel_build\tbitness\tcpu\tcapture_date\trows\trows_digest\tanswers_digest\tstored\n")
    for entry in manifest["sets"]:
        name, rows = entry["name"], sets[entry["name"]][0]
        answers = {}
        for k, batch in enumerate(entry["batches"]):
            out = os.path.join(run_dir, "batches", batch + ".out")
            if not os.path.exists(out):
                print(name, "incomplete:", batch, "has no answers; run the session again")
                break
            with open(out, encoding="ascii") as f:
                for line in data_lines(f.read()):
                    parts = line.split("\t")
                    answers[parts[0]] = (parts[1], parts[2])
            # Per batch: the rows sent (as spec wrote them) and the answers that came back.
            part = rows[k * BATCH_ROWS:(k + 1) * BATCH_ROWS]
            with open(os.path.join(run_dir, "digests.tsv"), "a", encoding="utf-8", newline="\n") as f:
                f.write("\t".join([name, batch, str(len(part)), entry["batch_rows_digests"][k],
                                   rows_digest(part), answers_digest(part, answers)]) + "\n")
        missing = [r[0] for r in rows if r[0] not in answers]
        if missing:
            print(name, len(missing), "rows unanswered, first", missing[0], "- not saved")
            continue
        digest_r, digest_a = rows_digest(rows), answers_digest(rows, answers)
        stored = "answers"
        if name == "mathshape":
            captured = sets[name][1]
            differ = [r for r in rows if answers[r[0]] != captured[r[0]]]
            print(name, len(rows) - len(differ), "of", len(rows), "equal to MathShape.excel.txt")
            stored = "digest" if not differ else "differences"
            if differ:
                write_answers(os.path.join(EXCEL, "mathshape-rerun.tsv"), meta, differ, answers, digest_r, digest_a)
        else:
            write_answers(os.path.join(EXCEL, name + ".tsv"), meta, rows, answers, digest_r, digest_a)
        with open(ledger, "a", encoding="utf-8", newline="\n") as f:
            f.write("\t".join([manifest["run"], name, meta["excel_build"], meta["bitness"], meta["cpu"],
                               meta["capture_date"], str(len(rows)), digest_r, digest_a, stored]) + "\n")
        print(name, len(rows), "rows saved as", stored, digest_a)


def write_answers(path, meta, rows, answers, digest_r, digest_a):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(f"# {ANSWERS_TAG}\n")
        for key in ("source", "excel_build", "platform", "bitness", "cpu", "capture_date"):
            f.write(f"# {key}\t{meta[key]}\n")
        f.write(f"# rows_digest\t{digest_r}\n# answers_digest\t{digest_a}\nid\tresult\terr\n")
        f.writelines(f"{r[0]}\t{answers[r[0]][0]}\t{answers[r[0]][1]}\n" for r in rows)


# ---- judge ----------------------------------------------------------------------------------

def ordered(cell):
    tag, _, h = cell.partition(":")
    n = int(h, 16)
    width = 64 if tag == "r8" else 32
    sign = 1 << (width - 1)
    return -(n & (sign - 1)) if n & sign else n


def classify(excel, ours):
    """(class, ulps) of CalcVBA's (result, err) against Excel's."""
    if excel == ours:
        return "exact", 0
    (er, ee), (cr, ce) = excel, ours
    if ee != ce or er.partition(":")[0] != cr.partition(":")[0] or "-" in (er, cr):
        return "structural", None
    if er.startswith(("r8:", "r4:")):
        ulps = abs(ordered(er) - ordered(cr))
        return ("last_bit" if ulps <= 4 else "numeric" if ulps <= 1 << 32 else "gross"), ulps
    return "gross", None


def inventory():
    with open(os.path.join(HERE, "inventory.tsv"), encoding="utf-8") as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    by_token = {}
    for r in rows:
        for token in r["name"].split():
            by_token.setdefault(token, r["name"])
    return rows, by_token


def bank_arg(cell):
    return "0x" + cell[3:] if cell.startswith("r8:") else "text:" + cell


def bank_result(result, err):
    return "0x" + result[3:] if result.startswith("r8:") and err == "0" else f"text:{result} err={err}"


def git(*args):
    try:
        return subprocess.run(["git", "-C", REPO, *args], capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return ""


def decode(cell):
    """A cell as readable text: numbers in decimal (shortest round trip), text quoted."""
    tag, _, h = cell.partition(":")
    try:
        if tag in ("i2", "i4", "i8", "ui1"):
            n, width = int(h, 16), 4 * len(h)
            return str(n - (1 << width) if tag != "ui1" and n >> (width - 1) else n) + tag
        if tag == "r8":
            return repr(struct.unpack("<d", struct.pack("<Q", int(h, 16)))[0])
        if tag == "r4":
            x = struct.unpack("<f", struct.pack("<I", int(h, 16)))[0]
            for p in range(1, 10):
                try:
                    if struct.pack("<f", float(f"{x:.{p}g}")) == struct.pack("<f", x):
                        return f"{x:.{p}g}!"
                except OverflowError:
                    pass
            return repr(x) + "!"
        if tag == "date":
            return "#" + repr(struct.unpack("<d", struct.pack("<Q", int(h, 16)))[0]) + "#"
        if tag == "cy":
            n = int(h, 16) - (1 << 64 if int(h, 16) >> 63 else 0)
            return f"{'-' if n < 0 else ''}{abs(n) // 10000}.{abs(n) % 10000:04d}@"
        if tag == "bool":
            return "True" if h == "ffff" else "False"
        if tag == "error":
            return f"Error {int(h, 16)}"
        if tag == "bstr":
            units = bytes.fromhex(h)
            text = b"".join(units[k + 1:k + 2] + units[k:k + 1] for k in range(0, len(units), 2))
            return '"' + text.decode("utf-16-le", "backslashreplace").encode("unicode_escape").decode("ascii") + '"'
    except (ValueError, struct.error):
        pass
    return cell


def show(fn, args, excel, ours):
    """One differing row, readable: the call, Excel's answer and CalcVBA's."""
    def answer(result, err):
        return f"raises {err}" if result == "-" else f"{result} {err}" if result in ("refused", "unreadable") \
            else decode(result)
    call = f"{fn}({', '.join(decode(c) for c in args.split())})"
    return f"{call}: Excel {answer(*excel)}, CalcVBA {answer(*ours)}"


def cmd_judge(report_dir, *opts):
    opts = list(opts)
    write_status = "--status" in opts
    show_rows = "--show" in opts
    bank_dir = opts[opts.index("--bank") + 1] if "--bank" in opts else None
    lane = opts[opts.index("--lane") + 1] if "--lane" in opts else "?"
    inv, by_token = inventory()
    family = {r["name"]: r["family"] for r in inv}
    commit = git("rev-parse", "--short=8", "HEAD") or "?"
    if git("status", "--porcelain", "--untracked-files=no", "--", "crates"):
        commit += "+changes"
    today = datetime.datetime.now(datetime.timezone.utc).date().isoformat()
    stats = {}
    bank = {}
    for name, (rows, answers, meta) in all_sets().items():
        if answers is None:
            continue
        for backend in BACKENDS:
            path = os.path.join(report_dir, f"{name}.{backend}.tsv")
            if not os.path.exists(path):
                continue
            _, ours = read_answers(path)
            counts = {}
            for rid, fn, args in rows:
                if rid not in answers:
                    continue
                head = fn.partition(":")[0]
                key = (by_token.get(fn) or by_token.get(head) or by_token.get(head.removesuffix("="), fn), backend)
                s = stats.setdefault(key, {"rows": 0, "matched": 0, "differing": 0, "refused": 0,
                                           "worst_ulp": 0, "class": "exact", "builds": set()})
                s["rows"] += 1
                s["builds"].add(meta.get("excel_build", "?"))
                excel, mine = answers[rid], ours.get(rid, ("<missing>", ""))
                if "refused" in (excel[0], mine[0]):
                    s["refused"] += 1
                    continue
                cls, ulps = classify(excel, mine)
                if cls == "exact":
                    s["matched"] += 1
                    continue
                s["differing"] += 1
                if CLASSES.index(cls) > CLASSES.index(s["class"]):
                    s["class"] = cls
                if ulps is not None:
                    s["worst_ulp"] = max(s["worst_ulp"], ulps)
                counts[cls] = counts.get(cls, 0) + 1
                if show_rows:
                    print(f"  {rid} {backend} {cls}: {show(fn, args, excel, mine)}")
                bank.setdefault((name, fn), {"meta": meta, "rows": {}})["rows"].setdefault(rid, {
                    "id": rid, "args": [bank_arg(c) for c in args.split()],
                    "expected_bits": bank_result(*excel), "reading": "r0", "backends": {}}
                )["backends"][backend] = bank_result(*mine)
            print(f"{name} {backend}: {len(rows)} rows, differing {sum(counts.values())} {counts or ''}"
                  f" answers digest {answers_digest(rows, ours)} (Excel {answers_digest(rows, answers)})")
    if write_status:
        lines = ["function\tfamily\tbackend\texcel_builds\trows\tmatched\tdiffering\trefused\tworst_ulp\tclass"
                 "\tcalcvba_commit\tlast_run"]
        names = [r["name"] for r in inv] + sorted({k[0] for k in stats} - set(family))
        for fn in names:
            for backend in BACKENDS:
                s = stats.get((fn, backend))
                if not s:
                    lines.append(f"{fn}\t{family.get(fn, '?')}\t{backend}\t-\t0\t0\t0\t0\t-\t-\t-\t-")
                    continue
                cls = s["class"] if s["matched"] + s["differing"] else "-"
                lines.append("\t".join([fn, family.get(fn, "?"), backend, ",".join(sorted(s["builds"])),
                                        str(s["rows"]), str(s["matched"]), str(s["differing"]), str(s["refused"]),
                                        str(s["worst_ulp"]), cls, commit, today]))
        with open(os.path.join(HERE, "status.tsv"), "w", encoding="utf-8", newline="\n") as f:
            f.write("\n".join(lines) + "\n")
        print("status.tsv:", len(lines) - 1, "lines")
    if bank_dir and bank:
        os.makedirs(bank_dir, exist_ok=True)
        stamp = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")
        for (name, fn), entry in sorted(bank.items()):
            meta = entry["meta"]
            for row in entry["rows"].values():
                # calc_func: CalcVBA's answer, or each backend's when VM3 and the JIT differ.
                answers = row.pop("backends")
                values = set(answers.values())
                row["calc_func"] = values.pop() if len(values) == 1 else "text:" + "; ".join(
                    f"{b} {answers[b]}" for b in BACKENDS if b in answers)
            witness = {
                "format": "dnacalc-witness-set/1",
                "function": "VBA." + fn,
                "selection": f"vba-runtime-atlas set {name}: rows where CalcVBA differs from Excel VBA",
                "readings": [{"id": "r0", "source": f"{meta.get('source', '?')} ({lane}, {stamp})",
                              "excel_build": meta.get("excel_build"), "platform": meta.get("platform"),
                              "bitness": meta.get("bitness"), "cpu": meta.get("cpu"),
                              "invocation": {"input_transport": "vba-atlas-probe",
                                             "capture_date": meta.get("capture_date")}}],
                "witnesses": list(entry["rows"].values()),
            }
            # Operators and `$` forms keep files of their own: "<Text" and "=Text", "^" and "+",
            # "Mid" and "Mid$" (each other character as _<hex>).
            safe = "".join(c if c.isascii() and c.isalnum() else f"_{ord(c):02x}" for c in fn)
            path = os.path.join(bank_dir, f"vba-atlas-{name}-{safe}.json")
            with open(path, "w", encoding="utf-8", newline="\n") as f:
                json.dump(witness, f, indent=1)
            print("bank:", path, len(entry["rows"]), "rows")


def answered_count(rows, answers):
    """How many of the set's rows a report answers (the test writes <missing> for the others)."""
    return sum(1 for r in rows if answers.get(r[0], ("<missing>",))[0] != "<missing>")


def cmd_digests(report_dir, *opts):
    """CalcVBA's answers per set and backend as one line each, so two hosts (Linux and Windows)
    compare with one file: <set> <backend> <rows> <answers digest> <answered rows> <rows digest>.
    --against <file> prints the lines that differ from it ("differs"), the pairs where either
    side did not answer every row ("incomplete") or asked other rows ("rows differ"), the sets
    run here that it does not have ("unpaired") and those it has that were not run here
    ("missing"). Only a set and backend that both answered in full over the same rows counts."""
    lines = []
    for name, (rows, _, _) in all_sets().items():
        for backend in BACKENDS:
            path = os.path.join(report_dir, f"{name}.{backend}.tsv")
            if os.path.exists(path):
                _, ours = read_answers(path)
                answered = answered_count(rows, ours)
                if answered < len(rows):
                    print(f"{name} {backend}: {answered} of {len(rows)} rows answered", file=sys.stderr)
                lines.append("\t".join([name, backend, str(len(rows)), answers_digest(rows, ours),
                                        str(answered), rows_digest(rows)]))
    if "--against" not in opts:
        print("\n".join(lines))
        return
    against = opts[list(opts).index("--against") + 1]
    with open(against, encoding="utf-8") as f:
        other = {tuple(l.split("\t")[:2]): l.split("\t") for l in f.read().replace("\r", "").split("\n") if l}
    name = os.path.basename(against)
    out, equal, differ, incomplete, other_rows, unpaired = [], 0, 0, 0, 0, []
    for line in lines:
        here = line.split("\t")
        key = tuple(here[:2])
        if key not in other:
            unpaired.append(key)
            continue
        there = other[key]
        # A line in the four-column format before the answered count says nothing of completeness.
        there_answered = there[4] if len(there) >= 6 else "?"
        if here[4] != here[2] or there_answered != there[2]:
            incomplete += 1
            out.append("incomplete\t" + "\t".join(key) + f"\t{here[4]} of {here[2]} rows answered here,"
                       f" {there_answered} of {there[2]} in {name}")
        elif here[2] != there[2] or here[5] != there[5]:
            other_rows += 1
            out.append("rows differ\t" + "\t".join(key))
        elif here[3] != there[3]:
            differ += 1
            out.append("differs\t" + line)
        else:
            equal += 1
    missing = sorted(set(other) - {tuple(l.split("\t")[:2]) for l in lines})
    out += ["unpaired\t" + "\t".join(k) for k in unpaired] + ["missing\t" + "\t".join(k) for k in missing]
    if out:
        print("\n".join(out))
    print(f"{equal} of {equal + differ} complete paired set/backend digests equal, {differ} differ;"
          f" {incomplete} paired incomplete, {other_rows} paired with other rows;"
          f" {len(unpaired)} run here are not in {name}, {len(missing)} in {name} not run here")


if __name__ == "__main__":
    commands = {"rows": cmd_rows, "spec": cmd_spec, "save": cmd_save, "judge": cmd_judge,
                "score-crt": cmd_score_crt, "digests": cmd_digests}
    if len(sys.argv) < 2 or sys.argv[1] not in commands:
        sys.exit(__doc__)
    commands[sys.argv[1]](*sys.argv[2:])
