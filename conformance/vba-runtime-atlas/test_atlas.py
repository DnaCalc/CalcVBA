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
        b_other = here[("b", "vm3")].rsplit("\t", 1)[0] + "\t" + "0" * 64
        windows = os.path.join(self.dir, "windows.tsv")
        with open(windows, "w", encoding="utf-8") as f:
            f.write("\n".join([here[("a", "vm3")], b_other, "d\tjit\t1\t" + "1" * 64]) + "\n")
        lines = output(self.report, "--against", windows)
        self.assertEqual(lines[:-1], [
            "differs\t" + here[("b", "vm3")],
            "unpaired\ta\tjit",
            "unpaired\tc\tvm3",
            "missing\td\tjit",
        ])
        self.assertEqual(lines[-1], "1 of 2 paired set/backend digests equal, 1 differ;"
                         " 2 run here are not in windows.tsv, 1 in windows.tsv not run here")


if __name__ == "__main__":
    unittest.main()
