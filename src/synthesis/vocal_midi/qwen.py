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

def main():
    check_python()
    action, *args = sys.argv[1:]
    if action == "probe":
        probe(*args)
    elif action == "install":
        install()
    elif action == "download":
        download(*args)
    elif action == "transcribe":
        transcribe(*args)
    else:
        raise ValueError("Unknown worker action")

if __name__ == "__main__":
    main()
