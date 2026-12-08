"""Tests for Python worker timing, archive and signal-processing helpers.
Run: python -m unittest discover -s src/synthesis/vocal_midi -p test_worker.py
"""
import pathlib
import tempfile
import unittest
import zipfile
from qwen import consonant_evidence, word_durations, unpack_rosvot, intervals, center_focus, resolve_ambiguous_pitch, onset_evidence, track_pitch_candidates, pitch_lattice, decode_pitch_lattice, weak_decay_mask, lyric_support, harmonic_support
from types import SimpleNamespace
from tifa_bridge import validate_manifest
from slicing import plan_slices, merge_labels
from lyrics_match import assign_reference,stitch_reference

class WorkerTests(unittest.TestCase):
    def test_japanese_slice_grouping_preserves_measured_syllables(self):
        def label(a,b,text):return dict(start=a,end=b,text=text)
        parts=[(0,160000,0,164000,[label(9.85,10.15,"きみ")]),
               (160000,320000,156000,320000,[label(.10,.25,"キ"),label(.25,.40,"ミ"),label(.50,.65,"み")])]
        result=merge_labels(parts,320000)
        self.assertEqual([x["text"] for x in result],["キ","ミ","み"])
        self.assertAlmostEqual(result[0]["start"],9.85)
        self.assertAlmostEqual(result[1]["start"],10.0)
        self.assertAlmostEqual(result[2]["start"],10.25)
    def test_japanese_reference_recovers_interior_omission(self):
        # Unique surrounding characters restore a missing kana through
        # reference alignment; do not synthesize timestamps in this step.
        ref="君の声を聞いて明日へ進む"
        labels=[dict(text="君の声をいて",part=0),dict(text="明日へ進む",part=1)]
        assigned,anchors,edits=assign_reference(ref,labels,2,"Japanese")
        self.assertEqual(assigned,{0:"君の声を聞いて",1:"明日へ進む"})
        self.assertEqual(edits,1)
    def test_japanese_kana_scripts_and_chinese_tokenization(self):
        ref="きみのこえ"
        assigned,_,edits=assign_reference(ref,[dict(text="キミノコエ",part=0)],1,"Japanese")
        self.assertEqual(assigned,{0:ref})
        self.assertEqual(edits,0)
        ref="今天一起唱歌"
        assigned,_,_=assign_reference(ref,[dict(text="今天",part=0),dict(text="一起唱歌",part=1)],2,"Chinese")
        self.assertEqual(assigned,{0:"今天",1:"一起唱歌"})
    def test_japanese_mora_boundary_is_rejected(self):
        with self.assertRaisesRegex(ValueError,"mora"):
            assign_reference("きゃくのこえ",[dict(text="き",part=0),dict(text="ゃくのこえ",part=1)],2,"Japanese")

    def test_synthetic_octave_filter_keeps_only_supported_octaves(self):
        import numpy as np
        import qwen
        hz=np.array([[440., 493.88, 220., 880.], [330., 392., 0., 0.], [0., 0., 0., 0.]], dtype=np.float32)
        salience=np.array([[1., .95, .85, .8], [1., .95, 0., 0.], [0., 0., 0., 0.]], dtype=np.float32)
        qwen.restrict_synthetic_octaves(hz,salience)
        np.testing.assert_allclose(hz[0], [440., 220., 880., 0.])
        np.testing.assert_allclose(salience[0], [1., .85, .8, 0.])
        np.testing.assert_allclose(hz[1], [330., 0., 0., 0.])
        self.assertFalse(np.any(hz[2]))

    def test_downloader_does_not_require_inference_python(self):
        import qwen
        from unittest.mock import patch, Mock
        for action in qwen.DOWNLOAD_ACTIONS:
            with patch.object(qwen.sys, "version_info", (3, 14, 0)):
                qwen.check_downloader_python()
        with patch.object(qwen.sys, "version_info", (3, 14, 0)), \
             patch.object(qwen.sys, "argv", ["qwen.py", "download", "test", "target"]), \
             patch.object(qwen, "download") as download, \
             patch.object(qwen, "check_python", side_effect=AssertionError("inference guard")):
            qwen.main()
            download.assert_called_once_with("test", "target")
        with patch.object(qwen.sys, "version_info", (3, 14, 0)), \
             patch.object(qwen.sys, "argv", ["qwen.py", "transcribe"]):
            with self.assertRaisesRegex(RuntimeError, "Incompatible Python"):
                qwen.main()

    def test_python_version_guard_reports_selected_interpreter(self):
        import qwen
        from unittest.mock import patch
        for version in [(3, 10, 0), (3, 12, 0), (3, 13, 0)]:
            with patch.object(qwen.sys, "version_info", version):
                qwen.check_python()
        for version in [(3, 9, 0), (3, 14, 0)]:
            with patch.object(qwen.sys, "version_info", version), patch.object(qwen.sys, "executable", "test-python"):
                with self.assertRaisesRegex(RuntimeError, r"Incompatible Python .*test-python"):
                    qwen.check_python()

    def test_qwen_components_independently_reused(self):
        import qwen
        from unittest.mock import patch, Mock
        asr, aligner=object(),object()
        a,b=Mock(return_value=asr),Mock(return_value=aligner)
        with patch.object(qwen,"_RESIDENT",True), patch.object(qwen,"_QWEN_SLOTS",{}):
            self.assertIs(qwen.qwen_component("asr",("asr",),"cpu",a),asr)
            self.assertIs(qwen.qwen_component("aligner",("aligner",),"cpu",b),aligner)
            self.assertIs(qwen.qwen_component("aligner",("aligner",),"cpu",b),aligner)
            a.assert_called_once()
            b.assert_called_once()
            with self.assertRaisesRegex(RuntimeError,"identity changed"):
                qwen.qwen_component("aligner",("different",),"cpu",b)

    def test_batch_retry_preserves_order_and_does_not_hide_other_errors(self):
        import qwen
        from unittest.mock import Mock
        class OOM(RuntimeError):
            pass
        torch=SimpleNamespace(cuda=SimpleNamespace(OutOfMemoryError=OOM,empty_cache=Mock()))
        batches=[]
        def invoke(items):
            batches.append(list(items))
            if len(items)>2:
                raise OOM("mock GPU allocation")
            return [x*10 for x in items]
        self.assertEqual(qwen.qwen_batch_call(torch,4,[1,2,3,4,5],invoke),[10,20,30,40,50])
        self.assertEqual(batches,[[1,2,3,4],[1,2],[3,4],[5]])
        torch.cuda.empty_cache.assert_called_once()
        with self.assertRaisesRegex(ValueError,"real error"):
            qwen.qwen_batch_call(torch,2,[1,2],lambda _: (_ for _ in ()).throw(ValueError("real error")))
        with self.assertRaisesRegex(RuntimeError,"result count"):
            qwen.qwen_batch_call(torch,2,[1,2],lambda _: [1])

    def test_resident_slot_reuses_factory_and_rejects_changed_identity(self):
        import qwen
        from unittest.mock import patch, Mock
        model = object()
        factory = Mock(return_value=model)
        with patch.object(qwen, "_RESIDENT", True), patch.object(qwen, "_MODEL_SLOT", None):
            self.assertIs(qwen.load_model("align_text", ("model",), "cpu", factory), model)
            self.assertIs(qwen.load_model("align_text", ("model",), "cpu", factory), model)
            factory.assert_called_once()
            with self.assertRaisesRegex(RuntimeError, "identity changed"):
                qwen.load_model("align_text", ("other",), "cpu", factory)

    def test_resident_restore_does_not_move_entire_demucs_ensemble(self):
        import qwen
        from unittest.mock import patch, Mock
        model = object()
        factory = Mock()
        key = ("demucs", ("root", "htdemucs_ft"), "cuda:0")
        with patch.object(qwen, "_RESIDENT", True), patch.object(qwen, "_MODEL_SLOT", (key, model, True)), patch.object(qwen, "move_modules") as move:
            self.assertIs(qwen.load_model("demucs", key[1], key[2], factory), model)
            move.assert_not_called()
            factory.assert_not_called()
            self.assertFalse(qwen._MODEL_SLOT[2])

    def test_resident_restore_failure_is_distinct_from_inference_error(self):
        import qwen
        from unittest.mock import patch, Mock
        model = SimpleNamespace(model=object())
        key = ("align_text", ("model",), "cuda:0")
        with patch.object(qwen, "_RESIDENT", True), patch.object(qwen, "_MODEL_SLOT", (key, model, True)), patch.object(qwen, "move_modules", side_effect=RuntimeError("move failed")):
            with self.assertRaises(qwen.ResidentRestoreError):
                qwen.load_model("align_text", key[1], key[2], Mock())

    def test_resident_parking_refuses_hooks_and_low_ram(self):
        import qwen
        from unittest.mock import patch
        plain = SimpleNamespace(modules=lambda: [])
        hooked = SimpleNamespace(modules=lambda: [SimpleNamespace(_hf_hook=object())])
        self.assertTrue(qwen.movable_modules([plain]))
        self.assertFalse(qwen.movable_modules([hooked]))
        plain.hf_device_map={"a":"cuda:0","b":"cpu"}
        self.assertFalse(qwen.movable_modules([plain]))
        key=("align_text", ("model",), "cpu")
        with patch.object(qwen, "_MODEL_SLOT", (key, object(), False)):
            with patch.object(qwen, "host_available_bytes", return_value=128*1024**2):
                self.assertFalse(qwen.park_model())
            with patch.object(qwen, "host_available_bytes", return_value=4*1024**3):
                self.assertTrue(qwen.park_model())

    def test_resident_protocol_reuses_process_and_terminates_on_failure(self):
        import json
        import subprocess
        import sys
        import time
        import uuid
        # Exercise real pipe and atomic completion, without model downloads.
        script = """
import pathlib, sys, qwen
loads = 0
def factory():
    global loads
    loads += 1
    return object()
def fake(action):
    if action == "fail":
        raise RuntimeError("mock inference failed")
    qwen.load_model("align_text", ("fake",), "cpu", factory)
    pathlib.Path(sys.argv[1], "loads.txt").write_text(str(loads))
qwen.transcribe = fake
qwen.host_available_bytes = lambda: 4*1024**3
qwen.resident_loop(sys.argv[1], 5)
"""
        with tempfile.TemporaryDirectory() as tmp:
            folder = pathlib.Path(tmp)
            log = folder/"log"
            with log.open("wb") as out:
                proc = subprocess.Popen([sys.executable, "-u", "-c", script, tmp],
                    cwd=pathlib.Path(__file__).resolve().parent, stdin=subprocess.PIPE,
                    stdout=out, stderr=subprocess.STDOUT)
                try:
                    def job(action):
                        ident=str(uuid.uuid4())
                        (folder/"result.json").unlink(missing_ok=True)
                        request=json.dumps({"id":ident,"args":["transcribe",action]})+"\n"
                        proc.stdin.write(request.encode())
                        proc.stdin.flush()
                        deadline=time.monotonic()+10
                        while time.monotonic()<deadline:
                            result=folder/"result.json"
                            if result.exists():
                                reply=json.loads(result.read_text())
                                if reply["id"]==ident:
                                    return reply
                            time.sleep(.02)
                        self.fail("resident worker did not reply")
                    self.assertTrue(job("first")["reusable"])
                    self.assertTrue(job("second")["success"])
                    self.assertEqual((folder/"loads.txt").read_text(),"1")
                    reply=job("fail")
                    self.assertFalse(reply["success"])
                    self.assertFalse(reply["retry_cold"])
                    self.assertFalse(reply["reusable"])
                    proc.wait(timeout=5)
                finally:
                    if proc.poll() is None:
                        proc.kill()
                    proc.wait(timeout=5)
                    proc.stdin.close()

    def test_weak_octave_candidates_require_bracket_and_no_attack(self):
        import numpy as np
        from qwen import prune_weak_octaves
        hz=np.zeros((16,4),np.float32)
        rel=np.zeros_like(hz)
        hz[:,0]=220
        rel[:,0]=1
        hz[6:9,0]=440
        hz[6:9,1]=220
        rel[6:9,1]=.60
        onsets=np.zeros(16,np.float32)
        a,b=hz.copy(),rel.copy()
        prune_weak_octaves(a,b,onsets)
        self.assertTrue(np.all(a[6:9,1]==220))
        onsets[6]=.9
        prune_weak_octaves(hz,rel,onsets)
        self.assertTrue(np.all(hz[6:9,1]==0))

    def test_weak_tail_preserves_only_bounded_contiguous_observation(self):
        import numpy as np
        from qwen import protect_pitch_tails
        f=np.full(20,220.,np.float32)
        c=np.full(20,.05,np.float32)
        c[:2]=.30
        rejected=np.ones(20,dtype=bool)
        rejected[:2]=False
        onsets=np.zeros(20,np.float32)
        out=protect_pitch_tails(rejected,f,c,onsets,.03)
        self.assertFalse(out[13])
        self.assertTrue(out[14])
        f[5]=np.nan
        out=protect_pitch_tails(rejected,f,c,onsets,.03)
        self.assertTrue(out[5:].all())

    def test_optional_download_metadata_falls_back_to_selected_location(self):
        import qwen
        from unittest.mock import Mock, patch
        import sys
        api=SimpleNamespace(model_info=Mock(side_effect=TypeError("older client")))
        snapshot=Mock(return_value="local-snapshot")
        hub=SimpleNamespace(HfApi=lambda:api,snapshot_download=snapshot)
        with tempfile.TemporaryDirectory() as tmp, patch.dict(sys.modules,{"huggingface_hub":hub}):
            self.assertEqual(qwen.tracked_snapshot("Qwen/test",pathlib.Path(tmp),["*.json"]),"local-snapshot")
            snapshot.assert_called_once_with(repo_id="Qwen/test",allow_patterns=["*.json"],max_workers=4,local_dir=tmp)

    def test_converted_asr_manifest_alignment_preserves_slice_offsets(self):
        import json
        import sys
        import contextlib
        import numpy as np
        import qwen
        from unittest.mock import Mock, patch
        from types import ModuleType
        # Exercise the actual integration functions with deterministic
        # substitutes for expensive third-party models and audio IO.
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp)
            runtime=root/"inference/qwen3asr_dml/runtime.py"
            runtime.parent.mkdir(parents=True)
            runtime.touch()
            manifest=root/"parts.json"
            output=root/"labels.json"
            mono=np.ones(32000,dtype=np.float32)
            asr=SimpleNamespace(encoder_provider_name="CPU",decoder_backend="test",
                                transcribe=Mock(side_effect=[SimpleNamespace(text="one"),SimpleNamespace(text="two")]),
                                shutdown=Mock())
            converted=ModuleType("inference.qwen3asr_dml.runtime")
            converted.Qwen3ASRDmlModel=SimpleNamespace(from_model_path=Mock(return_value=asr))
            fake_sf=SimpleNamespace(write=Mock())
            modules={"inference":ModuleType("inference"),"inference.qwen3asr_dml":ModuleType("inference.qwen3asr_dml"),
                     "inference.qwen3asr_dml.runtime":converted,"soundfile":fake_sf}
            aligner=SimpleNamespace(align=Mock(side_effect=[[SimpleNamespace(items=[SimpleNamespace(text="one",start_time=.1,end_time=.4)])],
                                                         [SimpleNamespace(items=[SimpleNamespace(text="two",start_time=.2,end_time=.6)])]]))
            modules["qwen_asr"]=SimpleNamespace(Qwen3ForcedAligner=SimpleNamespace(from_pretrained=Mock(return_value=aligner)))
            with patch.dict(sys.modules,modules), patch.object(qwen,"read_mono_16k",return_value=mono), patch("slicing.plan_slices",return_value=[(0,16000,"test"),(16000,32000,"test")]), patch.object(sys,"path",list(sys.path)), patch.dict(qwen.os.environ):
                qwen.converted_transcribe(str(root),"model","audio",str(manifest),"cpu","English","2","22")
                asr.shutdown.assert_called_once()
                self.assertEqual([p["text"] for p in json.loads(manifest.read_text())],["one","two"])
                with patch.object(qwen,"device_info",return_value=(SimpleNamespace(inference_mode=contextlib.nullcontext),"cpu",None)):
                    qwen.align_converted("aligner","audio",str(manifest),str(output),"cpu","English")
                labels=json.loads(output.read_text())
                self.assertEqual([p["text"] for p in labels],["one","two"])
                self.assertAlmostEqual(labels[1]["start"],1.2)
                self.assertAlmostEqual(labels[1]["end"],1.6)

    def test_download_retry_only_transient(self):
        from qwen import retry_download, transient_download_error
        attempts, waits = [], []
        def fetch():
            attempts.append(1)
            if len(attempts) < 3:
                raise TimeoutError("temporary")
            return "ok"
        self.assertEqual(retry_download(fetch, waits.append), "ok")
        self.assertEqual(len(attempts), 3)
        self.assertEqual(waits, [2, 4])
        self.assertFalse(transient_download_error(PermissionError("denied")))
        for status, expected in [(401, False), (404, False), (429, True), (503, True)]:
            e = RuntimeError("HTTP")
            e.response = SimpleNamespace(status_code=status)
            self.assertEqual(transient_download_error(e), expected)
        with self.assertRaises(PermissionError):
            retry_download(lambda: (_ for _ in ()).throw(PermissionError("disk")), waits.append)
        self.assertEqual(waits, [2, 4])

    def test_slicing_prefers_joint_quiet_unvoiced_gap(self):
        import numpy as np
        x=np.full(40*16000,.1,dtype=np.float32)
        x[15*16000:16*16000]=0
        voiced=np.ones(4000,dtype=bool);voiced[1500:1600]=False
        parts=plan_slices(x,voiced,8,22)
        self.assertTrue(15*16000<=parts[0][1]<=16*16000)
        self.assertEqual(parts[0][2],"quiet-unvoiced")
        self.assertEqual(parts[0][0],0)
        self.assertEqual(parts[-1][1],len(x))
        self.assertTrue(all(a[1]==b[0] for a,b in zip(parts,parts[1:])))
        self.assertTrue(all(0<b-a<=22*16000 for a,b,_ in parts))

    def test_slicing_keeps_short_tail_and_continuous_voice(self):
        import numpy as np
        for seconds in (0.2,22.01,25,47,90):
            x=np.full(round(seconds*16000),.1,dtype=np.float32)
            parts=plan_slices(x,np.ones((len(x)+159)//160,dtype=bool),8,22)
            self.assertEqual(sum(b-a for a,b,_ in parts),len(x))
            self.assertTrue(all(0<b-a<=22*16000 for a,b,_ in parts))
            self.assertTrue(all(a[1]==b[0] for a,b in zip(parts,parts[1:])))
        with self.assertRaises(ValueError):
            plan_slices(np.ones(16000),np.ones(20,dtype=bool))

    def test_sliced_labels_keep_absolute_time_and_repeat_words(self):
        def label(a,b,text):return dict(start=a,end=b,text=text)
        parts=[(0,160000,0,164000,[label(9.5,9.8,"go"),label(9.8,10.1,"now")]),
               (160000,320000,156000,320000,[label(.05,.35,"now"),label(.5,.8,"go"),label(.9,1.1,"go")])]
        result=merge_labels(parts,320000)
        self.assertEqual([r["text"] for r in result],["go","now","go","go"])
        self.assertAlmostEqual(result[2]["start"],10.25)
        self.assertTrue(all(a["end"]<=b["start"] for a,b in zip(result,result[1:])))

    def test_boundary_matching_recovers_two_non_owned_observations(self):
        def label(a,b,text):return dict(start=a,end=b,text=text)
        parts=[(0,160000,0,164000,[label(9.97,10.13,"hello")]),
               (160000,320000,156000,320000,[label(.10,.33,"Hello")])]
        result=merge_labels(parts,320000)
        self.assertEqual(len(result),1)
        self.assertEqual(result[0]["text"].casefold(),"hello")

    def test_boundary_matching_keeps_distinct_repeated_words(self):
        def label(a,b,text):return dict(start=a,end=b,text=text)
        parts=[(0,160000,0,164000,[label(9.65,9.85,"go"),label(9.90,10.08,"go")]),
               (160000,320000,156000,320000,[label(.15,.33,"go"),label(.36,.55,"go")])]
        result=merge_labels(parts,320000)
        self.assertEqual([r["text"] for r in result],["go","go","go"])

    def test_reference_matches_repeated_chorus_in_global_order(self):
        text="we go home tonight we go home tonight"
        labels=[dict(text=w,part=i//4) for i,w in enumerate(text.split())]
        assigned,anchors,edits=assign_reference(text,labels,2)
        self.assertEqual(assigned,{0:"we go home tonight",1:"we go home tonight"})
        self.assertEqual(anchors,8)
        self.assertEqual(edits,0)

    def test_reference_restores_missed_word_inside_slice(self):
        text="we will go home tonight then sing again"
        labels=[dict(text=w,part=p) for p,chunk in enumerate(["we go home tonight","then sing again"]) for w in chunk.split()]
        assigned,anchors,edits=assign_reference(text,labels,2)
        self.assertEqual(assigned[0],"we will go home tonight")
        self.assertEqual(edits,1)

    def test_reference_rejects_uncertain_cut_and_ambiguous_repeat(self):
        labels=[dict(text=w,part=p) for p,chunk in enumerate(["we go","home tonight again"]) for w in chunk.split()]
        with self.assertRaises(ValueError):
            assign_reference("we go back home tonight again",labels,2)
        with self.assertRaises(ValueError):
            assign_reference("go go go go go", [dict(text="go",part=0)]*4,1)

    def test_reference_stitch_uses_measured_time_and_keeps_repetitions(self):
        def label(a,b,text):return dict(start=a,end=b,text=text)
        parts=[(0,160000,0,164000,[]),(160000,320000,156000,320000,[])]
        assigned={0:"go now",1:"go now"}
        aligned={0:[label(1,1.2,"go"),label(9.7,9.9,"now")],
                 1:[label(.4,.6,"go"),label(.7,.9,"now")]}
        result=stitch_reference(parts,assigned,aligned,320000)
        self.assertEqual([r["text"] for r in result],["go","now","go","now"])
        self.assertAlmostEqual(result[2]["start"],10.15)
        with self.assertRaises(ValueError):
            stitch_reference(parts,assigned,{0:aligned[0],1:aligned[1][:1]},320000)

    def test_tifa_manifest_keeps_silence_and_absolute_offsets(self):
        parts=[dict(start=0,end=16000,text="go"),dict(start=16000,end=32000,text=""),dict(start=32000,end=48000,text="home")]
        self.assertEqual(validate_manifest(parts,48000),parts)
        with self.assertRaises(ValueError):
            validate_manifest([parts[0],parts[2]],48000)
        with self.assertRaises(ValueError):
            validate_manifest(parts,48001)
        with self.assertRaises(ValueError):
            validate_manifest([dict(start=0,end=31*16000,text="go")],31*16000)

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

    def test_global_lattice_preserves_continuity_across_chunk_boundary(self):
        import numpy as np
        grid=10*2**((1997.3794084376191+20*np.arange(360))/1200)
        a=int(np.argmin(abs(grid-440)));b=int(np.argmin(abs(grid-660)))
        f=np.full(60,grid[a]);f[28:34]=grid[b]
        c=np.full(60,.9);s=np.zeros((60,360));s[:,a]=.9
        s[28:34,a]=.86;s[28:34,b]=.9
        chunks=[pitch_lattice(f[x:y],c[x:y],s[x:y],np.ones(y-x,dtype=bool),.03) for x,y in [(0,30),(30,60)]]
        h=np.concatenate([x[0] for x in chunks]);r=np.concatenate([x[1] for x in chunks])
        whole=decode_pitch_lattice(h,r,np.zeros(60))
        np.testing.assert_allclose(whole,grid[a],rtol=.001)
        h[30]=0;r[30]=0
        self.assertTrue(np.isnan(decode_pitch_lattice(h,r,np.zeros(60))[30]))

    def test_harmonic_support_is_bounded_and_requires_candidates(self):
        import numpy as np
        t=np.arange(16000)/16000
        mono=(.5*np.sin(2*np.pi*440*t)+.2*np.sin(2*np.pi*880*t)+.1*np.sin(2*np.pi*1320*t)).astype(np.float32)
        h=np.zeros((100,4),dtype=np.float32);h[:,0]=440
        h[30:70,1]=650
        score=harmonic_support(mono,h)
        self.assertTrue(np.isfinite(score).all())
        self.assertTrue(((score>=0)&(score<=1)).all())
        self.assertFalse(score[:30].any())
        self.assertGreater(float(score[35:65,0].mean()),float(score[35:65,1].mean()))
        h[40,1]=60
        self.assertFalse(harmonic_support(mono,h)[40].any())

    def test_harmonic_support_cannot_create_pitch_or_bridge_silence(self):
        import numpy as np
        h=np.zeros((30,4),dtype=np.float32);h[:10,0]=440;h[20:,0]=660
        r=(h>0).astype(np.float32)
        out=decode_pitch_lattice(h,r,np.zeros(30),np.ones_like(h))
        np.testing.assert_allclose(out[:10],440)
        np.testing.assert_allclose(out[20:],660)
        self.assertTrue(np.isnan(out[10:20]).all())

    def test_weak_decay_preserves_quiet_singing_and_lyrics(self):
        import numpy as np
        e=np.r_[np.ones(30),np.geomspace(1,.001,30),np.full(40,.001)]
        c=np.full(100,.05);onsets=np.zeros(100);protected=np.zeros(100,dtype=bool)
        rejected=weak_decay_mask(e,c,onsets,protected,.03)
        self.assertTrue(rejected[30:60].any())
        self.assertFalse(rejected[:30].any())
        self.assertFalse(rejected[75:].any())
        protected[30:65]=True
        self.assertFalse(weak_decay_mask(e,c,onsets,protected,.03)[30:65].any())
        self.assertFalse(weak_decay_mask(e,np.full(100,.9),onsets,protected,.03).any())
        self.assertFalse(weak_decay_mask(np.full(100,.001),c,onsets,np.zeros(100,dtype=bool),.03).any())

    def test_lyric_support_is_bounded_and_padded(self):
        import numpy as np
        with tempfile.TemporaryDirectory() as d:
            p=pathlib.Path(d)/"labels.json"
            p.write_text('[{"start":0.3,"end":0.5,"text":"a"}]',encoding="utf-8")
            m=lyric_support(p,100)
            self.assertTrue(m[22:62].all())
            self.assertFalse(m[:22].any())
            self.assertFalse(m[62:].any())
            self.assertFalse(lyric_support("",100).any())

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
