"""Exercise the actual Python device pipe, without a physical GPU by default.

Run: python tests/device_worker_protocol.py
Optional hardware: RYNTHV_DEVICE_TEST_BACKEND=cuda or directml.
"""
import os
from pathlib import Path
import struct
import subprocess
import sys
import unittest

import torch

WORKER = Path(__file__).resolve().parents[1] / "src/synthesis/inference/affine/device.py"
BACKEND = os.environ.get("RYNTHV_DEVICE_TEST_BACKEND", "test-cpu")


class DeviceProtocol(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.worker = subprocess.Popen([sys.executable, "-E", "-c", WORKER.read_text(encoding="utf-8"), BACKEND],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        try:
            code = cls.read(1)[0]
            details = cls.message()
            if code != 0:
                raise RuntimeError(details)
            print(details, file=sys.stderr)
        except BaseException:
            cls.worker.kill()
            cls.worker.wait()
            raise

    @classmethod
    def tearDownClass(cls):
        cls.worker.stdin.close()
        try:
            cls.worker.wait(timeout=10)
        except subprocess.TimeoutExpired:
            cls.worker.kill()
            cls.worker.wait()
        cls.worker.stdout.close()

    @classmethod
    def read(cls, n):
        data = cls.worker.stdout.read(n)
        if len(data) != n:
            raise EOFError("Device worker closed its output")
        return data

    @classmethod
    def message(cls):
        return cls.read(struct.unpack("<H", cls.read(2))[0]).decode("utf-8")

    @classmethod
    def tensor_bytes(cls, values):
        return struct.pack("<" + "f" * values.numel(), *values.reshape(-1).tolist())

    @classmethod
    def write(cls, data):
        cls.worker.stdin.write(data)
        cls.worker.stdin.flush()

    @classmethod
    def result(cls, length):
        tag = cls.read(1)[0]
        if tag != 0:
            raise RuntimeError(f"Device response {tag}: {cls.message()}")
        return torch.tensor(struct.unpack("<" + "f" * length, cls.read(4 * length)))

    @classmethod
    def special(cls, opcode, metadata, payload, length):
        metadata = list(metadata) + [0] * (8 - len(metadata))
        cls.write(struct.pack("<12Q", 2**64-1, opcode, payload.numel(), length, *metadata)
                  + cls.tensor_bytes(payload))
        return cls.result(length)

    def test_affine_cache_survives_unsupported_and_transient_requests(self):
        weights = torch.tensor([[1., 2.], [3., 4.]])
        x = torch.tensor([[1., 2.], [5., 6.]])
        for key, expected_hit in [(27, 0), (27, 1), (0, 0), (0, 0), (27, 1)]:
            self.write(struct.pack("<4Q", key, 2, 2, 2))
            self.assertEqual(self.read(1)[0], expected_hit)
            if not expected_hit:
                self.write(self.tensor_bytes(weights))
            self.write(self.tensor_bytes(x))
            torch.testing.assert_close(self.result(4).reshape(2, 2), x @ weights.T)
        with self.assertRaisesRegex(RuntimeError, "Device response 3"):
            self.special(999, [], torch.zeros(1), 1)
        self.write(struct.pack("<4Q", 27, 2, 2, 2))
        self.assertEqual(self.read(1)[0], 1)
        self.write(self.tensor_bytes(x))
        torch.testing.assert_close(self.result(4).reshape(2, 2), x @ weights.T)

    @unittest.skipIf(BACKEND == "directml", "Complex FFT intentionally stays on CPU with DirectML")
    def test_fft_normalization_and_chirp(self):
        torch.manual_seed(7)
        x = torch.randn(16, 64, 2)
        spectrum = self.special(1, [64, 16, 0], x, x.numel()).reshape_as(x)
        recovered = self.special(1, [64, 16, 1], spectrum, x.numel()).reshape_as(x)
        torch.testing.assert_close(recovered / 64, x, atol=2e-5, rtol=2e-5)
        frames, width, count = 16, 17, 64
        coeff = torch.randn(frames, width, 2)
        angle = torch.linspace(-0.01, -0.12, frames, dtype=torch.float64)
        index = torch.arange(width, dtype=torch.float64)
        phase = -angle[:, None] * index[None, :]**2 / 2
        chirp = torch.stack((phase.cos(), -phase.sin()), dim=-1).float()
        payload = torch.stack((coeff, chirp), dim=1)
        actual = self.special(2, [count, width, frames], payload, frames*width).reshape(frames, width)
        exponent = torch.exp(-1j*angle[:, None, None]*index[None, :, None]*index[None, None, :])
        expected = (exponent @ torch.view_as_complex(coeff).to(torch.complex128).unsqueeze(-1)).squeeze(-1).real.float()
        torch.testing.assert_close(actual, expected, atol=2e-5, rtol=2e-5)

    def test_fused_attention_offsets_masks_and_unequal_widths(self):
        torch.manual_seed(11)
        heads, queries, keys, kc, vc, chunk = 3, 11, 19, 5, 7, 4
        q, k, v = torch.randn(heads, queries, kc), torch.randn(heads, keys, kc), torch.randn(heads, keys, vc)
        mask = (torch.arange(keys) % 4 == 0).float()
        scale, penalty, offset, window = kc**-0.5, 0.2, -3, 4
        payload = torch.cat([x.flatten() for x in (q, k, v, mask, torch.tensor([scale, penalty]))])
        result = self.special(3, [heads, queries, keys, kc, vc, window, offset % 2**64, chunk],
                              payload, heads*queries*vc).reshape(heads, queries, vc)
        distance = (torch.arange(queries)[:, None] + offset - torch.arange(keys)[None, :]).abs()
        scores = (q @ k.transpose(-1, -2))*scale
        scores = torch.where(mask.bool(), -1e10, scores)
        scores -= distance.float()*penalty
        scores = torch.where(distance > window, -1e10, scores)
        maximum = scores.amax(dim=-1, keepdim=True)
        normalizer = maximum + (scores-maximum).exp().sum(dim=-1, keepdim=True).log()
        expected = (scores-normalizer).exp() @ v
        torch.testing.assert_close(result, expected, atol=2e-5, rtol=2e-5)

    def test_gru_reset_after_checkpoint(self):
        torch.manual_seed(17)
        frames, inputs, hidden = 21, 5, 7
        x, h = torch.randn(frames, inputs)*0.3, torch.randn(hidden)*0.2
        wi, wh = torch.randn(3*hidden, inputs)*0.2, torch.randn(3*hidden, hidden)*0.2
        bi, bh = torch.randn(3*hidden)*0.1, torch.randn(3*hidden)*0.1
        payload = torch.cat([t.flatten() for t in (x,h,wi,wh,bi,bh)])
        actual = self.special(4, [frames, inputs, hidden], payload, frames*hidden).reshape(frames,hidden)
        expected = []
        for row in x:
            ir, iz, inn = (wi @ row + bi).chunk(3)
            hr, hz, hn = (wh @ h + bh).chunk(3)
            reset, update = (ir+hr).sigmoid(), (iz+hz).sigmoid()
            h = update*h + (1-update)*(inn+reset*hn).tanh()
            expected.append(h)
        torch.testing.assert_close(actual, torch.stack(expected), atol=2e-5, rtol=2e-5)


if __name__ == "__main__":
    unittest.main(verbosity=2)
