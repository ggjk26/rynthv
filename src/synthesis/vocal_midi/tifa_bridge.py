"""Adapter to a user-selected local Vocal2Midi TiFA checkout.
No download, no ForcedAligner, no bundled upstream code or models.
"""
import json
import math
import pathlib
import sys
import os

GRAPH_NAMES=("spectrogram","prepare","score","select","model")
LANGUAGES={"English":"en","Chinese":"zh","Japanese":"ja"}

def validate_manifest(parts,count):
    if not isinstance(parts,list) or not parts or len(parts)>500:
        raise ValueError("Invalid TiFA slice manifest")
    cursor=0
    for part in parts:
        a,b=part["start"],part["end"]
        text=part["text"]
        if type(a) is not int or type(b) is not int or a!=cursor or not a<b<=count or b-a>30*16000:
            raise ValueError("Invalid or noncontiguous TiFA slice")
        if not isinstance(text,str) or len(text.encode("utf-8"))>16384 or "\x00" in text:
            raise ValueError("Invalid TiFA slice text")
        cursor=b
    if cursor!=count:
        raise ValueError("TiFA manifest does not cover source audio")
    return parts

def load_model(root,model_dir,device):
    root=pathlib.Path(root).resolve()
    model_dir=pathlib.Path(model_dir).resolve()
    if not (root/"inference/TiFA/aligner.py").is_file():
        raise FileNotFoundError("Select the Vocal2Midi source checkout")
    required=["config.json","vocabulary.json",*(x+".onnx" for x in GRAPH_NAMES)]
    if any(not (model_dir/x).is_file() for x in required):
        raise FileNotFoundError("Incomplete TiFA ONNX model bundle")
    os.environ["HF_HUB_OFFLINE"]="1"
    os.environ["TRANSFORMERS_OFFLINE"]="1"
    sys.path.insert(0,str(root))
    import onnxruntime as ort
    from inference.TiFA import runtime
    # The inspected upstream revision aliases 'cuda' to DirectML.
    # Override only the in-process resolver for an explicitly requested
    # CUDA provider; do not modify the user's checkout.
    if device=="cuda":
        if "CUDAExecutionProvider" not in ort.get_available_providers():
            raise RuntimeError("TiFA CUDA requested but CUDAExecutionProvider is unavailable")
        runtime.resolve_onnx_providers=lambda *args,**kwargs:("cuda",["CUDAExecutionProvider","CPUExecutionProvider"])
    elif device not in ("cpu","dml"):
        raise ValueError("Unknown TiFA execution provider")
    model=runtime.load_tifa_model(model_dir,device=device,use_cache=False)
    expected={"cpu":"CPUExecutionProvider","dml":"DmlExecutionProvider","cuda":"CUDAExecutionProvider"}[device]
    for name in GRAPH_NAMES:
        providers=model.sessions[name].get_providers()
        if not providers or providers[0]!=expected:
            raise RuntimeError(f"TiFA graph {name}: requested {expected}, actual {providers}")
    print("TiFA provider:",expected,flush=True)
    return model

def probe(root,model_dir,device):
    model=load_model(root,model_dir,device)
    from inference.TiFA.g2p_pipeline import build_g2p_pipeline
    build_g2p_pipeline(model.model_dir)
    print("TiFA five graphs and G2P pipeline loaded; inference not yet tested",flush=True)

def align(root,model_dir,device,language,audio,manifest,output):
    if language not in LANGUAGES:
        raise ValueError("TiFA requires explicit English, Chinese or Japanese")
    import numpy as np
    import soundfile as sf
    import tempfile
    from qwen import read_mono_16k
    mono=read_mono_16k(audio)
    data=pathlib.Path(manifest).read_bytes()
    if len(data)>4*1024*1024:
        raise ValueError("TiFA manifest exceeds 4 MiB")
    parts=validate_manifest(json.loads(data),len(mono))
    model=load_model(root,model_dir,device)
    from inference.TiFA.aligner import run_tifa_fa
    from inference.TiFA.textgrid import save_full_song_textgrid
    chunks=[]
    expected=set()
    with tempfile.TemporaryDirectory(prefix="rynthv-tifa-") as tmp:
        tmp=pathlib.Path(tmp)
        for i,part in enumerate(parts):
            a,b=part["start"],part["end"]
            segment=mono[a:b]
            chunks.append(dict(offset=a/16000,waveform=segment))
            text=part["text"].strip()
            if not text:continue
            stem=f"chunk_{i}"
            sf.write(tmp/(stem+".wav"),segment,16000,subtype="FLOAT")
            (tmp/(stem+".txt")).write_text(text,encoding="utf-8")
            expected.add(stem)
        if not expected:raise ValueError("No lyrics to align with TiFA")
        predictions,_=run_tifa_fa(model,tmp,language=LANGUAGES[language])
        missing=expected-set(predictions)
        if missing:
            raise RuntimeError("TiFA failed on "+", ".join(sorted(missing)[:12])+"; no fallback to ForcedAligner")
        save_full_song_textgrid(predictions,chunks,len(mono)/16000,pathlib.Path(output),sample_rate=16000)
    print("TiFA aligned slices:",len(expected),flush=True)
