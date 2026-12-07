# Private little-endian FP32 pipe. The first reply follows a real device test.
import sys
import os

# Keep the worker independent of the project directory. Honor explicit
# absolute package roots used by the selected interpreter in IDLE.
cwd = os.path.normcase(os.path.abspath(os.curdir))
roots = [p for p in os.environ.get("PYTHONPATH", "").split(os.pathsep)
         if os.path.isabs(p) and os.path.normcase(os.path.abspath(p)) != cwd]
sys.path[:] = list(dict.fromkeys(roots + [p for p in sys.path if p]))
import struct
from collections import OrderedDict

source, sink = sys.stdin.buffer, sys.stdout.buffer
sys.stdout = sys.stderr


def message(tag, value):
    data = str(value).encode("utf-8", errors="replace")[:4096]
    sink.write(struct.pack("<BH", tag, len(data)) + data)
    sink.flush()


MIB = 1024 * 1024
DEFAULT_CACHE = 256 * MIB
MAX_CUDA_CACHE = 2048 * MIB


def cuda_cache_budget(free_bytes, total_bytes, cached_bytes):
    # Existing live cache entries already occupy memory. Estimate the
    # available pool with them included, but leave at least half of it and
    # a substantial fraction of the device for other render work.
    pool = max(0, free_bytes) + max(0, cached_bytes)
    return min(MAX_CUDA_CACHE, max(0, total_bytes) // 4, pool // 2)


def run():
    # Unactivated Conda environments on Windows need their own DLL directory.
    dll_dirs = []
    if sys.platform == "win32" and hasattr(os, "add_dll_directory"):
        for prefix in dict.fromkeys([sys.prefix, sys.base_prefix]):
            directory = os.path.join(prefix, "Library", "bin")
            if os.path.isdir(os.path.join(prefix, "conda-meta")) and os.path.isdir(directory):
                dll_dirs.append(os.add_dll_directory(directory))

    try:
        import torch
    except ModuleNotFoundError as error:
        if error.name == "torch":
            import site
            raise RuntimeError(
                f"Torch is not installed for this interpreter; "
                f"user-site enabled={site.ENABLE_USER_SITE}, path={site.getusersitepackages()}"
            ) from error
        raise RuntimeError(f"Torch dependency missing: {error}") from error
    except (ImportError, OSError) as error:
        raise RuntimeError(f"Torch import/DLL load failed: {error}") from error

    info = (f"PyTorch {torch.__version__} ({torch.__file__}) | "
            f"Python {sys.version.split()[0]} ({sys.executable}) | "
            f"CUDA build: {torch.version.cuda or 'none'}")
    if sys.argv[1] == "inspect":
        message(0, info)
        return

    import ctypes
    if hasattr(torch, "set_float32_matmul_precision"):
        torch.set_float32_matmul_precision("highest")
    if sys.argv[1] == "cuda":
        if torch.version.cuda is None:
            raise RuntimeError(
                f"PyTorch {torch.__version__} is not a CUDA build "
                "(torch.version.cuda is None); select a CUDA-enabled PyTorch environment"
            )
        if not torch.cuda.is_available():
            raise RuntimeError(
                f"PyTorch {torch.__version__} (CUDA {torch.version.cuda}) imported, "
                "but CUDA is unavailable; check NVIDIA driver and device access"
            )
        device = torch.device("cuda")
        torch.backends.cuda.matmul.allow_tf32 = False
        name = torch.cuda.get_device_name(device)
    elif sys.argv[1] == "directml":
        try:
            import torch_directml
        except ImportError as error:
            raise RuntimeError(f"torch-directml import failed: {error}") from error
        device = torch_directml.device()
        name = str(device)
    else:
        raise ValueError(f"Unsupported backend {sys.argv[1]}")
    name = (
        f"{name} | PyTorch {torch.__version__} | Python "
        f"{sys.version.split()[0]} ({sys.executable})"
    )

    def tensor(rows, cols):
        raw = bytearray(rows * cols * 4)
        view = memoryview(raw)
        while view:
            count = source.readinto(view)
            if not count:
                raise EOFError("Incomplete tensor")
            view = view[count:]
        return torch.frombuffer(raw, dtype=torch.float32).reshape(rows, cols)

    cache = OrderedDict()
    used = 0
    cuda = sys.argv[1] == "cuda"

    def budget():
        if cuda:
            try:
                free, total = torch.cuda.mem_get_info(device)
                return cuda_cache_budget(free, total, used)
            except (AttributeError, RuntimeError, TypeError):
                pass
        # DirectML does not expose a portable free-memory query here.
        return DEFAULT_CACHE

    def evict(limit):
        nonlocal used
        while cache and used > limit:
            key = next(iter(cache))
            old = cache.pop(key)
            used -= old.numel() * old.element_size()
            del old

    with torch.inference_mode():
        probe = torch.tensor([[1., 2.], [3., 4.]], device=device)
        if (probe @ probe.T).cpu().tolist() != [[5., 11.], [11., 25.]]:
            raise RuntimeError("Device matrix check failed")
        message(0, f"{name} | weight cache budget: {budget() // MIB} MiB")
        del probe
        while header := source.read(32):
            key, rows, cols, frames = struct.unpack("<4Q", header)
            if min(rows, cols, frames) == 0:
                raise ValueError("Empty affine tensor")
            # Refresh pressure before the hit/miss handshake; never announce
            # a hit and subsequently evict that matrix before computation.
            limit = budget()
            evict(limit)
            # ID zero is reserved for transient activation matrices (e.g.
            # attention keys), which must never enter the model weight LRU.
            hit = key != 0 and key in cache
            if hit and tuple(cache[key].shape) != (rows, cols):
                raise RuntimeError("Device cache shape mismatch")
            sink.write(bytes([hit]))
            sink.flush()
            weights = None if hit else tensor(rows, cols)
            inputs = tensor(frames, cols)
            if hit:
                cache.move_to_end(key)
                weight = cache[key]
            else:
                size = rows * cols * 4
                if key != 0:
                    evict(max(0, limit - size))
                weight = weights.to(device)
                # A single oversized matrix may be used transiently, but
                # must not violate the persistent cache budget.
                if key != 0 and size <= limit:
                    cache[key] = weight
                    used += size
            result = (inputs.to(device) @ weight.T).cpu().contiguous()
            sink.write(b"\x00")
            # The CPU tensor owns this contiguous buffer through the write.
            raw = (ctypes.c_ubyte * (result.numel() * result.element_size())).from_address(result.data_ptr())
            sink.write(memoryview(raw).cast("B"))
            sink.flush()
            del weight, weights, inputs, result


try:
    run()
except Exception as error:
    message(2, f"Python {sys.version.split()[0]} ({sys.executable}): {type(error).__name__}: {error}")
