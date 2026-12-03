"""Local Qwen ASR worker. Invoked with a selected Python interpreter."""
import json
import math
import os
import pathlib
import sys
import unicodedata

ASR = ("Qwen3-ASR-1.7B", "Qwen3-ASR-0.6B")
ALIGNER = "Qwen3-ForcedAligner-0.6B"

def check_python():
    if not (3, 10) <= sys.version_info[:2] <= (3, 13):
        raise RuntimeError("Use a dedicated Python 3.10–3.13 environment (3.12 recommended).")

def device_info(requested):
    import torch
    cuda = torch.cuda.is_available()
    if requested == "cuda" and not cuda:
        raise RuntimeError("Selected Python has no usable CUDA PyTorch. Install CUDA PyTorch in this environment or choose CPU.")
    device = "cuda:0" if cuda and requested != "cpu" else "cpu"
    dtype = (torch.bfloat16 if torch.cuda.is_bf16_supported() else torch.float16) if device != "cpu" else torch.float32
    return torch, device, dtype

def probe(device):
    import importlib.metadata
    import qwen_asr
    torch, target, dtype = device_info(device)
    print("Python:", sys.executable, sys.version.split()[0])
    print("qwen-asr:", importlib.metadata.version("qwen-asr"))
    print("PyTorch:", torch.__version__, "| CUDA:", torch.cuda.is_available())
    print("Device:", target, "| dtype:", dtype)
    if target != "cpu":
        print("GPU:", torch.cuda.get_device_name(0), "| VRAM GiB:", round(torch.cuda.get_device_properties(0).total_memory / 2**30, 2))

def install():
    import subprocess
    import torch  # Do not replace the user's selected torch build implicitly.
    subprocess.check_call([sys.executable, "-m", "pip", "install", "qwen-asr==0.0.6"])
    probe("auto")

def download(name, destination):
    from huggingface_hub import snapshot_download
    if name not in (*ASR, ALIGNER):
        raise ValueError("Unsupported model")
    path = pathlib.Path(destination)
    path.mkdir(parents=True, exist_ok=True)
    snapshot_download(repo_id="Qwen/" + name, local_dir=str(path),
                      allow_patterns=["*.json", "*.safetensors", "*.txt", "*.model", "*.jinja", "*.tiktoken", "*.vocab", "*.merges", "README.md", "LICENSE*"])
    print("Downloaded:", path)

def intervals(result):
    stamps = result.time_stamps
    if stamps is None:
        raise RuntimeError("Qwen returned no timestamps")
    items = stamps.items if hasattr(stamps, "items") else stamps
    labels = []
    for item in items:
        text = str(item.text).strip()
        if not text or all(unicodedata.category(c)[0] in "PZ" for c in text):
            continue
        start, end = float(item.start_time), float(item.end_time)
        if math.isfinite(start) and math.isfinite(end) and end > max(0.0, start):
            labels.append(dict(start=max(0.0, start), end=end, text=text))
    labels.sort(key=lambda x: (x["start"], x["end"]))
    result_labels = []
    for label in labels:
        if result_labels:
            label["start"] = max(label["start"], result_labels[-1]["end"])
        if label["end"] > label["start"]:
            result_labels.append(label)
    return result_labels

def transcribe(asr, aligner, audio, output, device, language):
    # Only local paths are accepted. Do not resolve any remote model or audio.
    for path in (asr, aligner):
        if not pathlib.Path(path).is_dir():
            raise FileNotFoundError(path)
    if not pathlib.Path(audio).is_file():
        raise FileNotFoundError(audio)
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["TRANSFORMERS_OFFLINE"] = "1"
    from qwen_asr import Qwen3ASRModel
    torch, target, dtype = device_info(device)
    model = Qwen3ASRModel.from_pretrained(
        asr, dtype=dtype, device_map=target,
        max_inference_batch_size=1, max_new_tokens=512,
        forced_aligner=aligner,
        forced_aligner_kwargs=dict(dtype=dtype, device_map=target),
    )
    with torch.inference_mode():
        result = model.transcribe(audio=audio, language=None if language == "auto" else language,
                                  return_time_stamps=True)[0]
    labels = intervals(result)
    if not labels:
        raise RuntimeError("No timed lyrics detected. Use pitch-only mode or external JSON.")
    pathlib.Path(output).write_text(json.dumps(labels, ensure_ascii=False), encoding="utf-8")
    print("Language:", result.language, "| Timed entries:", len(labels))

def install_extra(name):
    import subprocess
    packages = {"demucs": "demucs==4.1.0", "rmvpe": "rmvpe-onnx==0.2.3"}
    if name == "demucs":
        import torch
    subprocess.check_call([sys.executable, "-m", "pip", "install", packages[name], "soundfile"])
    print("Installed:", packages[name])

DEMUCS_REPOS = {"htdemucs": "adefossez/HTDemucs", "htdemucs_ft": "adefossez/HTDemucs-ft"}

def demucs_cache(root, offline):
    root = pathlib.Path(root)
    root.mkdir(parents=True, exist_ok=True)
    os.environ["HF_HOME"] = str(root)
    os.environ["HF_HUB_CACHE"] = str(root / "hub")
    os.environ["TORCH_HOME"] = str(root / "torch")
    os.environ["HF_HUB_OFFLINE"] = "1" if offline else "0"

def demucs_version():
    import importlib.metadata
    version = importlib.metadata.version("demucs")
    if version != "4.1.0":
        raise RuntimeError("Demucs 4.1.0 required; installed: " + version)

def download_demucs(root, name):
    demucs_cache(root, False)
    demucs_version()
    from huggingface_hub import snapshot_download
    path = snapshot_download(repo_id=DEMUCS_REPOS[name], allow_patterns=["*.safetensors", "*.yaml", "*.json", "README.md"])
    # Check that the actual selected model loads from the cached snapshot.
    os.environ["HF_HUB_OFFLINE"] = "1"
    from demucs.api import Separator
    Separator(model="hf://" + DEMUCS_REPOS[name], device="cpu")
    marker = pathlib.Path(root) / (name + ".ready")
    marker.write_text(path, encoding="utf-8")
    print("Demucs 4.1.0:", path)

def separate(root, name, audio, output, device):
    demucs_cache(root, True)
    demucs_version()
    import soundfile as sf
    import torch
    from demucs.api import Separator
    _, target, _ = device_info(device)
    separator = Separator(model="hf://" + DEMUCS_REPOS[name], device=target,
                          segment=6, shifts=1, overlap=0.25, progress=True)
    # RynthV supplies decoded WAV, preserving the input timeline.
    samples, rate = sf.read(audio, dtype="float32", always_2d=True)
    original, sources = separator.separate_tensor(torch.from_numpy(samples.T.copy()), rate)
    vocals = sources["vocals"].detach().cpu().numpy().T
    sf.write(output, vocals, separator.samplerate, subtype="FLOAT")
    print("Separated vocals:", output)

def download_rmvpe(path):
    from rmvpe_onnx import ensure_model
    print("RMVPE:", ensure_model(path))

def rmvpe_pitch(path, audio, output, device, threshold):
    import numpy as np
    import soundfile as sf
    import onnxruntime as ort
    from rmvpe_onnx import RMVPE
    if not pathlib.Path(path).is_file():
        raise FileNotFoundError(path)
    providers = ort.get_available_providers()
    if device == "auto":
        device = "cuda" if "CUDAExecutionProvider" in providers else "cpu"
    expected = {"cuda": "CUDAExecutionProvider", "dml": "DmlExecutionProvider", "cpu": "CPUExecutionProvider"}[device]
    if expected not in providers:
        raise RuntimeError("ONNX Runtime provider unavailable: " + expected)
    model = RMVPE(model_path=path, device=device)
    samples, rate = sf.read(audio, dtype="float32", always_2d=True)
    # Bounded chunks avoid building one enormous salience tensor for a song.
    # Resample once and use aligned 10 ms chunks with 1 s context on either side.
    from scipy.signal import resample_poly
    import math
    mono = samples.mean(axis=1)
    g = math.gcd(rate, 16000)
    mono = resample_poly(mono, 16000 // g, rate // g).astype(np.float32)
    count = (len(mono) + 159) // 160
    frames = [None] * count
    for start in range(0, count, 3000):
        end = min(count, start + 3000)
        left, right = max(0, start - 100), min(count, end + 100)
        t, f, c, _ = model.predict(audio=mono[left*160:right*160], sr=16000)
        for time, frequency, confidence in zip(t, f, c):
            index = left + round(float(time) * 100)
            if start <= index < end and np.isfinite(frequency) and frequency > 0 and confidence >= float(threshold):
                frames[index] = float(frequency)
    pathlib.Path(output).write_text(json.dumps(frames, allow_nan=False), encoding="utf-8")
    print("RMVPE provider requested:", device, "| Frames:", count)

def probe_extra():
    import importlib.metadata as md
    for package in ("demucs", "rmvpe-onnx", "onnxruntime", "onnxruntime-gpu", "onnxruntime-directml"):
        try:
            print(package + ":", md.version(package))
        except md.PackageNotFoundError:
            print(package + ": not installed")
    try:
        import onnxruntime
        print("ONNX providers:", onnxruntime.get_available_providers())
    except ImportError:
        pass
    try:
        import torch
        print("Torch:", torch.__version__, "CUDA:", torch.cuda.is_available())
    except ImportError:
        pass

def rosvot(root, audio, output, threshold):
    # ROSVOT upstream targets a different Python/Torch version.
    # Run its documented single-file entrypoint from a user-selected checkout.
    import runpy
    root = pathlib.Path(root).resolve()
    script = root / "inference" / "rosvot.py"
    if not script.is_file():
        raise FileNotFoundError(script)
    os.environ["CUDA_VISIBLE_DEVICES"] = "0"
    os.chdir(root)
    sys.path.insert(0, str(root))
    import torch
    if not torch.cuda.is_available():
        raise RuntimeError("Upstream ROSVOT requires CUDA in its own Python environment")
    sys.argv = [str(script), "-p", audio, "-o", output, "--thr", threshold, "-v"]
    runpy.run_path(str(script), run_name="__main__")

def main():
    action, *args = sys.argv[1:]
    if action != "rosvot":
        check_python()
    if action == "probe":
        probe(*args)
    elif action == "install":
        install()
    elif action == "download":
        download(*args)
    elif action == "transcribe":
        transcribe(*args)
    elif action == "install_extra":
        install_extra(*args)
    elif action == "download_demucs":
        download_demucs(*args)
    elif action == "separate":
        separate(*args)
    elif action == "download_rmvpe":
        download_rmvpe(*args)
    elif action == "rmvpe":
        rmvpe_pitch(*args)
    elif action == "probe_extra":
        probe_extra()
    elif action == "rosvot":
        rosvot(*args)
    else:
        raise ValueError("Unknown worker action")

if __name__ == "__main__":
    main()
