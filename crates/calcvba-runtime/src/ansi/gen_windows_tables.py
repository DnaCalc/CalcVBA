"""Writes windows_tables.rs from Microsoft's published best-fit code page tables.

usage:
  python3 -I gen_windows_tables.py <bestfit-dir> <base-dump-dir> windows11_rows.txt > windows_tables.rs

<bestfit-dir> holds bestfit874.txt, bestfit932.txt, ... bestfit1258.txt from
https://www.unicode.org/Public/MAPPINGS/VENDORS/MICSFT/WindowsBestFit/ (each file gives one
Windows code page: MBTABLE and DBCSTABLE for MultiByteToWideChar, WCTABLE for
WideCharToMultiByte with its best-fit entries).

The single-byte pages are written whole. The four double-byte pages are written as the
entries where the WHATWG encoding of the encoding_rs crate (the base the decoder falls back
to) differs from Microsoft's table, as runs (first key, first value, length) of keys and
values that rise together; <base-dump-dir> holds that base, written by
  ANSI_BASE_DUMP=<base-dump-dir> cargo test -p calcvba-runtime --lib -- --ignored dump_double_byte_bases
(one file base<cp>.txt per page). windows11_rows.txt (beside this script) holds the units
Windows 11 writes otherwise than the published WCTABLEs; they are laid over them. The digests
cover the whole tables so made, so `cargo test -p calcvba-runtime ansi` fails if a table, a
patch or the base moves.
"""
import pathlib
import re
import sys

SINGLE = [874, 1250, 1251, 1253, 1254, 1255, 1256, 1257, 1258]
DOUBLE = {932: "SHIFT_JIS", 936: "GBK", 949: "EUC_KR", 950: "BIG5"}


OBSERVED = {}


def read_observed(path):
    for line in pathlib.Path(path).read_text().splitlines():
        if line and not line.startswith("#"):
            cp, unit, code = line.split()
            OBSERVED.setdefault(int(cp), {})[int(unit, 16)] = int(code, 16)


def parse(folder, cp):
    text = (pathlib.Path(folder) / f"bestfit{cp}.txt").read_text(encoding="latin-1")
    single, pairs, wide = {}, {}, {}
    default_unicode, ranges = 0x3F, []
    mode, lead = None, None
    for raw in text.splitlines():
        table = re.match(r"\s*DBCSTABLE\s+\d+\s*;\s*LeadByte\s*=\s*0x([0-9a-fA-F]+)", raw)
        if table:
            mode, lead = "pairs", int(table.group(1), 16)
            continue
        parts = raw.split(";")[0].split()
        if not parts:
            continue
        if "Lead Byte Range" in raw and parts[0].lower().startswith("0x"):
            # A page with two ranges gives the second after the first range's tables.
            ranges.append((int(parts[0], 16), int(parts[1], 16)))
            continue
        key = parts[0].upper()
        if key == "CPINFO":
            default_unicode = int(parts[3], 16)
        elif key in ("MBTABLE", "WCTABLE", "DBCSRANGE"):
            mode = {"MBTABLE": "single", "WCTABLE": "wide", "DBCSRANGE": None}[key]
        elif key in ("CODEPAGE", "ENDCODEPAGE"):
            continue
        elif len(parts) >= 2 and all(part.lower().startswith("0x") for part in parts[:2]):
            first, second = int(parts[0], 16), int(parts[1], 16)
            if mode == "single":
                single[first] = second
            elif mode == "pairs":
                pairs[(lead << 8) | first] = second
            elif mode == "wide":
                wide[first] = second
    leads = [b for low, high in ranges for b in range(low, high + 1)]
    # A double-byte page's MBTABLE leaves out its lead bytes.
    assert len(single) + len(leads) == 256 and not any(b in single for b in leads), cp
    single.update((b, 0) for b in leads)
    assert all(single[b] == b for b in range(0x80)), cp
    assert all(wide.get(u) == u for u in range(0x80)), cp
    assert all((pair & 0xFF) >= 0x40 for pair in pairs), cp
    # Windows 11's own answers stand where the published table has none.
    for unit, code in OBSERVED.get(cp, {}).items():
        assert wide.get(unit, 0x3F) == 0x3F, (cp, unit)
        wide[unit] = code
    return single, pairs, wide, default_unicode, leads


def fnv(data):
    value = 0xCBF29CE484222325
    for byte in data:
        value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return value


def units():
    return (u for u in range(0x10000) if not 0xD800 <= u <= 0xDFFF)


def encode_digest(wide):
    data = bytearray()
    for u in units():
        code = wide.get(u, 0x3F)
        data += bytes([2, code >> 8, code & 0xFF] if code > 0xFF else [1, code])
    return fnv(data)


def rows(values, per_line, form):
    lines = []
    for start in range(0, len(values), per_line):
        lines.append("        " + " ".join(form(v) + "," for v in values[start:start + per_line]))
    return "\n".join(lines)


def runs(entries):
    """Sorted (key, value) pairs as (key, value, length) runs of keys and values rising by one."""
    found = []
    for key, value in entries:
        if found and found[-1][0] + found[-1][2] == key and found[-1][1] + found[-1][2] == value:
            found[-1][2] += 1
        else:
            found.append([key, value, 1])
    return [tuple(run) for run in found]


def base(folder, cp):
    pairs, wide = {}, {}
    for line in (pathlib.Path(folder) / f"base{cp}.txt").read_text().splitlines():
        kind, key, *value = line.split()
        if kind == "DB":
            pairs[int(key, 16)] = [int(unit, 16) for unit in value]
        else:
            wide[int(key, 16)] = int(value[0], 16) if value else None
    return pairs, wide


def main():
    bestfit, dumps = sys.argv[1], sys.argv[2]
    read_observed(sys.argv[3])
    out = [
        "//! Windows ANSI code pages other than 1252, from Microsoft's published best-fit tables",
        "//! and, where Windows 11 writes otherwise, its own answers (windows11_rows.txt).",
        "//! Generated by gen_windows_tables.py (see its header); do not edit by hand.",
        "",
        "use super::{DoubleByte, SingleByte};",
        "",
    ]
    digests = []
    for cp in SINGLE:
        single, _, wide, _, _ = parse(bestfit, cp)
        encode = sorted((u, b) for u, b in wide.items() if u >= 0x80 and b != 0x3F)
        assert all(b <= 0xFF for _, b in encode), cp
        decode_digest = fnv(b"".join(single[b].to_bytes(2, "little") for b in range(256)))
        out += [
            "#[rustfmt::skip]",
            f"pub(super) static CP{cp}: SingleByte = SingleByte {{",
            "    high: [",
            rows([single[b] for b in range(0x80, 0x100)], 8, lambda v: f"0x{v:04X}"),
            "    ],",
            "    encode: &[",
            rows(encode, 6, lambda v: f"(0x{v[0]:04X}, 0x{v[1]:02X})"),
            "    ],",
            "};",
            "",
        ]
        digests.append((cp, decode_digest, encode_digest(wide)))
    for cp, encoding in DOUBLE.items():
        single, pairs, wide, default_unicode, leads = parse(bestfit, cp)
        base_pairs, base_wide = base(dumps, cp)
        decode, data = [], bytearray()
        for b in range(256):
            data += single[b].to_bytes(2, "little")
        for lead in leads:
            for trail in range(0x40, 0x100):
                pair = (lead << 8) | trail
                expected = pairs.get(pair, default_unicode)
                data += expected.to_bytes(2, "little")
                # The decoder reads the default character where the base has no single unit.
                read = base_pairs[pair]
                read = read[0] if len(read) == 1 and read[0] != 0xFFFD else default_unicode
                if read != expected:
                    decode.append((pair, expected))
        encode = [(u, wide.get(u, 0x3F)) for u in units() if base_wide[u] != wide.get(u, 0x3F)]
        ranges, start = [], None
        for b in range(257):
            lead = b in leads
            if lead and start is None:
                start = b
            if not lead and start is not None:
                ranges.append((start, b - 1))
                start = None
        out += [
            "#[rustfmt::skip]",
            f"pub(super) static CP{cp}: DoubleByte = DoubleByte {{",
            f"    base: &encoding_rs::{encoding}_INIT,",
            "    lead_ranges: &[" + ", ".join(f"(0x{low:02X}, 0x{high:02X})" for low, high in ranges) + "],",
            f"    default_unit: 0x{default_unicode:04X},",
            "    single: [",
            rows([single[b] for b in range(256)], 8, lambda v: f"0x{v:04X}"),
            "    ],",
            "    decode: &[",
            rows(runs(decode), 5, lambda v: f"(0x{v[0]:04X}, 0x{v[1]:04X}, {v[2]})"),
            "    ],",
            "    encode: &[",
            rows(runs(encode), 5, lambda v: f"(0x{v[0]:04X}, 0x{v[1]:04X}, {v[2]})"),
            "    ],",
            "};",
            "",
        ]
        digests.append((cp, fnv(data), encode_digest(wide)))
    out += [
        "/// FNV-1a over the whole MBTABLE (with DBCSTABLEs) and WCTABLE of each page, the rows of",
        "/// windows11_rows.txt laid over the latter.",
        "#[cfg(test)]",
        "#[rustfmt::skip]",
        f"pub(super) const DIGESTS: [(u16, u64, u64); {len(digests)}] = [",
    ]
    out += [f"    ({cp}, 0x{decode:016X}, 0x{encode:016X})," for cp, decode, encode in digests]
    out += ["];"]
    print("\n".join(out))


main()
