# Private little-endian FP32 pipe. The first reply follows a real device test.
import struct
import sys
from collections import OrderedDict

source, sink = sys.stdin.buffer, sys.stdout.buffer
sys.stdout = sys.stderr


def message(tag, value):
    data = str(value).encode("utf-8", errors="replace")[:4096]
    sink.write(struct.pack("<BH", tag, len(data)) + data)
    sink.flush()


def run():
    import torch
    # Avoid reduced-precision matmul policies on quality-first inference.
    torch.set_float32_matmul_precision("highest")
    if sys.argv[1] == "cuda":
        device = torch.device("cuda")
        torch.backends.cuda.matmul.allow_tf32 = False
        name = torch.cuda.get_device_name(device)
    else:
        import torch_directml
        device = torch_directml.device()
        name = str(device)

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
    with torch.inference_mode():
        probe = torch.tensor([[1., 2.], [3., 4.]], device=device)
        if (probe @ probe.T).cpu().numpy().tolist() != [[5., 11.], [11., 25.]]:
            raise RuntimeError("Device matrix check failed")
        message(0, name)
        while header := source.read(32):
            key, rows, cols, frames = struct.unpack("<4Q", header)
            if min(rows, cols, frames) == 0:
                raise ValueError("Empty affine tensor")
            hit = key in cache
            if hit and tuple(cache[key].shape) != (rows, cols):
                raise RuntimeError("Device cache shape mismatch")
            sink.write(bytes([hit]))
            sink.flush()
            weights = None if hit else tensor(rows, cols)
            inputs = tensor(frames, cols)
            if not hit:
                size = rows * cols * 4
                while cache and used + size > 256 * 1024 * 1024:
                    _, old = cache.popitem(last=False)
                    used -= old.numel() * 4
                    del old
                cache[key] = weights.to(device)
                used += size
            cache.move_to_end(key)
            result = (inputs.to(device) @ cache[key].T).cpu().contiguous().numpy()
            sink.write(b"\x00")
            sink.write(memoryview(result).cast("B"))
            sink.flush()
            del weights, inputs, result


try:
    run()
except Exception as error:
    message(2, f"{type(error).__name__}: {error}")
