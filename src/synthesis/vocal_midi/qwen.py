"""Local Qwen ASR worker. Invoked with a selected Python interpreter."""
import json
import math
import os
import pathlib
import sys
import unicodedata

ASR = ("Qwen3-ASR-1.7B", "Qwen3-ASR-0.6B")
ALIGNER = "Qwen3-ForcedAligner-0.6B"

# A resident process owns exactly one model bundle. The parent never
# sends overlapping jobs; only local inference actions enter this protocol.
_RESIDENT = False
_MODEL_SLOT = None
_QWEN_SLOTS = {}

def model_modules(kind, model):
    if kind == "demucs":
        return [model.model]
    if kind == "align_text":
        return [model.model]
    if kind == "transcribe":
        return [model.model, model.forced_aligner.model]
    raise ValueError("Unsupported resident model kind")

def movable_modules(modules):
    # Reject accelerate/offload hooks, quantized models and multi-device
    # dispatch. Parking must not change their placement contracts.
    for module in modules:
        if getattr(module, "is_quantized", False) or getattr(module, "is_loaded_in_4bit", False) or getattr(module, "is_loaded_in_8bit", False):
            return False
        placement = getattr(module, "hf_device_map", None)
        if placement and len({str(v) for v in placement.values()}) != 1:
            return False
        if any(getattr(child, "_hf_hook", None) is not None for child in module.modules()):
            return False
    return True

def move_modules(modules, target):
    import torch
    expected = torch.device(target)
    for module in modules:
        module.to(expected)
        for tensor in (*module.parameters(), *module.buffers()):
            if tensor.device.type != expected.type or (expected.index is not None and tensor.device.index != expected.index):
                raise RuntimeError("Resident model has unexpected tensor placement")

class ResidentRestoreError(RuntimeError):
    """A parked model failed before any inference was performed."""

def load_model(kind, key, target, factory):
    global _MODEL_SLOT
    if not _RESIDENT:
        return factory()
    key = (kind, tuple(key), target)
    if _MODEL_SLOT is not None:
        previous, model, parked = _MODEL_SLOT
        if previous != key:
            # Rust is expected to restart on every key change. Refuse an
            # accidental cross-model request rather than retaining two copies.
            raise RuntimeError("Resident model identity changed")
        if parked:
            # Demucs apply_model owns per-submodel placement. Moving the
            # complete HTDemucs-ft bag to CUDA would raise peak VRAM.
            if kind != "demucs":
                try:
                    move_modules(model_modules(kind, model), target)
                except Exception as error:
                    raise ResidentRestoreError("Cannot restore parked model") from error
            _MODEL_SLOT = (key, model, False)
        print("Resident model reused:", kind, flush=True)
        return model
    print("Loading model:", kind, flush=True)
    model = factory()
    _MODEL_SLOT = (key, model, False)
    return model

def qwen_component(kind, key, target, factory):
    """Independent ASR/aligner slots share one worker and device policy."""
    if not _RESIDENT:
        return factory()
    identity = (tuple(key), target)
    old = _QWEN_SLOTS.get(kind)
    if old is not None:
        previous, model, parked = old
        if previous != identity:
            raise RuntimeError("Resident Qwen component identity changed")
        if parked:
            try:
                move_modules([model.model], target)
            except Exception as error:
                raise ResidentRestoreError("Cannot restore Qwen " + kind) from error
        _QWEN_SLOTS[kind] = (identity, model, False)
        print("Resident Qwen component reused:", kind, flush=True)
        return model
    model = factory()
    _QWEN_SLOTS[kind] = (identity, model, False)
    print("Loaded Qwen component:", kind, flush=True)
    return model

def qwen_batch_call(torch, size, items, invoke):
    """Preserve order and retry only a CUDA allocation failure at smaller size."""
    results = []
    for start in range(0, len(items), size):
        part = items[start:start+size]
        failed = False
        try:
            batch = invoke(part)
        except torch.cuda.OutOfMemoryError:
            if len(part) <= 1:
                raise
            failed = True
        if failed:
            # The exception frame is gone before clearing unused allocations.
            import gc
            gc.collect()
            torch.cuda.empty_cache()
            print("CUDA batch allocation failed; retrying smaller batch", flush=True)
            batch = qwen_batch_call(torch, max(1, len(part)//2), part, invoke)
        if len(batch) != len(part):
            raise RuntimeError("Qwen batch result count differs from input")
        results.extend(batch)
    return results

def host_available_bytes():
    """Return conservative host-memory availability without a new dependency."""
    try:
        if sys.platform == "win32":
            import ctypes
            class MemoryStatus(ctypes.Structure):
                _fields_ = [("length", ctypes.c_uint32), ("load", ctypes.c_uint32),
                            ("total_phys", ctypes.c_uint64), ("avail_phys", ctypes.c_uint64),
                            ("total_page", ctypes.c_uint64), ("avail_page", ctypes.c_uint64),
                            ("total_virtual", ctypes.c_uint64), ("avail_virtual", ctypes.c_uint64),
                            ("avail_extended", ctypes.c_uint64)]
            status = MemoryStatus()
            status.length = ctypes.sizeof(status)
            if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
                return min(status.avail_phys, status.avail_page)
        elif sys.platform.startswith("linux"):
            with open("/proc/meminfo", encoding="ascii") as f:
                for line in f:
                    if line.startswith("MemAvailable:"):
                        return int(line.split()[1])*1024
    except (OSError, ValueError, AttributeError):
        pass
    return None

def park_model():
    """Return whether the worker can safely accept another request."""
    global _MODEL_SLOT
    if _MODEL_SLOT is None and not _QWEN_SLOTS:
        return False
    if _QWEN_SLOTS:
        target = next(iter(_QWEN_SLOTS.values()))[0][1]
        kind = "qwen"
    else:
        key, model, parked = _MODEL_SLOT
        target = key[2]
        kind = key[0]
    available = host_available_bytes()
    reserve = 1024**3
    if available is None or available < reserve:
        print("Host memory availability insufficient or unknown; releasing worker", flush=True)
        return False
    if target == "cpu":
        return True
    import gc
    import torch
    try:
        modules = [entry[1].model for entry in _QWEN_SLOTS.values()] if _QWEN_SLOTS else model_modules(kind, model)
        required = sum(t.numel()*t.element_size() for module in modules
                       for t in (*module.parameters(), *module.buffers()) if t.device.type != "cpu")
        if available < required + reserve:
            print("Insufficient host memory to park model; releasing worker", flush=True)
            return False
        if not movable_modules(modules):
            print("Model uses non-movable device dispatch; releasing worker", flush=True)
            return False
        move_modules(modules, "cpu")
        if _QWEN_SLOTS:
            for name,(identity,component,_) in list(_QWEN_SLOTS.items()):
                _QWEN_SLOTS[name] = (identity,component,True)
        else:
            _MODEL_SLOT = (key, model, True)
        gc.collect()
        torch.cuda.empty_cache()
        if torch.cuda.memory_allocated() > 128*1024**2:
            print("CUDA tensors still allocated after parking; releasing worker", flush=True)
            return False
        print("Model parked in host memory:", kind, flush=True)
        return True
    except Exception as error:
        # The inference result is already written; do not throw it away
        # because an optional post-job optimization was unsupported.
        print("Model parking unavailable; releasing worker:", error, flush=True)
        return False

def memory_metrics():
    """Best-effort worker RSS and PyTorch allocator peaks (not total GPU VRAM)."""
    values = []
    try:
        if sys.platform.startswith("linux"):
            with open("/proc/self/status", encoding="ascii") as f:
                for line in f:
                    if line.startswith("VmRSS:"):
                        values.append(f"RAM RSS {int(line.split()[1])/1024:.0f} MiB")
                        break
        elif sys.platform == "win32":
            import ctypes
            from ctypes import wintypes
            class Counters(ctypes.Structure):
                _fields_ = [("cb",wintypes.DWORD),("faults",wintypes.DWORD)] + [
                    (name,ctypes.c_size_t) for name in
                    ("peak_working","working","quota_peak_paged","quota_paged",
                     "quota_peak_nonpaged","quota_nonpaged","pagefile","peak_pagefile")]
            counter=Counters()
            counter.cb=ctypes.sizeof(counter)
            current=ctypes.windll.kernel32.GetCurrentProcess
            current.restype=wintypes.HANDLE
            query=ctypes.windll.psapi.GetProcessMemoryInfo
            query.argtypes=[wintypes.HANDLE,ctypes.POINTER(Counters),wintypes.DWORD]
            if query(current(),ctypes.byref(counter),counter.cb):
                values.append(f"RAM RSS {counter.working/2**20:.0f} MiB")
    except Exception:
        pass
    try:
        torch=sys.modules.get("torch")
        if torch is not None and torch.cuda.is_initialized():
            values.append(f"CUDA peak allocated {torch.cuda.max_memory_allocated()/2**20:.0f} MiB")
            values.append(f"peak reserved {torch.cuda.max_memory_reserved()/2**20:.0f} MiB")
    except Exception:
        pass
    if values:
        print("RYNTHV_METRICS " + " | ".join(values),flush=True)

def reset_memory_metrics():
    try:
        torch=sys.modules.get("torch")
        if torch is not None and torch.cuda.is_initialized():
            torch.cuda.reset_peak_memory_stats()
    except Exception:
        pass

def resident_loop(directory, idle_seconds=120):
    import queue
    import threading
    import traceback
    global _RESIDENT
    _RESIDENT = True
    directory = pathlib.Path(directory)
    idle_seconds = max(1, min(600, int(idle_seconds)))
    commands = queue.Queue(maxsize=1)
    def read_commands():
        while True:
            line = sys.stdin.buffer.readline(131073)
            if not line:
                # Parent exited, including during a running inference.
                os._exit(0)
            if len(line)>131072 or not line.endswith(b"\n"):
                os._exit(2)
            commands.put(line)
    threading.Thread(target=read_commands, daemon=True).start()
    allowed = {"transcribe": transcribe, "align_text": align_text, "separate": separate}
    while True:
        try:
            line = commands.get(timeout=idle_seconds)
        except queue.Empty:
            # Avoid interpreter shutdown while the daemon owns stdin's lock.
            os._exit(0)
        request = json.loads(line)
        ident = request["id"]
        args = request["args"]
        if not isinstance(ident,str) or len(ident)!=36 or not isinstance(args,list) or not args or any(not isinstance(x,str) for x in args):
            raise ValueError("Invalid resident request")
        if args[0] not in allowed:
            raise ValueError("Unsupported resident action")
        success = False
        reusable = False
        retry_cold = False
        try:
            reset_memory_metrics()
            allowed[args[0]](*args[1:])
            success = True
            memory_metrics()
            reusable = park_model()
        except ResidentRestoreError:
            retry_cold = True
            traceback.print_exc()
        except Exception:
            traceback.print_exc()
        sys.stdout.flush()
        sys.stderr.flush()
        # Atomic completion file; stdout/stderr are exclusively diagnostics.
        temp = directory / "result.tmp"
        temp.write_text(json.dumps({"id":ident,"success":success,"reusable":reusable,"retry_cold":retry_cold}), encoding="utf-8")
        os.replace(temp, directory / "result.json")
        if not reusable:
            os._exit(0)

def check_python():
    if not (3, 10) <= sys.version_info[:2] <= (3, 13):
        version = ".".join(map(str, sys.version_info[:3]))
        raise RuntimeError(
            f"Incompatible Python {version}: {sys.executable}. "
            "Qwen/ForcedAligner and Demucs require Python 3.10–3.13 (3.12 recommended). "
            "Choose a Python 3.12 environment in Vocal-to-MIDI settings, or clear "
            "the selected interpreter to enable automatic discovery. "
            "Windows RynthV packages provide runtime\\python312\\python.exe and optional runtime\\cuda312\\python.exe. "
            "Existing Python 3.14 installations can be kept."
        )

# Acquisition is independent of the inference stack; do not import Torch.
DOWNLOAD_ACTIONS = {"download", "download_demucs", "download_rmvpe",
                    "install_downloader", "probe_downloader"}

def check_downloader_python():
    if not (3, 10) <= sys.version_info[:2] <= (3, 14):
        raise RuntimeError(f"Unsupported downloader Python: {sys.version.split()[0]} ({sys.executable}); use Python 3.10–3.14.")

def probe_downloader(mode):
    check_downloader_python()
    if mode == "install":
        import pip
    else:
        from huggingface_hub import snapshot_download, hf_hub_download
    print("Model downloader Python:", sys.executable, sys.version.split()[0], flush=True)

def device_info(requested):
    import torch
    cuda = torch.cuda.is_available()
    if requested == "cuda" and not cuda:
        raise RuntimeError("Selected Python has no usable CUDA PyTorch. Install CUDA PyTorch in this environment or choose CPU.")
    device = "cuda:0" if cuda and requested != "cpu" else "cpu"
    dtype = (torch.bfloat16 if torch.cuda.is_bf16_supported() else torch.float16) if device != "cpu" else torch.float32
    return torch, device, dtype

def probe_runtime(device, pitch_device, requirements):
    """Run real imports/device checks in the candidate interpreter."""
    import importlib
    required = set(requirements.split(","))
    if "torch" in required or "qwen" in required or "demucs" in required:
        torch, target, _ = device_info(device)
        # Exercise the selected backend, not merely the package metadata.
        (torch.ones(1, device=target) + 1).cpu()
    for name in ("qwen_asr", "demucs", "huggingface_hub", "soundfile", "scipy", "rmvpe_onnx"):
        if name in required or (name == "qwen_asr" and "qwen" in required):
            importlib.import_module(name)
    if "rmvpe_onnx" in required:
        import onnxruntime as ort
        provider = {"cpu": "CPUExecutionProvider", "cuda": "CUDAExecutionProvider",
                    "dml": "DmlExecutionProvider"}.get(pitch_device)
        if provider and provider not in ort.get_available_providers():
            raise RuntimeError("Missing ONNX Runtime provider: " + provider)
    print("Compatible Python:", sys.executable, sys.version.split()[0], flush=True)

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

def transient_download_error(error):
    # Retry only explicitly transient HTTP/network failures. Do not retry
    # authentication, missing repositories, disk/permission or checksum errors.
    seen = set()
    while error is not None and id(error) not in seen:
        seen.add(id(error))
        response = getattr(error, "response", None)
        status = getattr(response, "status_code", None)
        if isinstance(status, int):
            return status in (408, 429, 500, 502, 503, 504)
        if isinstance(error, (TimeoutError, ConnectionError)):
            return True
        if type(error).__name__ in ("ConnectTimeout", "ReadTimeout", "WriteTimeout", "PoolTimeout",
                                     "ConnectError", "ReadError", "RemoteProtocolError"):
            return True
        error = error.__cause__ or error.__context__
    return False

def retry_download(fetch, sleep=None):
    if sleep is None:
        import time
        sleep = time.sleep
    for attempt in range(3):
        try:
            return fetch()
        except Exception as error:
            if attempt == 2 or not transient_download_error(error):
                raise
            delay = 2 ** (attempt + 1)
            print(f"Temporary network failure; retry {attempt + 2}/3 in {delay}s", flush=True)
            sleep(delay)

def tracked_snapshot(repo, path, patterns, hub=False):
    """Report logical file progress, including reusable partial files.
    The rate measures local download growth, not network wire throughput.
    """
    import fnmatch
    import threading
    import time
    from huggingface_hub import HfApi, snapshot_download
    kwargs = {"cache_dir": str(path)} if hub else {"local_dir": str(path)}
    # Optional metadata for the progress display must not become a hard
    # dependency of downloads. Older hub clients and constrained networks
    # can still use the regular snapshot downloader with its native progress.
    try:
        info = retry_download(lambda: HfApi().model_info(repo, files_metadata=True))
    except Exception as error:
        if not (transient_download_error(error) or isinstance(error, TypeError)):
            raise
        print("Byte progress unavailable; falling back to snapshot download:", error, flush=True)
        return retry_download(lambda: snapshot_download(repo_id=repo, allow_patterns=patterns, max_workers=4, **kwargs))
    files = []
    for f in info.siblings:
        if not any(fnmatch.fnmatch(f.rfilename, p) for p in patterns):
            continue
        lfs = getattr(f, "lfs", None)
        blob = (lfs.get("sha256") if isinstance(lfs, dict) else getattr(lfs, "sha256", None)) or getattr(f, "blob_id", None)
        files.append((f.rfilename, f.size, blob))
    def fetch():
        return snapshot_download(repo_id=repo, revision=info.sha, allow_patterns=patterns, max_workers=4, **kwargs)
    if not files or any(size is None or size < 0 or (hub and not blob) for _, size, blob in files):
        print("Download byte total unavailable; using backend progress", flush=True)
        return retry_download(fetch)
    total = sum(size for _, size, _ in files)
    stop = threading.Event()
    def size_of(p):
        try:
            return p.stat().st_size if p.is_file() else 0
        except OSError:
            return 0
    def downloaded():
        n = 0
        for name, size, blob in files:
            if hub:
                cache = path / ("models--" + repo.replace("/", "--")) / "blobs" / blob
                final = size_of(cache)
                partial = size_of(cache.with_name(cache.name + ".incomplete"))
            else:
                final = size_of(path / name)
                cache = path / ".cache" / "huggingface" / "download" / name
                partial = max((size_of(p) for p in cache.parent.glob(cache.name + ".*.incomplete")), default=0)
            n += min(size, max(final, partial))
        return n
    def report():
        previous, last = downloaded(), time.monotonic()
        while not stop.wait(1):
            current, now = downloaded(), time.monotonic()
            rate = max(0, current - previous) / max(.001, now - last)
            print(f"Download: {current/2**20:.1f}/{total/2**20:.1f} MiB | "
                  f"remaining {max(0,total-current)/2**20:.1f} MiB | {rate/2**20:.2f} MiB/s", flush=True)
            previous, last = current, now
    thread = threading.Thread(target=report, daemon=True)
    thread.start()
    try:
        result = retry_download(fetch)
        print(f"Downloaded: {total/2**20:.1f}/{total/2**20:.1f} MiB | remaining 0 MiB", flush=True)
        return result
    finally:
        stop.set()
        thread.join()

def download(name, destination):
    os.environ["HF_HUB_OFFLINE"] = "0"
    from huggingface_hub import snapshot_download
    if name not in (*ASR, ALIGNER):
        raise ValueError("Unsupported model")
    path = pathlib.Path(destination)
    path.mkdir(parents=True, exist_ok=True)
    print("Downloading Qwen/" + name, flush=True)
    tracked_snapshot("Qwen/" + name, path,
                     ["*.json", "*.safetensors", "*.txt", "*.model", "*.jinja", "*.tiktoken", "*.vocab", "*.merges", "README.md", "LICENSE*"])
    print("Downloaded:", path)

def intervals(result):
    stamps = getattr(result, "time_stamps", result)
    if stamps is None:
        raise RuntimeError("Qwen returned no timestamps")
    items = getattr(stamps, "items", stamps)
    if callable(items):
        raise TypeError("Unexpected timestamp container")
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

def transcribe(asr, aligner, audio, output, device, language, slice_mode="off", min_sec="8", max_sec="22", pitch_cache="", reference_path="", batch_size="2"):
    # Only local paths are accepted. Do not resolve any remote model or audio.
    for path in (asr, aligner):
        if not pathlib.Path(path).is_dir():
            raise FileNotFoundError(path)
    if not pathlib.Path(audio).is_file():
        raise FileNotFoundError(audio)
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["TRANSFORMERS_OFFLINE"] = "1"
    from qwen_asr import Qwen3ASRModel, Qwen3ForcedAligner
    torch, target, dtype = device_info(device)
    batch_size=max(1,min(4,int(batch_size)))
    model = qwen_component("asr", (asr, str(dtype)), target,
        lambda: Qwen3ASRModel.from_pretrained(asr, dtype=dtype, device_map=target,
                                             max_inference_batch_size=1, max_new_tokens=512))
    model.forced_aligner = qwen_component("aligner", (aligner, str(dtype)), target,
        lambda: Qwen3ForcedAligner.from_pretrained(aligner, dtype=dtype, device_map=target))
    # Batching is opt-in/configurable and limited to sliced jobs.
    if target=="cpu" or slice_mode=="off":
        batch_size=1
    else:
        try:
            if torch.cuda.mem_get_info()[0] < 3*1024**3:
                batch_size=1
        except Exception:
            batch_size=1
    model.max_inference_batch_size=1
    selected_language=None if language=="auto" else language
    if reference_path and (language not in ("English","Japanese","Chinese") or slice_mode=="off"):
        raise ValueError("Sliced reference alignment requires English, Japanese or Mandarin and enabled slicing")
    if slice_mode=="off":
        with torch.inference_mode():
            result=model.transcribe(audio=audio,language=selected_language,return_time_stamps=True)[0]
        labels=intervals(result)
        print("Language:",result.language)
    else:
        from slicing import plan_slices, merge_labels
        import numpy as np
        mono=read_mono_16k(audio)
        voiced=None
        if slice_mode=="smart" and pitch_cache:
            with np.load(pitch_cache,allow_pickle=False) as cache:
                voiced=cache["hz"][:,0]>0
        slices=plan_slices(mono,voiced,float(min_sec),float(max_sec))
        parts=[]
        pending=[]
        for i,(a,b,reason) in enumerate(slices):
            left=max(0,a-4000);right=min(len(mono),b+4000)
            segment=mono[left:right]
            parts.append((a,b,left,right,[]))
            if float(np.max(np.abs(segment)))>=1e-5:
                pending.append((i,segment))
        def infer_batch(items):
            model.max_inference_batch_size=len(items)
            print("ASR slices",items[0][0]+1,"-",items[-1][0]+1,"/",len(slices),"batch",len(items),flush=True)
            return model.transcribe(audio=[(segment,16000) for _,segment in items],
                                    language=selected_language,return_time_stamps=True)
        with torch.inference_mode():
            for (i,_),result in zip(pending,qwen_batch_call(torch,batch_size,pending,infer_batch)):
                local=intervals(result) if getattr(result,"time_stamps",None) is not None else []
                if not local and str(getattr(result,"text","")).strip():
                    raise RuntimeError(f"Slice {i+1} returned text without usable alignment")
                parts[i]=(*parts[i][:4],local)
        if reference_path:
            from lyrics_match import assign_reference,stitch_reference
            reference=pathlib.Path(reference_path).read_text(encoding="utf-8")
            owned=merge_labels(parts,len(mono),with_owners=True)
            assigned,anchors,edits=assign_reference(reference,owned,len(parts),language)
            print("Reference anchors:",anchors,"| Token edits:",edits,flush=True)
            aligned={}
            assignments=sorted(assigned.items())
            def align_batch(items):
                print("Reference alignment batch",len(items),flush=True)
                return model.forced_aligner.align(
                    audio=[(mono[parts[i][2]:parts[i][3]],16000) for i,_ in items],
                    text=[text for _,text in items], language=language)
            with torch.inference_mode():
                for (i,_),result in zip(assignments,qwen_batch_call(torch,batch_size,assignments,align_batch)):
                    aligned[i]=intervals(result)
            labels=stitch_reference(parts,assigned,aligned,len(mono),language=language)
        else:
            labels=merge_labels(parts,len(mono))
        print("ASR slices:",len(slices),"| RMVPE-assisted:",voiced is not None)
    if not labels:
        raise RuntimeError("No timed lyrics detected. Use pitch-only mode or external JSON.")
    pathlib.Path(output).write_text(json.dumps(labels,ensure_ascii=False,allow_nan=False),encoding="utf-8")
    print("Timed entries:",len(labels))

def transcribe_for_tifa(asr,audio,output,device,language,min_sec,max_sec,pitch_cache="",reference_path=""):
    """Text-only ASR: no Qwen ForcedAligner initialization or timestamps.
    Nonoverlapping phrase cores are intentional because text-only ASR
    cannot establish timestamp ownership in overlapping context."""
    if language not in ("English","Chinese","Japanese"):
        raise ValueError("TiFA requires explicit English, Chinese or Japanese")
    if reference_path and language!="English":
        raise ValueError("TiFA known-reference matching currently supports English only")
    if not pathlib.Path(asr).is_dir():
        raise FileNotFoundError(asr)
    os.environ["HF_HUB_OFFLINE"]="1"
    os.environ["TRANSFORMERS_OFFLINE"]="1"
    import numpy as np
    from qwen_asr import Qwen3ASRModel
    from slicing import plan_slices
    mono=read_mono_16k(audio)
    voiced=None
    if pitch_cache:
        with np.load(pitch_cache,allow_pickle=False) as cache:
            voiced=cache["hz"][:,0]>0
    slices=plan_slices(mono,voiced,float(min_sec),float(max_sec))
    torch,target,dtype=device_info(device)
    model=Qwen3ASRModel.from_pretrained(asr,dtype=dtype,device_map=target,
                                       max_inference_batch_size=1,max_new_tokens=512)
    parts=[]
    with torch.inference_mode():
        for i,(a,b,reason) in enumerate(slices):
            segment=mono[a:b]
            text=""
            if float(np.max(np.abs(segment)))>=1e-5:
                print("Text-only ASR slice",i+1,"/",len(slices),reason,flush=True)
                result=model.transcribe(audio=(segment,16000),language=language,return_time_stamps=False)[0]
                text=str(result.text).strip()
            parts.append(dict(start=a,end=b,text=text))
    if reference_path:
        from lyrics_match import assign_reference
        reference=pathlib.Path(reference_path).read_text(encoding="utf-8")
        assigned,anchors,edits=assign_reference(reference,[dict(text=p["text"],part=i) for i,p in enumerate(parts)],len(parts))
        for i,p in enumerate(parts):p["text"]=assigned.get(i,"")
        print("Reference anchors:",anchors,"| Token edits:",edits,flush=True)
    from tifa_bridge import validate_manifest
    validate_manifest(parts,len(mono))
    data=json.dumps(parts,ensure_ascii=False,allow_nan=False).encode("utf-8")
    if len(data)>4*1024*1024:raise ValueError("TiFA manifest exceeds 4 MiB")
    pathlib.Path(output).write_bytes(data)

def converted_transcribe(root, model_dir, audio, output, device, language, min_sec, max_sec, pitch_cache=""):
    """Use an explicitly selected Vocal2Midi checkout, without importing it
    into the native PyTorch process or changing its model files."""
    import tempfile
    import numpy as np
    import soundfile as sf
    from slicing import plan_slices
    from tifa_bridge import validate_manifest
    root=pathlib.Path(root).resolve()
    if not (root / "inference/qwen3asr_dml/runtime.py").is_file():
        raise FileNotFoundError("Select the Vocal2Midi installation, not just its model folder")
    if language=="auto":
        raise ValueError("Choose an explicit language for converted ASR + ForcedAligner")
    if device not in ("cpu","dml"):
        raise ValueError("Converted ASR supports CPU or DirectML")
    os.environ["HF_HUB_OFFLINE"]="1"
    os.environ["TRANSFORMERS_OFFLINE"]="1"
    mono=read_mono_16k(audio)
    voiced=None
    if pitch_cache:
        with np.load(pitch_cache,allow_pickle=False) as cache:
            voiced=cache["hz"][:,0]>0
    slices=plan_slices(mono,voiced,float(min_sec),float(max_sec))
    sys.path.insert(0,str(root))
    from inference.qwen3asr_dml.runtime import Qwen3ASRDmlModel
    model=Qwen3ASRDmlModel.from_model_path(model_dir,device=device,verbose=False)
    parts=[]
    try:
        print("Converted ASR:",model.encoder_provider_name,model.decoder_backend,flush=True)
        with tempfile.TemporaryDirectory(prefix="rynthv-asr-") as tmp:
            wav=pathlib.Path(tmp)/"slice.wav"
            for i,(a,b,reason) in enumerate(slices):
                segment=mono[a:b]
                text=""
                if len(segment) and float(np.max(np.abs(segment)))>=1e-5:
                    sf.write(wav,segment,16000,subtype="FLOAT")
                    print("Converted ASR slice",i+1,"/",len(slices),reason,flush=True)
                    result=model.transcribe(audio=str(wav),language=language)
                    text=str(result.text).strip()
                parts.append(dict(start=int(a),end=int(b),text=text))
    finally:
        model.shutdown()
    validate_manifest(parts,len(mono))
    data=json.dumps(parts,ensure_ascii=False,allow_nan=False).encode("utf-8")
    if len(data)>4*1024*1024:
        raise ValueError("Converted ASR manifest exceeds 4 MiB")
    pathlib.Path(output).write_bytes(data)

def align_converted(aligner,audio,manifest,output,device,language):
    """Align nonoverlapping ASR cores using the original Qwen aligner.
    Read the exact same decoded timeline and preserve all slice offsets."""
    from tifa_bridge import validate_manifest
    from qwen_asr import Qwen3ForcedAligner
    from slicing import merge_labels
    os.environ["HF_HUB_OFFLINE"]="1"
    os.environ["TRANSFORMERS_OFFLINE"]="1"
    path=pathlib.Path(manifest)
    if path.stat().st_size>4*1024*1024:
        raise ValueError("Converted ASR manifest exceeds 4 MiB")
    mono=read_mono_16k(audio)
    parts=validate_manifest(json.loads(path.read_text(encoding="utf-8")),len(mono))
    torch,target,dtype=device_info(device)
    model=Qwen3ForcedAligner.from_pretrained(aligner,dtype=dtype,device_map=target)
    aligned=[]
    with torch.inference_mode():
        for i,part in enumerate(parts):
            a,b=part["start"],part["end"]
            text=part["text"].strip()
            local=[]
            if text:
                print("ForcedAligner slice",i+1,"/",len(parts),flush=True)
                local=intervals(model.align(audio=(mono[a:b],16000),text=text,language=language)[0])
                if not local:
                    raise RuntimeError(f"Slice {i+1} returned text without usable alignment")
            aligned.append((a,b,a,b,local))
    labels=merge_labels(aligned,len(mono))
    if not labels:
        raise RuntimeError("Converted ASR returned no timed lyrics")
    pathlib.Path(output).write_text(json.dumps(labels,ensure_ascii=False,allow_nan=False),encoding="utf-8")
    print("Timed entries:",len(labels),flush=True)

def align_text(aligner, audio, transcript, output, device, language):
    if language == "auto":
        raise ValueError("Select the lyrics language for known-text alignment")
    if not pathlib.Path(aligner).is_dir():
        raise FileNotFoundError(aligner)
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["TRANSFORMERS_OFFLINE"] = "1"
    from qwen_asr import Qwen3ForcedAligner
    import soundfile as sf
    if sf.info(audio).duration > 280:
        raise ValueError("Known-text alignment supports up to 280 seconds per file")
    text = pathlib.Path(transcript).read_text(encoding="utf-8").strip()
    if not text:
        raise ValueError("Empty lyrics")
    torch, target, dtype = device_info(device)
    model = qwen_component("aligner", (aligner, str(dtype)), target,
                           lambda: Qwen3ForcedAligner.from_pretrained(aligner, dtype=dtype, device_map=target))
    with torch.inference_mode():
        result = model.align(audio=audio, text=text, language=language)[0]
    labels = intervals(result)
    if not labels:
        raise RuntimeError("No timed lyrics returned")
    pathlib.Path(output).write_text(json.dumps(labels, ensure_ascii=False), encoding="utf-8")
    print("Aligned entries:", len(labels))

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
    # Model acquisition must not require an installed GPU/inference runtime.
    demucs_cache(root, False)
    from huggingface_hub import snapshot_download
    print("Downloading Demucs:", name, flush=True)
    path = tracked_snapshot(DEMUCS_REPOS[name], pathlib.Path(root) / "hub",
                            ["*.safetensors", "*.yaml", "*.json", "README.md"], hub=True)
    # Explicit revision downloads do not necessarily populate refs/main.
    # Resolve main through HF too, before testing the offline loader.
    retry_download(lambda: snapshot_download(repo_id=DEMUCS_REPOS[name], cache_dir=str(pathlib.Path(root) / "hub"), allow_patterns=["*.safetensors", "*.yaml", "*.json", "README.md"], max_workers=4))
    print("Demucs weights downloaded:", path, flush=True)
    print("Runtime validation takes place when the separation model is loaded.", flush=True)

def separate(root, name, audio, output, device):
    demucs_cache(root, True)
    demucs_version()
    import soundfile as sf
    import torch
    from demucs.api import Separator
    _, target, _ = device_info(device)
    separator = load_model("demucs", (str(pathlib.Path(root).resolve()), name), target,
                           lambda: Separator(model="hf://" + DEMUCS_REPOS[name], device=target,
                                             segment=6, shifts=1, overlap=0.25, progress=True))
    # RynthV supplies decoded WAV, preserving the input timeline.
    samples, rate = sf.read(audio, dtype="float32", always_2d=True)
    original, sources = separator.separate_tensor(torch.from_numpy(samples.T.copy()), rate)
    vocals = sources["vocals"].detach().cpu().numpy().T
    sf.write(output, vocals, separator.samplerate, subtype="FLOAT")
    print("Separated vocals:", output)

def download_rmvpe(path, repair="0"):
    import hashlib
    os.environ["HF_HUB_OFFLINE"] = "0"
    from huggingface_hub import hf_hub_download
    expected = "5370e71ac80af8b4b7c793d27efd51fd8bf962de3a7ede0766dac0befa3660fd"
    dest = pathlib.Path(path)
    dest.parent.mkdir(parents=True, exist_ok=True)
    def digest(p):
        h = hashlib.sha256()
        with p.open("rb") as f:
            for block in iter(lambda: f.read(1024 * 1024), b""):
                h.update(block)
        return h.hexdigest()
    if dest.is_file() and digest(dest) == expected:
        print("RMVPE verified:", dest)
        return
    # Do not overwrite arbitrary user-selected models on mismatch.
    if dest.exists() and (repair != "1" or dest.is_symlink() or not dest.is_file()):
        raise RuntimeError("Existing RMVPE file does not match the canonical checksum; choose a fresh path or remove it manually.")
    original = dest.stat() if dest.exists() else None
    staging = dest.parent / ".download-rmvpe"
    if staging.is_symlink():
        raise RuntimeError("Unsafe RMVPE staging directory")
    print("Downloading RMVPE ONNX", flush=True)
    tracked_snapshot("lj1995/VoiceConversionWebUI", staging, ["rmvpe.onnx"])
    source = staging / "rmvpe.onnx"
    if digest(source) != expected:
        source.unlink(missing_ok=True)
        raise RuntimeError("RMVPE download SHA-256 mismatch")
    if original is not None:
        import uuid
        current = dest.stat()
        if dest.is_symlink() or (current.st_size, current.st_mtime_ns, current.st_ino) != (original.st_size, original.st_mtime_ns, original.st_ino):
            raise RuntimeError("RMVPE destination changed during download; refusing to overwrite")
        backup = dest.with_name(dest.name + ".corrupt-" + uuid.uuid4().hex)
        # Preserve original bytes before atomically publishing verified replacement.
        os.link(dest, backup)
        print("Original model preserved:", backup, flush=True)
    elif dest.exists():
        raise RuntimeError("RMVPE destination appeared during download; refusing to overwrite")
    os.replace(source, dest)
    print("RMVPE verified:", dest)

def center_focus(samples, rate, strength=0.65):
    """Time-preserving, bounded center-dominance mask for stereo vocal stems."""
    import numpy as np
    from scipy.signal import stft, istft, resample_poly
    from scipy.ndimage import uniform_filter
    samples = np.asarray(samples, dtype=np.float32)
    if samples.ndim != 2 or samples.shape[1] not in (1, 2) or len(samples) == 0:
        raise ValueError("Expected nonempty mono or stereo PCM")
    if not np.isfinite(samples).all() or not math.isfinite(strength) or not 0 <= strength <= 1:
        raise ValueError("Invalid audio or focus strength")
    ratio = math.gcd(int(rate), 16000)
    if samples.shape[1] == 1:
        return resample_poly(samples[:, 0], 16000//ratio, int(rate)//ratio).astype(np.float32)
    stereo = resample_poly(samples, 16000//ratio, int(rate)//ratio, axis=0).astype(np.float32)
    mid = stereo.mean(axis=1)
    side = (stereo[:, 0] - stereo[:, 1])*0.5
    if not strength:
        return mid
    out = np.empty_like(mid)
    for start in range(0, len(mid), 320000):
        end = min(len(mid), start+320000)
        a, b = max(0,start-4096), min(len(mid),end+4096)
        if b-a < 512:
            out[start:end] = mid[start:end]
            continue
        _, _, m = stft(mid[a:b], fs=16000, nperseg=512, noverlap=384)
        _, _, s = stft(side[a:b], fs=16000, nperseg=512, noverlap=384)
        pm = np.maximum(0, uniform_filter(np.abs(m)**2,size=(3,5)))
        ps = np.maximum(0, uniform_filter(np.abs(s)**2,size=(3,5)))
        gain = np.sqrt((pm+1e-12)/(pm+1.5*ps+1e-12))
        gain = 1-strength*(1-np.maximum(0.35,gain))
        _, v = istft(m*gain,fs=16000,nperseg=512,noverlap=384)
        out[start:end] = v[start-a:end-a]
    return out

def prepare_vocals(audio, output, strength):
    import soundfile as sf
    import numpy as np
    samples, rate = sf.read(audio,dtype="float32",always_2d=True)
    if samples.shape[1] == 1:
        # Do not unnecessarily alter an already monophonic stem.
        sf.write(output,samples,rate,subtype="FLOAT")
        print("Center focus bypassed: mono input")
        return
    focused = center_focus(samples,rate,float(strength))
    sf.write(output,focused,16000,subtype="FLOAT")
    print("Center focus:",strength,"| seconds:",len(focused)/16000)

def resolve_ambiguous_pitch(frequency, confidence, activation, threshold):
    """Correct only short, bracketed excursions with a supported alternate peak.

    Uses the RMVPE 0.2.3 360-bin, 20-cent grid; no synthetic pitch candidates.
    Returns a copy of frequencies. Long or unsupported leaps stay untouched.
    """
    import numpy as np
    f = np.asarray(frequency,dtype=np.float64).copy()
    c = np.asarray(confidence,dtype=np.float64)
    a = np.asarray(activation)
    if a.shape != (len(f),360):
        raise ValueError("Unexpected RMVPE salience shape")
    valid = np.isfinite(f) & (f>=40) & (f<=2000) & np.isfinite(c) & (c>=threshold)
    keys = np.full(len(f),np.nan)
    keys[valid] = 69+12*np.log2(f[valid]/440)
    cents = 1997.3794084376191+20*np.arange(360)
    bin_keys = 69+12*np.log2(10*2**(cents/1200)/440)
    i = 3
    while i+3 < len(f):
        if not np.isfinite(keys[i-3:i+1]).all():
            i += 1
            continue
        anchor = float(np.median(keys[i-3:i]))
        if np.max(np.abs(keys[i-3:i]-anchor))>0.8 or abs(keys[i]-anchor)<2:
            i += 1
            continue
        end = i
        while end<len(f) and end-i<=8 and np.isfinite(keys[end]) and abs(keys[end]-anchor)>=2:
            end += 1
        if not 1<=end-i<=8 or end+3>len(f) or not np.isfinite(keys[end:end+3]).all() or np.max(np.abs(keys[end:end+3]-anchor))>0.8:
            i = max(i+1,end)
            continue
        bins = np.flatnonzero(np.abs(bin_keys-anchor)<=0.65)
        corrected = []
        for k in range(i,end):
            if not len(bins) or not np.isfinite(a[k]).all():
                break
            peak = int(bins[np.argmax(a[k,bins])])
            # Require real model evidence near the anchor, not simply a prior.
            if a[k,peak]<max(threshold,0.72*c[k]):
                break
            lo,hi = max(0,peak-2),min(360,peak+3)
            weights = np.maximum(a[k,lo:hi],0)
            if weights.sum()<=0:
                break
            hz = 10*2**(float(np.dot(weights,cents[lo:hi])/weights.sum())/1200)
            corrected.append(hz)
        if len(corrected)==end-i:
            f[i:end] = corrected
        i = end
    return f

def pitch_lattice(frequency, confidence, activation, eligible, threshold):
    """Retain at most four supported candidates per frame, not the full tensor."""
    import numpy as np
    f=np.asarray(frequency,dtype=np.float64)
    c=np.asarray(confidence,dtype=np.float64)
    a=np.asarray(activation)
    eligible=np.asarray(eligible,dtype=bool)
    if a.shape!=(len(f),360) or c.shape!=f.shape or eligible.shape!=f.shape:
        raise ValueError("Incompatible RMVPE candidate arrays")
    hz=np.zeros((len(f),4),dtype=np.float32)
    relative=np.zeros_like(hz)
    cents=1997.3794084376191+20*np.arange(360)
    bin_hz=10*2**(cents/1200)
    valid=eligible & np.isfinite(f) & (f>=40) & (f<=2000) & np.isfinite(c) & (c>=threshold)
    for k in np.flatnonzero(valid):
        hz[k,0]=f[k]
        relative[k,0]=1.0
        row=a[k]
        if not np.isfinite(row).all():
            continue
        primary=max(float(c[k]),1e-8)
        # Retain weaker observed octave alternatives provisionally.
        maxima=np.flatnonzero((row>=np.r_[0,row[:-1]]) & (row>=np.r_[row[1:],0]) & (row>=max(threshold,.55*primary)))
        n=1
        for p in sorted(maxima,key=lambda p:float(row[p]),reverse=True):
            candidate=float(bin_hz[p])
            if not 40<=candidate<=2000 or np.any(np.abs(12*np.log2(candidate/hz[k,:n]))<0.8):
                continue
            if float(row[p])<.72*primary and abs(abs(12*np.log2(candidate/f[k]))-12)>.65:
                continue
            lo,hi=max(0,p-2),min(360,p+3)
            w=np.maximum(row[lo:hi],0)
            if w.sum()<=0:
                continue
            candidate=10*2**(float(np.dot(w,cents[lo:hi])/w.sum())/1200)
            if not 40<=candidate<=2000:
                continue
            hz[k,n]=candidate
            relative[k,n]=min(1.0,float(row[p])/primary)
            n+=1
            if n==4:break
    return hz,relative

def harmonic_support(mono, hz):
    """Weak, bounded acoustic corroboration for competing RMVPE candidates.
    Only examine ambiguous frames. A local harmonic comb compares harmonic
    bins with inter-harmonic bins; it never creates candidates or voicing.
    """
    import numpy as np
    hz=np.asarray(hz,dtype=np.float32)
    if hz.ndim!=2 or hz.shape[1]!=4:
        raise ValueError("Invalid harmonic candidate lattice")
    result=np.zeros_like(hz)
    indexes=np.flatnonzero(hz[:,1]>0)
    if not len(indexes):
        return result
    # 64 ms centered Hann window, zero padded to 2048 points. Limit memory
    # by processing up to 256 ambiguous frames at a time.
    padded=np.pad(np.asarray(mono,dtype=np.float32),(512,512))
    window=np.hanning(1024).astype(np.float32)
    offsets=np.arange(1024)
    for start in range(0,len(indexes),256):
        ix=indexes[start:start+256]
        samples=padded[ix[:,None]*160+offsets[None,:]]*window
        power=np.abs(np.fft.rfft(samples,n=2048,axis=1))**2
        candidates=hz[ix].astype(np.float64)
        active=(candidates>=80)&(candidates<=2000)
        def sample(freq):
            bins=np.clip(freq*2048/16000,0,1023.999)
            lo=np.floor(bins).astype(np.int32)
            fraction=bins-lo
            rows=np.arange(len(ix))[:,None,None]
            return power[rows,lo]*(1-fraction)+power[rows,lo+1]*fraction
        harmonics=np.arange(1,7,dtype=np.float64)
        positions=candidates[:,:,None]*harmonics
        valid=(positions<=6500)&active[:,:,None]
        weight=valid/np.sqrt(harmonics)
        # Exclude harmonic-order-dependent amplitude bias as far as possible
        # by normalizing each comb against its adjacent off-harmonic samples.
        peaks=sample(positions)
        sides=.5*(sample(positions-candidates[:,:,None]*.35)+sample(positions+candidates[:,:,None]*.35))
        floor=np.maximum(1e-12,power.max(axis=1)[:,None,None]*1e-5)
        contrast=np.clip(np.log((peaks+floor)/(sides+floor)),0,4)/4
        score=(contrast*weight).sum(axis=2)/np.maximum(weight.sum(axis=2),1e-12)
        # Missing or nearly absent fundamental provides less evidence for
        # subharmonics. Do not require a strong fundamental to retain F0.
        fundamental=np.clip(peaks[:,:,0]/np.maximum(power.max(axis=1)[:,None]*.02,1e-12),0,1)
        score*=.65+.35*fundamental
        score=np.where(active,score,0)
        # Do not penalize candidates below 80 Hz simply for insufficient
        # frequency resolution; leave the complete frame neutral instead.
        usable=np.all((candidates==0)|active,axis=1)
        result[ix]=np.where(usable[:,None],score,0).astype(np.float32)
    return result

def decode_pitch_lattice(hz, relative, onsets, harmonic=None):
    """Decode globally on the compact lattice. Ambiguous frames favor
    continuity; well-supported attacks permit real changes. No voiced
    path crosses an ineligible frame.
    """
    import numpy as np
    hz=np.asarray(hz,dtype=np.float32)
    relative=np.asarray(relative,dtype=np.float32)
    onsets=np.asarray(onsets,dtype=np.float32)
    if hz.ndim!=2 or hz.shape[1]!=4 or relative.shape!=hz.shape or onsets.shape!=(len(hz),):
        raise ValueError("Invalid pitch lattice")
    if harmonic is not None:
        harmonic=np.asarray(harmonic,dtype=np.float32)
        if harmonic.shape!=hz.shape or not np.isfinite(harmonic).all():
            raise ValueError("Invalid harmonic support")
    out=np.full(len(hz),np.nan,dtype=np.float32)
    parents=np.zeros(hz.shape,dtype=np.int8)
    valid=hz[:,0]>0
    # Compute ambiguity over nearby frames, but never across a rest.
    i=0
    while i<len(hz):
        if not valid[i]:
            i+=1
            continue
        end=i+1
        while end<len(hz) and valid[end]:
            end+=1
        # A single-candidate island has no possible alternative path.
        if not np.any(hz[i:end,1]>0):
            out[i:end]=hz[i:end,0]
            i=end
            continue
        ambiguity=np.max(relative[i:end,1:],axis=1)
        ambiguity=np.clip((ambiguity-.72)/.28,0,1)
        padded=np.pad(ambiguity,(2,2),mode="edge")
        ambiguity=np.convolve(padded,np.ones(5)/5,mode="valid")
        last_scores=None
        for k in range(i,end):
            n=int(np.count_nonzero(hz[k]))
            current=hz[k,:n].astype(np.float64)
            emission=-np.log(np.maximum(relative[k,:n],1e-8))
            emission=emission.astype(np.float64)
            emission[1:]+=.025
            if harmonic is not None and n>1:
                # Maximum penalty 0.12: a corroborating cue, not a separate
                # pitch detector. Salience and continuity remain dominant.
                support=np.clip(harmonic[k,:n],0,1)
                emission+=.12*(support.max()-support)
            if last_scores is None:
                scores=emission
            else:
                distance=np.abs(12*np.log2(current[None,:]/last_hz[:,None]))
                cost=np.minimum(.8,.055*distance+.21*(distance>=1.5))
                # Only ambiguous neighborhoods receive extra continuity.
                # A clear new attack can still break away from the old path.
                strength=1+.40*max(ambiguity[k-i],ambiguity[k-i-1])
                attack=np.clip(max(onsets[k],onsets[k-1]),0,1)
                cost*=strength*(1-.85*attack)
                total=last_scores[:,None]+cost
                parent=np.argmin(total,axis=0).astype(np.int8)
                parents[k,:n]=parent
                scores=total[parent,np.arange(n)]+emission
            scores-=scores.min()
            last_scores=scores
            last_hz=current
        state=int(np.argmin(last_scores))
        for k in range(end-1,i-1,-1):
            out[k]=hz[k,state]
            state=int(parents[k,state])
        i=end
    return out

def track_pitch_candidates(frequency, confidence, activation, eligible, onsets, threshold):
    """Compatibility helper used by focused regression tests."""
    import numpy as np
    hz,relative=pitch_lattice(frequency,confidence,activation,eligible,threshold)
    prune_weak_octaves(hz,relative,onsets)
    decoded=decode_pitch_lattice(hz,relative,onsets)
    return np.where(np.isfinite(decoded),decoded,np.asarray(frequency))

def lyric_support(path,count):
    """Only use aligned text as a protection mask, never as pitch evidence."""
    import numpy as np
    support=np.zeros(count,dtype=bool)
    if not path:
        return support
    with open(path,"rb") as stream:
        data=stream.read(4*1024*1024+1)
    if len(data)>4*1024*1024:
        raise ValueError("Timed lyrics JSON exceeds 4 MiB")
    for label in json.loads(data):
        a,b=float(label["start"]),float(label["end"])
        if not math.isfinite(a) or not math.isfinite(b) or a<0 or b<=a:
            raise ValueError("Invalid timed lyric interval")
        lo=max(0,min(count,math.floor(a*100)-8))
        hi=max(lo,min(count,math.ceil(b*100)+12))
        support[lo:hi]=True
    return support

def weak_decay_mask(energy, confidence, onsets, protected, threshold):
    """Conservative residual-tail rejection. Require weak, uncertain,
    sustained decay after a stronger signal, no new attack or aligned lyric.
    Strong sustained harmonies cannot be safely removed this way.
    """
    import numpy as np
    from scipy.ndimage import maximum_filter1d
    e=np.asarray(energy,dtype=np.float64)
    c=np.asarray(confidence,dtype=np.float64)
    onsets=np.asarray(onsets)
    protected=np.asarray(protected,dtype=bool)
    if any(x.shape!=e.shape for x in (c,onsets,protected)):
        raise ValueError("Incompatible tail evidence")
    out=np.zeros(len(e),dtype=bool)
    if len(e)<12:return out
    local=maximum_filter1d(e,size=101,mode="nearest")
    attack=maximum_filter1d(onsets,size=17,mode="nearest")
    for i in range(10,len(e)):
        if protected[i] or attack[i]>=.45 or c[i]>=max(.10,threshold) or e[i]>=local[i]*.065:
            continue
        earlier=e[i-10:i-6]
        later=e[i-3:i+1]
        if np.median(earlier)<=0 or np.median(later)>.60*np.median(earlier):
            continue
        if np.count_nonzero(np.diff(e[i-10:i+1])<=0)<7:
            continue
        # Require prior energy substantially above this tail. A constant
        # quiet phrase, even with low confidence, is not treated as decay.
        if np.max(e[max(0,i-50):i])>=max(e[i]*15,1e-6):
            out[i]=True
    return out

def onset_evidence(mono, count):
    """10 ms acoustic reattack evidence, not phoneme timestamps."""
    import numpy as np
    if not count:
        return np.zeros(0,dtype=np.float32)
    padded=np.pad(np.asarray(mono,dtype=np.float32),(320,320))
    window=np.hanning(320)
    rms=np.empty(count)
    flux=np.zeros(count)
    prev=None
    for i in range(count):
        x=padded[160+i*160:480+i*160]
        rms[i]=np.sqrt(np.mean(x*x))
        spec=np.abs(np.fft.rfft(x*window))
        spec=spec/(spec.sum()+1e-9)
        if prev is not None:
            flux[i]=np.maximum(spec-prev,0).sum()
        prev=spec
    score=np.zeros(count,dtype=np.float32)
    floor=max(1e-6,float(np.percentile(rms,95))*.008)
    for i in range(4,count-4):
        before=float(np.max(rms[i-4:i-1]))
        valley=float(np.min(rms[i-2:i+1]))
        after=float(np.max(rms[i+1:i+5]))
        if min(before,after)<floor:
            continue
        dip=1-valley/max(1e-9,min(before,after))
        rise=max(0.0,1-valley/max(after,1e-9))
        if dip>=.35 and rise>=.45:
            score[i]=min(1.0,.75*dip+.25*min(1.0,flux[i:i+3].max()*4))
    return score

def consonant_evidence(mono, count):
    """10 ms high-band noise evidence, not a phoneme classifier.
    Silence is rejected against a local energy envelope. Used only together
    with the dictionary and an unvoiced-to-voiced transition in Rust."""
    import numpy as np
    from scipy.ndimage import maximum_filter1d
    if not count:
        return np.zeros(0,dtype=np.float32)
    padded=np.pad(np.asarray(mono,dtype=np.float32),(160,320))
    window=np.hanning(320)
    power=np.empty(count,dtype=np.float32)
    ratio=np.empty(count,dtype=np.float32)
    for i in range(count):
        x=padded[i*160:i*160+320]
        power[i]=np.mean(x*x)
        p=np.abs(np.fft.rfft(x*window))**2
        ratio[i]=p[40:].sum()/max(1e-12,p.sum()) # >=2 kHz at 16 kHz
    peak=maximum_filter1d(power,size=31,mode="nearest")
    floor=np.maximum(1e-12,peak*.0004)
    return np.where(power>=floor,np.clip(ratio,0,1),0).astype(np.float32)

def read_mono_16k(audio):
    import numpy as np
    import soundfile as sf
    from scipy.signal import resample_poly
    samples,rate=sf.read(audio,dtype="float32",always_2d=True)
    mono=samples.mean(axis=1)
    g=math.gcd(rate,16000)
    mono=resample_poly(mono,16000//g,rate//g).astype(np.float32)
    if not len(mono) or len(mono)>900*16000+160 or not np.isfinite(mono).all():
        raise ValueError("Invalid vocal audio duration or samples")
    return mono

def rmvpe_pitch(path, audio, output, device, threshold, mixed="0", labels_path="", cache_path="", synthetic="0"):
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
    actual = model.session.get_providers()[0]
    if actual != expected and device != "cpu":
        raise RuntimeError("ONNX Runtime fell back to " + actual + "; requested " + expected)
    # Bounded chunks with 1 s of context. Cache only four candidates/frame.
    mixed = mixed == "1"
    synthetic = synthetic == "1"
    threshold = float(threshold)
    mono=read_mono_16k(audio)
    count = (len(mono) + 159) // 160
    frames = [None] * count
    # An energy floor rejects silence/near-silence even if the neural model
    # produces spurious high-confidence F0. Do not gate normal quiet singing.
    padded = np.pad(mono, (160, 160))
    energy = np.array([np.sqrt(np.mean(padded[i*160:i*160+320]**2)) for i in range(count)])
    floor = max(1e-6, float(np.percentile(energy, 95)) * 0.002) if count else 1e-6
    onsets=onset_evidence(mono,count)
    lattice=np.zeros((count,4),dtype=np.float32)
    salience=np.zeros_like(lattice)
    confidence_grid=np.zeros(count,dtype=np.float32)
    for start in range(0, count, 3000):
        end = min(count, start + 3000)
        left, right = max(0, start - 100), min(count, end + 100)
        t, f, c, activation = model.predict(audio=mono[left*160:right*160], sr=16000)
        indexes=left+np.rint(np.asarray(t)*100).astype(int)
        # Keep the central frames exactly once. Context is used only during
        # neural inference. Global DP sees one continuous time lattice.
        keep=(indexes>=start)&(indexes<end)
        rows=np.flatnonzero(keep)
        ix=indexes[rows]
        if len(np.unique(ix))!=len(ix):
            raise RuntimeError("RMVPE returned duplicate frame timestamps")
        frequencies=np.asarray(f)[rows]
        confidences=np.asarray(c)[rows]
        eligible=(energy[ix]>=floor)&np.isfinite(confidences)&(confidences>=threshold)&np.isfinite(frequencies)&(frequencies>=40)&(frequencies<=2000)
        if mixed or synthetic:
            h,r=pitch_lattice(frequencies,confidences,np.asarray(activation)[rows],eligible,threshold)
            if synthetic and not mixed:
                restrict_synthetic_octaves(h,r)
            lattice[ix]=h
            salience[ix]=r
        else:
            lattice[ix[eligible],0]=frequencies[eligible]
            salience[ix[eligible],0]=1
        confidence_grid[ix]=np.where(np.isfinite(confidences),confidences,0)
    if cache_path:
        # Save pre-lyric-filter evidence once. The ASR slicer reads the
        # voiced mask, then finalization can protect newly aligned lyrics.
        np.savez(cache_path,hz=lattice,relative=salience,confidence=confidence_grid,
                 energy=energy,onsets=onsets,mixed=np.asarray(mixed),threshold=np.asarray(threshold),synthetic=np.asarray(synthetic))
    else:
        finish_rmvpe(mono,lattice,salience,confidence_grid,energy,onsets,mixed,threshold,labels_path,output,synthetic)
    print("RMVPE provider:",actual,"| Frames:",count)

def protect_pitch_tails(rejected, decoded, confidence, onsets, threshold):
    import numpy as np
    out=np.asarray(rejected,dtype=bool).copy()
    f=np.asarray(decoded)
    anchor=None
    age=0
    for i in range(len(f)):
        if not np.isfinite(f[i]) or f[i]<=0 or onsets[i]>=.65:
            anchor=None
        if np.isfinite(f[i]) and f[i]>0 and not out[i] and confidence[i]>=max(.15,threshold):
            anchor=float(f[i])
            age=0
        elif anchor is not None:
            age+=1
            if age>12 or not np.isfinite(f[i]) or f[i]<=0 or abs(12*np.log2(f[i]/anchor))>.75:
                anchor=None
            elif out[i] and confidence[i]>=threshold:
                out[i]=False
    return out

def prune_weak_octaves(hz, relative, onsets):
    """Allow a weaker octave peak only inside a short bracketed excursion."""
    import numpy as np
    for i in np.flatnonzero(np.any((hz[:,1:]>0)&(relative[:,1:]<.72),axis=1)):
        left=max(0,i-12);right=min(len(hz),i+13)
        for k in range(i-1,left-1,-1):
            if hz[k,0]<=0 or onsets[k]>=.65:
                left=k+1
                break
        for k in range(i+1,right):
            if hz[k,0]<=0 or onsets[k]>=.65:
                right=k
                break
        for j in range(1,4):
            if hz[i,j]<=0 or relative[i,j]>=.72:
                continue
            candidate=float(hz[i,j])
            def supported(a,b):
                region=hz[a:b,0]
                return np.count_nonzero((region>0)&(np.abs(12*np.log2(np.maximum(region,1)/candidate))<=.65))>=2
            if onsets[i]>=.65 or not supported(left,i) or not supported(i+1,right):
                hz[i,j]=0
                relative[i,j]=0
        keep=hz[i]>0
        values=hz[i,keep].copy();scores=relative[i,keep].copy()
        hz[i]=0;relative[i]=0
        hz[i,:len(values)]=values;relative[i,:len(scores)]=scores

def restrict_synthetic_octaves(hz, relative):
    """Preserve the measured primary and only observed octave alternatives.
    Avoid pulling fast clean synthetic vocals towards unrelated pitches."""
    import numpy as np
    for i in np.flatnonzero(hz[:,1]>0):
        d=np.abs(12*np.log2(np.maximum(hz[i],1)/hz[i,0]))
        keep=(hz[i]>0)&(np.abs(d-12)<=.65)
        keep[0]=True
        f=hz[i,keep].copy();r=relative[i,keep].copy()
        hz[i]=0;relative[i]=0
        hz[i,:len(f)]=f;relative[i,:len(r)]=r

def finish_rmvpe(mono,lattice,salience,confidence,energy,onsets,mixed,threshold,labels_path,output,synthetic=False):
    import numpy as np
    count=len(energy)
    if mixed:
        from scipy.ndimage import maximum_filter1d
        protected=lyric_support(labels_path,count)
        local_peak=maximum_filter1d(energy,size=101,mode="nearest")
        weak=(energy<local_peak*.025)&(confidence<max(.12,threshold))&~protected&(onsets<.45)
        decay=weak_decay_mask(energy,confidence,onsets,protected,threshold)
        rejected=protect_pitch_tails(weak|decay,lattice[:,0],confidence,onsets,threshold)
        lattice[rejected]=0
        salience[rejected]=0
        prune_weak_octaves(lattice,salience,onsets)
        harmonic=harmonic_support(mono,lattice)
        decoded=decode_pitch_lattice(lattice,salience,onsets,harmonic)
        print("Global pitch lattice:",count,"frames; weak decay candidates:",int(decay.sum()))
    elif synthetic:
        # Clean synthetic vocals do not need mixed-stem weak-tail rejection.
        # Only neural-supported octave candidates can replace primary F0.
        prune_weak_octaves(lattice,salience,onsets)
        harmonic=harmonic_support(mono,lattice)
        decoded=decode_pitch_lattice(lattice,salience,onsets,harmonic)
        print("Synthetic vocal octave lattice:",count,"frames")
    else:
        decoded=np.where(lattice[:,0]>0,lattice[:,0],np.nan)
    frames=[float(v) if np.isfinite(v) else None for v in decoded]
    pathlib.Path(output).write_text(json.dumps({"hz":frames,"onsets":onsets.tolist(),"consonants":consonant_evidence(mono,count).tolist()},allow_nan=False),encoding="utf-8")

def finalize_rmvpe(audio,cache_path,output,labels_path=""):
    import numpy as np
    mono=read_mono_16k(audio)
    with np.load(cache_path,allow_pickle=False) as c:
        n=(len(mono)+159)//160
        if c["hz"].shape!=(n,4) or c["relative"].shape!=(n,4) or any(c[k].shape!=(n,) for k in ("confidence","energy","onsets")):
            raise ValueError("Cached RMVPE evidence differs from audio timeline")
        finish_rmvpe(mono,c["hz"],c["relative"],c["confidence"],c["energy"],c["onsets"],
                     bool(c["mixed"].item()),float(c["threshold"].item()),labels_path,output,
                     bool(c["synthetic"].item()) if "synthetic" in c else False)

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

ROSVOT_REV = "3c8332bf43adae35f6e4d64971862f2f6139b310"
ROSVOT_WEIGHTS = "https://drive.google.com/uc?id=1JNtNT37KiLq9uFQqHk7JFs-3trxd3bRh"

def unpack_rosvot(archive, destination, prefix):
    import shutil
    import zipfile
    import stat
    with zipfile.ZipFile(archive) as z:
        selected = []
        total = 0
        for info in z.infolist():
            p = pathlib.PurePosixPath(info.filename)
            if p.is_absolute() or ".." in p.parts or "\\" in info.filename or ":" in info.filename:
                raise RuntimeError("Unsafe archive path")
            if stat.S_ISLNK(info.external_attr >> 16):
                raise RuntimeError("Archive symlinks are not supported")
            if not p.parts or p.parts[0] != prefix or info.is_dir():
                continue
            relative = pathlib.Path(*p.parts[1:])
            if not relative.parts:
                continue
            total += info.file_size
            if total > 3 * 1024**3 or len(selected) >= 15000:
                raise RuntimeError("Archive extraction limit exceeded")
            selected.append((info, relative))
        if not selected:
            raise RuntimeError("Archive does not contain the expected folder: " + prefix)
        for info, relative in selected:
            out = destination / relative
            out.parent.mkdir(parents=True, exist_ok=True)
            with z.open(info) as source, out.open("xb") as target:
                shutil.copyfileobj(source, target)

def rosvot_setup(root, action):
    import tempfile
    import shutil
    import urllib.request
    root = pathlib.Path(root)
    root.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=root.parent) as temp:
        temp = pathlib.Path(temp)
        archive = temp / "download.zip"
        staged = temp / "staged"
        staged.mkdir()
        if action == "source":
            if root.exists():
                raise RuntimeError("Choose a new ROSVOT folder; existing source will not be overwritten")
            url = "https://github.com/RickyL-2000/ROSVOT/archive/" + ROSVOT_REV + ".zip"
            with urllib.request.urlopen(url, timeout=60) as src, archive.open("wb") as dst:
                count = 0
                while True:
                    block = src.read(1024 * 1024)
                    if not block: break
                    count += len(block)
                    if count > 128 * 1024**2: raise RuntimeError("Source archive too large")
                    dst.write(block)
            unpack_rosvot(archive, staged, "ROSVOT-" + ROSVOT_REV)
            if not (staged / "inference" / "rosvot.py").is_file():
                raise RuntimeError("Invalid ROSVOT source archive")
            staged.rename(root)
        elif action == "weights":
            if not (root / "inference" / "rosvot.py").is_file():
                raise RuntimeError("Download or select ROSVOT source first")
            target = root / "checkpoints"
            if target.exists():
                raise RuntimeError("Existing checkpoints folder will not be overwritten; move it first")
            import gdown
            if not gdown.download(ROSVOT_WEIGHTS, str(archive), quiet=False):
                raise RuntimeError("Official Google Drive download failed")
            if archive.stat().st_size > 3 * 1024**3:
                raise RuntimeError("Checkpoint archive too large")
            unpack_rosvot(archive, staged, "checkpoints")
            for name in ("rosvot", "rwbd", "rmvpe"):
                if not (staged / name / "model.pt").is_file():
                    raise RuntimeError("Incomplete checkpoint archive: " + name)
            for name in ("rosvot", "rwbd"):
                if not (staged / name / "config.yaml").is_file():
                    raise RuntimeError("Missing config: " + name)
            staged.rename(target)
        else:
            raise ValueError(action)
    print("ROSVOT", action, "ready:", root)

def rosvot_probe(root):
    import torch
    import importlib
    for name in ("librosa", "tqdm", "matplotlib", "yaml", "pretty_midi", "pyworld"):
        importlib.import_module(name)
    if not torch.cuda.is_available():
        raise RuntimeError("ROSVOT requires CUDA")
    print("Python:", sys.executable, sys.version.split()[0], "| Torch:", torch.__version__)
    print("CUDA:", torch.cuda.get_device_name(0))
    print("Source:", root)

def word_durations(labels, duration):
    # Complete timeline including rests. ROSVOT receives durations rather than
    # absolute timestamps. Merge tiny gaps so its dataset does not drop tokens.
    boundaries = [0.0, duration]
    for label in labels:
        for key in ("start", "end"):
            t = float(label[key])
            if math.isfinite(t) and 0 < t < duration:
                boundaries.append(t)
    clean = [0.0]
    for t in sorted(set(boundaries)):
        if t - clean[-1] >= 0.035 and duration-t >= 0.035:
            clean.append(t)
    clean.append(duration)
    return [b-a for a,b in zip(clean, clean[1:])]

def rosvot(root, audio, output, threshold, labels_path):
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
    import soundfile as sf
    duration = sf.info(audio).duration
    # 30k frames at 24kHz/128 samples ~=160 s upstream maximum.
    # Do not silently truncate long files; use RMVPE or split audio instead.
    if duration > 150:
        raise RuntimeError("ROSVOT supports up to 150 seconds per file in this adapter; split longer recordings or use RMVPE.")
    sys.argv = [str(script), "-o", output, "--thr", threshold, "-v", "--ds_workers", "0", "--bsz", "1", "--sync_saving", "--no_save_every_npy", "--no_save_final_npy"]
    if labels_path:
        labels = json.loads(pathlib.Path(labels_path).read_text(encoding="utf-8"))
        durs = word_durations(labels, duration)
        if len(durs) > 1500:
            raise RuntimeError("Too many ROSVOT word boundaries; split audio or use RMVPE")
        manifest = pathlib.Path(output).parent / "rosvot-manifest.json"
        # ASCII escaping keeps upstream's locale-dependent JSON reader portable.
        manifest.write_text(json.dumps([{"item_name":"output","wav_fn":audio,"word_durs":durs}]), encoding="ascii")
        sys.argv += ["--metadata", str(manifest)]
    else:
        sys.argv += ["-p", audio]
    runpy.run_path(str(script), run_name="__main__")

def main():
    action, *args = sys.argv[1:]
    if action in DOWNLOAD_ACTIONS:
        check_downloader_python()
    elif action not in ("rosvot", "rosvot_probe", "rosvot_setup", "rosvot_install_helper"):
        check_python()
    if action == "resident":
        resident_loop(*args)
    elif action == "probe_runtime":
        probe_runtime(*args)
    elif action == "probe":
        probe(*args)
    elif action == "install":
        install()
    elif action == "probe_downloader":
        probe_downloader(*args)
    elif action == "install_downloader":
        import subprocess
        subprocess.check_call([sys.executable,"-m","pip","--isolated","install","huggingface_hub>=0.34,<2"])
        probe_downloader("download")
        print("Hugging Face downloader ready",flush=True)
    elif action == "download":
        download(*args)
    elif action == "transcribe":
        transcribe(*args)
    elif action == "converted_transcribe":
        converted_transcribe(*args)
    elif action == "align_converted":
        align_converted(*args)
    elif action == "align_text":
        align_text(*args)
    elif action == "transcribe_for_tifa":
        transcribe_for_tifa(*args)
    elif action == "tifa_probe":
        from tifa_bridge import probe as tifa_probe
        tifa_probe(*args)
    elif action == "tifa_align":
        from tifa_bridge import align as tifa_align
        tifa_align(*args)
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
    elif action == "finalize_rmvpe":
        finalize_rmvpe(*args)
    elif action == "prepare_vocals":
        prepare_vocals(*args)
    elif action == "probe_extra":
        probe_extra()
    elif action == "rosvot":
        rosvot(*args)
    elif action == "rosvot_setup":
        rosvot_setup(*args)
    elif action == "rosvot_probe":
        rosvot_probe(*args)
    elif action == "rosvot_install_helper":
        import subprocess
        subprocess.check_call([sys.executable, "-m", "pip", "install", "gdown", "soundfile"])
    else:
        raise ValueError("Unknown worker action")
    if action in ("transcribe","align_text","separate","rmvpe","finalize_rmvpe"):
        memory_metrics()

if __name__ == "__main__":
    main()
