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
        torch.backends.cudnn.allow_tf32 = False
        name = torch.cuda.get_device_name(device)
    elif sys.argv[1] == "test-cpu":
        # Private protocol test mode, never selected by the application.
        device = torch.device("cpu")
        name = "CPU protocol test"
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

    def send_tensor(result):
        result = result.cpu().contiguous()
        raw = (ctypes.c_ubyte * (result.numel() * result.element_size())).from_address(result.data_ptr())
        sink.write(b"\x00")
        sink.write(memoryview(raw).cast("B"))
        sink.flush()

    # Extended operations use a reserved header ID, a fixed metadata block
    # and a bounded FP32 payload. Results stay on-device between operations
    # in the same request. Unsupported device operators leave the worker alive.
    def special(opcode, length, expected):
        metadata = struct.unpack("<8Q", source.read(64))
        if not 0 < length <= 8 * 1024 * 1024 or not 0 < expected <= 4 * 1024 * 1024:
            raise ValueError("Invalid device operation size")
        payload = tensor(1, length).reshape(-1)
        try:
            if opcode == 1:  # batched unnormalized complex FFT/IFFT
                count, frames, inverse = metadata[:3]
                if count < 2 or count & (count-1) or inverse > 1 or length != frames*count*2 or expected != length:
                    raise ValueError("Invalid FFT shape")
                if not complex_supported:
                    raise NotImplementedError("Complex FFT is CUDA-only")
                x = torch.view_as_complex(payload.reshape(frames,count,2).to(device))
                y = torch.fft.ifft(x, norm="forward") if inverse else torch.fft.fft(x)
                result = torch.view_as_real(y).reshape(-1)
            elif opcode == 2:  # Bluestein, precomputed CPU chirps
                count, width, frames = metadata[:3]
                if count < 2 or count & (count-1) or not 0 < width <= count//2 or length != frames*width*4 or expected != frames*width:
                    raise ValueError("Invalid chirp shape")
                if not complex_supported:
                    raise NotImplementedError("Complex chirp convolution is CUDA-only")
                x = payload.reshape(frames,2,width,2).to(device)
                coeff = torch.view_as_complex(x[:,0].contiguous())
                chirp = torch.view_as_complex(x[:,1].contiguous())
                a = torch.zeros((frames,count),dtype=torch.complex64,device=device)
                b = torch.zeros_like(a)
                a[:,:width] = coeff * chirp.conj()
                b[:,:width] = chirp
                if width > 1:
                    b[:,count-width+1:] = chirp[:,1:].flip([1])
                y = torch.fft.ifft(torch.fft.fft(a)*torch.fft.fft(b))
                result = (y[:,:width]*chirp.conj()).real.reshape(-1)
            elif opcode == 3:  # fused plain attention, resident Q/K/V
                heads, queries, keys, kc, vc, window, offset, chunk = metadata
                sizes = [heads*queries*kc,heads*keys*kc,heads*keys*vc,keys,2]
                if min(heads,queries,keys,kc,vc,chunk) == 0 or chunk>256 or heads*chunk*keys>1024*1024 or sum(sizes)!=length or expected!=heads*queries*vc:
                    raise ValueError("Invalid attention shape")
                q,k,v,mask,params = payload.split(sizes)
                q=q.reshape(heads,queries,kc).to(device)
                k=k.reshape(heads,keys,kc).to(device)
                v=v.reshape(heads,keys,vc).to(device)
                mask=(mask.reshape(1,1,keys)>0.5).to(device)
                scale,penalty=map(float,params.tolist())
                offset=offset-(1<<64) if offset>=(1<<63) else offset
                key_indices=torch.arange(keys,dtype=torch.int64).reshape(1,keys)
                context=torch.empty((heads,queries,vc),device=device,dtype=torch.float32)
                for first in range(0,queries,chunk):
                    end=min(queries,first+chunk)
                    scores=(q[:,first:end] @ k.transpose(-1,-2))*scale
                    # Preserve finite mask -> penalty -> window mask order.
                    # Distance indices are CPU int64 for DirectML compatibility,
                    # but QK, normalization and AV stay on the device.
                    scores=torch.where(mask,torch.full_like(scores,-1e10),scores)
                    if penalty!=0.0 or window!=0:
                        distance=(torch.arange(first,end,dtype=torch.int64).reshape(-1,1)+offset-key_indices).abs()
                        if penalty!=0.0:
                            scores=scores-(distance.to(torch.float32)*penalty).to(device)
                        if window!=0:
                            scores=torch.where((distance>window).to(device),torch.full_like(scores,-1e10),scores)
                    maximum=scores.amax(dim=-1,keepdim=True)
                    normalizer=maximum+(scores-maximum).exp().sum(dim=-1,keepdim=True).log()
                    context[:,first:end]=(scores-normalizer).exp() @ v
                result=context.reshape(-1)
            elif opcode == 4:  # full reset-after GRU, chronological input
                frames, inputs, hidden = metadata[:3]
                sizes=[frames*inputs,hidden,3*hidden*inputs,3*hidden*hidden,3*hidden,3*hidden]
                if min(frames,inputs,hidden)==0 or sum(sizes)!=length or expected!=frames*hidden:
                    raise ValueError("Invalid GRU shape")
                x,h,wih,whh,bih,bhh=payload.split(sizes)
                # Use the native framework sequence operator, with merged
                # reset/update biases and independent candidate biases.
                # _VF.gru accepts the same r,z,n layout as nn.GRU.
                x=x.reshape(frames,1,inputs).to(device)
                h=h.reshape(1,1,hidden).to(device)
                weights=[wih.reshape(3*hidden,inputs).to(device),whh.reshape(3*hidden,hidden).to(device),bih.to(device),bhh.to(device)]
                y,_=torch._VF.gru(x,h,weights,True,1,0.0,False,False,False)
                result=y.reshape(-1)
            else:
                raise NotImplementedError("Unknown device operation")
            if result.numel()!=expected:
                raise RuntimeError("Device operation result shape mismatch")
            send_tensor(result)
        except (RuntimeError, NotImplementedError, AttributeError, TypeError, ValueError) as error:
            # No partial tensor has been published for compute failures.
            message(3, error)

    cache = OrderedDict()
    used = 0
    cuda = sys.argv[1] == "cuda"
    complex_supported = cuda or sys.argv[1] == "test-cpu"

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
            if key == (1 << 64)-1:
                special(rows, cols, frames)
                continue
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
            result = inputs.to(device) @ weight.T
            send_tensor(result)
            del weight, weights, inputs, result


try:
    run()
except Exception as error:
    message(2, f"Python {sys.version.split()[0]} ({sys.executable}): {type(error).__name__}: {error}")
