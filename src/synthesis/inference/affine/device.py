# Private pipe protocol. Only numeric tensors cross the process boundary.
import sys
import struct
from collections import OrderedDict

source, sink = sys.stdin.buffer, sys.stdout.buffer
sys.stdout = sys.stderr
import torch

if sys.argv[1] == "cuda":
    device = torch.device("cuda")
    torch.backends.cuda.matmul.allow_tf32 = False
else:
    import torch_directml
    device = torch_directml.device()

cache = OrderedDict()
used = 0

def tensor(rows, cols):
    raw = bytearray(source.read(rows * cols * 4))
    return torch.frombuffer(raw, dtype=torch.float32).reshape(rows, cols).to(device)

with torch.inference_mode():
    while header := source.read(32):
        key, rows, cols, frames = struct.unpack("<4Q", header)
        hit = key in cache
        sink.write(bytes([hit]))
        sink.flush()
        if not hit:
            size = rows * cols * 4
            while cache and used + size > 256 * 1024 * 1024:
                _, old = cache.popitem(last=False)
                used -= old.numel() * 4
                del old
            cache[key] = tensor(rows, cols)
            used += size
        cache.move_to_end(key)
        result = tensor(frames, cols) @ cache[key].T
        sink.write(result.cpu().contiguous().numpy().tobytes())
        sink.flush()
