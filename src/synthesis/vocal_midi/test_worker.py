"""Dependency-free tests for the Python worker's timing and archive helpers.
Run: python -m unittest discover -s src/synthesis/vocal_midi -p test_worker.py
"""
import pathlib
import tempfile
import unittest
import zipfile
from qwen import word_durations, unpack_rosvot, intervals
from types import SimpleNamespace

class WorkerTests(unittest.TestCase):
    def test_word_durations_include_rests(self):
        result = word_durations([{"start":0.2,"end":0.7},{"start":0.8,"end":1.2}], 1.5)
        self.assertEqual(len(result), 5)
        self.assertAlmostEqual(sum(result), 1.5)
        self.assertAlmostEqual(result[0], 0.2)
        self.assertAlmostEqual(result[-1], 0.3)

    def test_tiny_gaps_merged(self):
        result = word_durations([{"start":0.001,"end":0.5},{"start":0.505,"end":0.999}], 1.0)
        self.assertTrue(all(x >= 0.035 for x in result))
        self.assertAlmostEqual(sum(result), 1.0)

    def test_qwen_stamp_container(self):
        result = SimpleNamespace(time_stamps=SimpleNamespace(items=[
            SimpleNamespace(text="你", start_time=0.0, end_time=0.3),
            SimpleNamespace(text="好", start_time=0.29, end_time=0.6),
        ]))
        labels = intervals(result)
        self.assertEqual([x["text"] for x in labels], ["你", "好"])
        self.assertAlmostEqual(labels[1]["start"], 0.3)

    def test_direct_aligner_result(self):
        result = SimpleNamespace(items=[SimpleNamespace(text="歌",start_time=0.1,end_time=0.5)])
        self.assertEqual(intervals(result),[dict(start=0.1,end=0.5,text="歌")])

    def test_archive_rejects_traversal(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d)
            with zipfile.ZipFile(p/"archive.zip","w") as z:
                z.writestr("checkpoints/../../escaped.txt","x")
            (p/"out").mkdir()
            with self.assertRaises(RuntimeError):
                unpack_rosvot(p/"archive.zip",p/"out","checkpoints")
            self.assertFalse((p/"escaped.txt").exists())

    def test_archive_extracts_expected_root(self):
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d)
            with zipfile.ZipFile(p/"archive.zip","w") as z:
                z.writestr("checkpoints/rosvot/model.pt","test")
            (p/"out").mkdir()
            unpack_rosvot(p/"archive.zip",p/"out","checkpoints")
            self.assertEqual((p/"out/rosvot/model.pt").read_text(),"test")

if __name__ == "__main__":
    unittest.main()
