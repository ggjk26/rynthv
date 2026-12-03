"""Tests for Python worker timing, archive and signal-processing helpers.
Run: python -m unittest discover -s src/synthesis/vocal_midi -p test_worker.py
"""
import pathlib
import tempfile
import unittest
import zipfile
from qwen import consonant_evidence, word_durations, unpack_rosvot, intervals, center_focus, resolve_ambiguous_pitch, onset_evidence, track_pitch_candidates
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

    def test_center_focus_reduces_asymmetric_leakage(self):
        import numpy as np
        t=np.arange(32000)/16000
        center=.4*np.sin(2*np.pi*440*t)
        side=.4*np.sin(2*np.pi*660*t)
        samples=np.stack([center+side,center-.2*side],axis=1).astype(np.float32)
        raw=center_focus(samples,16000,0)
        out=center_focus(samples,16000,.65)
        amp=lambda x,hz: abs(np.dot(x,np.exp(-2j*np.pi*hz*t)))*2/len(t)
        self.assertEqual(len(out),len(raw))
        self.assertGreater(amp(out,440),.98*amp(raw,440))
        self.assertLess(amp(out,660),.8*amp(raw,660))
        self.assertTrue(np.isfinite(out).all())

    def test_center_focus_preserves_mono(self):
        import numpy as np
        x=np.linspace(-.2,.2,16000,dtype=np.float32)
        np.testing.assert_allclose(center_focus(x[:,None],16000,.65),x,atol=1e-6)

    def test_salience_correction_requires_alternative_evidence(self):
        import numpy as np
        cents=1997.3794084376191+20*np.arange(360)
        hz=10*2**(cents/1200)
        base=int(np.argmin(abs(hz-440)))
        other=int(np.argmin(abs(hz-660)))
        f=np.full(20,hz[base])
        f[8:12]=hz[other]
        c=np.full(20,.9)
        a=np.zeros((20,360))
        a[:,base]=.9
        a[8:12,base]=.75
        a[8:12,other]=.9
        fixed=resolve_ambiguous_pitch(f,c,a,.03)
        np.testing.assert_allclose(fixed[8:12],hz[base],rtol=.001)
        a[8:12,base]=.1
        np.testing.assert_array_equal(resolve_ambiguous_pitch(f,c,a,.03),f)

    def test_salience_keeps_sustained_leap(self):
        import numpy as np
        cents=1997.3794084376191+20*np.arange(360)
        hz=10*2**(cents/1200)
        base=int(np.argmin(abs(hz-440)))
        other=int(np.argmin(abs(hz-660)))
        f=np.full(40,hz[base]);f[10:30]=hz[other]
        a=np.zeros((40,360));a[:,base]=.75;a[10:30,other]=.9
        np.testing.assert_array_equal(resolve_ambiguous_pitch(f,np.full(40,.9),a,.03),f)

    def test_candidate_tracking_reduces_competing_pitch_switches(self):
        import numpy as np
        grid=10*2**((1997.3794084376191+20*np.arange(360))/1200)
        base=int(np.argmin(abs(grid-440)));other=int(np.argmin(abs(grid-660)))
        f=np.full(40,grid[base]);f[10:15]=grid[other];f[19:23]=grid[other]
        a=np.zeros((40,360));a[:,base]=.9
        for j in [*range(10,15),*range(19,23)]:
            a[j,base]=.83;a[j,other]=.9
        out=track_pitch_candidates(f,np.full(40,.9),a,np.ones(40,dtype=bool),np.zeros(40),.03)
        np.testing.assert_allclose(out,grid[base],rtol=.001)
        a[10:15,base]=.1
        out=track_pitch_candidates(f,np.full(40,.9),a,np.ones(40,dtype=bool),np.zeros(40),.03)
        np.testing.assert_allclose(out[10:15],grid[other],rtol=.001)

    def test_candidate_tracking_preserves_long_change_and_restarts_at_gap(self):
        import numpy as np
        grid=10*2**((1997.3794084376191+20*np.arange(360))/1200)
        base=int(np.argmin(abs(grid-440)));other=int(np.argmin(abs(grid-660)))
        f=np.full(60,grid[base]);f[20:50]=grid[other]
        a=np.zeros((60,360));a[:,base]=.9;a[20:50,base]=.75;a[20:50,other]=.9
        valid=np.ones(60,dtype=bool);valid[19]=False;valid[50]=False
        out=track_pitch_candidates(f,np.full(60,.9),a,valid,np.zeros(60),.03)
        np.testing.assert_allclose(out[20:50],grid[other],rtol=.001)

    def test_reattack_evidence_distinguishes_sustained_tone(self):
        import numpy as np
        t=np.arange(16000)/16000
        x=(.4*np.sin(2*np.pi*440*t)).astype(np.float32)
        self.assertLess(float(onset_evidence(x,100).max()),.5)
        x[7520:8000]*=.02
        self.assertGreater(float(onset_evidence(x,100)[44:55].max()),.6)

    def test_consonant_evidence_rejects_silence_and_low_tone(self):
        import numpy as np
        t=np.arange(16000)/16000
        low=.2*np.sin(2*np.pi*440*t)
        high=.2*np.sin(2*np.pi*3500*t)
        self.assertLess(float(consonant_evidence(low,100)[5:-5].max()),.05)
        self.assertGreater(float(consonant_evidence(high,100)[5:-5].min()),.8)
        self.assertEqual(float(consonant_evidence(np.zeros(16000),100).max()),0.0)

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
