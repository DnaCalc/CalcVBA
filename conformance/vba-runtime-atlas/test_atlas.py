"""Tests of atlas.py's file side. Standard library only:

  python -I conformance/vba-runtime-atlas/test_atlas.py
"""

import contextlib
import importlib.util
import io
import os
import shutil
import sys
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("atlas", os.path.join(HERE, "atlas.py"))
atlas = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(atlas)


def output(*args):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        atlas.cmd_digests(*args)
    return out.getvalue().splitlines()


class DigestsAgainst(unittest.TestCase):
    """`digests <report-dir> --against <file>` with a file that has only some of the sets."""

    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="atlas-digests-")
        self.addCleanup(shutil.rmtree, self.dir)
        rows = [("1", "f", "x")]
        sets = {name: (rows, None, {}) for name in ("a", "b", "c")}
        patcher = mock.patch.object(atlas, "all_sets", return_value=sets)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.report = os.path.join(self.dir, "linux")
        os.mkdir(self.report)
        for name in ("a.vm3", "a.jit", "b.vm3", "c.vm3"):
            with open(os.path.join(self.report, name + ".tsv"), "w", encoding="utf-8") as f:
                f.write("1\tr8:3ff0000000000000\t\n")

    def test_only_digests_in_both_files_count_as_equal(self):
        here = {tuple(l.split("\t")[:2]): l for l in output(self.report)}
        self.assertEqual(sorted(here), [("a", "jit"), ("a", "vm3"), ("b", "vm3"), ("c", "vm3")])
        # Windows ran a.vm3 (same answers) and b.vm3 (other answers) and a set Linux did not;
        # it never ran a.jit or c.vm3.
        fields = here[("b", "vm3")].split("\t")
        b_other = "\t".join(fields[:3] + ["0" * 64] + fields[4:])
        windows = os.path.join(self.dir, "windows.tsv")
        with open(windows, "w", encoding="utf-8") as f:
            f.write("\n".join([here[("a", "vm3")], b_other, "\t".join(["d", "jit", "1", "1" * 64, "1", "2" * 64])]) + "\n")
        lines = output(self.report, "--against", windows)
        self.assertEqual(lines[:-1], [
            "differs\t" + here[("b", "vm3")],
            "unpaired\ta\tjit",
            "unpaired\tc\tvm3",
            "missing\td\tjit",
        ])
        self.assertEqual(lines[-1], "1 of 2 complete paired set/backend digests equal, 1 differ; 0 paired"
                         " incomplete, 0 paired with other rows; 2 run here are not in windows.tsv,"
                         " 1 in windows.tsv not run here")


class DigestsIncomplete(unittest.TestCase):
    """Captures that did not answer every planned row are never counted as equal (cvr1 0249
    finding 9): an empty file and two files that both answer only the same first row."""

    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="atlas-incomplete-")
        self.addCleanup(shutil.rmtree, self.dir)
        self.rows = [("1", "f", "x"), ("2", "f", "y")]
        patcher = mock.patch.object(atlas, "all_sets", return_value={"a": (self.rows, None, {})})
        patcher.start()
        self.addCleanup(patcher.stop)

    def report(self, host, text):
        path = os.path.join(self.dir, host)
        os.mkdir(path)
        with open(os.path.join(path, "a.vm3.tsv"), "w", encoding="utf-8") as f:
            f.write(text)
        return path

    def against(self, here, there):
        other = os.path.join(self.dir, "windows.tsv")
        with open(other, "w", encoding="utf-8") as f:
            f.write("\n".join(output(there)) + "\n")
        return output(here, "--against", other)

    def test_empty_captures_are_incomplete(self):
        lines = self.against(self.report("linux", ""), self.report("windows", ""))
        self.assertEqual(lines, [
            "incomplete\ta\tvm3\t0 of 2 rows answered here, 0 of 2 in windows.tsv",
            "0 of 0 complete paired set/backend digests equal, 0 differ; 1 paired incomplete,"
            " 0 paired with other rows; 0 run here are not in windows.tsv, 0 in windows.tsv not run here",
        ])

    def test_matching_partial_captures_are_incomplete(self):
        partial = "1\tr8:3ff0000000000000\t\n"
        lines = self.against(self.report("linux", partial), self.report("windows", partial))
        self.assertEqual(lines[0], "incomplete\ta\tvm3\t1 of 2 rows answered here, 1 of 2 in windows.tsv")
        self.assertTrue(lines[-1].startswith("0 of 0 complete paired set/backend digests equal"), lines[-1])

    def test_missing_marker_is_not_an_answer(self):
        # The test harness writes <missing> for a row the run did not answer.
        text = "1\tr8:3ff0000000000000\t\n2\t<missing>\n"
        lines = self.against(self.report("linux", text), self.report("windows", text))
        self.assertEqual(lines[0], "incomplete\ta\tvm3\t1 of 2 rows answered here, 1 of 2 in windows.tsv")

    def test_complete_captures_pair(self):
        full = "1\tr8:3ff0000000000000\t\n2\t-\t13\n"
        lines = self.against(self.report("linux", full), self.report("windows", full))
        self.assertEqual(lines, [
            "1 of 1 complete paired set/backend digests equal, 0 differ; 0 paired incomplete,"
            " 0 paired with other rows; 0 run here are not in windows.tsv, 0 in windows.tsv not run here",
        ])

    def test_other_rows_or_an_old_line_do_not_pair(self):
        full = "1\tr8:3ff0000000000000\t\n2\t-\t13\n"
        here = self.report("linux", full)
        line = output(here)[0]
        fields = line.split("\t")
        other = os.path.join(self.dir, "windows.tsv")
        # Another host's rows (its row-set digest differs), then a line without the answered
        # count and row-set digest (the four-column format before cvr1 0249 finding 9).
        for there, want in ((fields[:5] + ["0" * 64], "rows differ\ta\tvm3"),
                            (fields[:4], "incomplete\ta\tvm3\t2 of 2 rows answered here, ? of 2 in windows.tsv")):
            with open(other, "w", encoding="utf-8") as f:
                f.write("\t".join(there) + "\n")
            lines = output(here, "--against", other)
            self.assertEqual(lines[0], want)
            self.assertTrue(lines[-1].startswith("0 of 0 complete paired"), lines[-1])



class JudgeBank(unittest.TestCase):
    """`judge <report-dir> --bank <dir>`: one bank file per set and function, none overwritten."""

    def test_functions_whose_names_differ_only_in_symbols_keep_their_own_files(self):
        work = tempfile.mkdtemp(prefix="atlas-bank-")
        self.addCleanup(shutil.rmtree, work)
        names = ["<Text", "=Text", "^", "+", "-", "Mid", "Mid$"]
        rows = [(str(i), fn, "r8:3ff0000000000000 r8:4000000000000000") for i, fn in enumerate(names, 1)]
        answers = {rid: ("i2:0001", "0") for rid, _, _ in rows}
        sets = {"s": (rows, answers, {"excel_build": "16.0.1"})}
        report = os.path.join(work, "report")
        os.mkdir(report)
        with open(os.path.join(report, "s.vm3.tsv"), "w", encoding="utf-8") as f:
            f.write("".join(f"{rid}\ti2:0000\t0\n" for rid, _, _ in rows))
        bank = os.path.join(work, "bank")
        with mock.patch.object(atlas, "all_sets", return_value=sets), \
                contextlib.redirect_stdout(io.StringIO()):
            atlas.cmd_judge(report, "--bank", bank, "--lane", "test")
        files = sorted(os.listdir(bank))
        self.assertEqual(len(files), len(names), files)
        functions = set()
        for name in files:
            with open(os.path.join(bank, name), encoding="utf-8") as f:
                witness = atlas.json.load(f)
            self.assertEqual(len(witness["witnesses"]), 1, name)
            functions.add(witness["function"])
        self.assertEqual(functions, {"VBA." + fn for fn in names})

if __name__ == "__main__":
    unittest.main()
