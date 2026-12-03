#!/usr/bin/env python3
"""Run a local TrainSV NHV reference on RynthV's pre-vocoder feature dump.

Supports the TrainSV main NHV API and the supplied TrainSV2 2.1 SV2 API.
The result is an independent reference, not official-engine equivalence.
Use a vocoder DNNI from your own authorized voice resources, matching the
RynthV voice exactly. No weights, features or audio are uploaded.
"""
import argparse
import json
import inspect
from pathlib import Path
import sys

import numpy as np
from scipy.io import wavfile

from compare_vocal_timbre import compare, read_audio


def stats(x):
    x = np.asarray(x, dtype=np.float64)
    if not x.size or not np.isfinite(x).all():
        raise ValueError("Empty or non-finite reference result")
    return {"shape": list(x.shape), "rms": float(np.sqrt(np.mean(x*x))),
            "peak": float(np.max(np.abs(x)))}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--trainsv", type=Path, required=True, help="Local TrainSV source checkout")
    p.add_argument("--model", type=Path, required=True,
                   help="Matching SV1 vocoder DNNI or local SV2 model directory containing manifest.json")
    p.add_argument("--family", choices=["sv1", "sv2"], default="sv1")
    p.add_argument("--reference-quantization", choices=["default", "float", "native"], default="default")
    p.add_argument("--rynthv-stages", type=Path, help="RynthV render-vocoder --dump-stages JSON")
    p.add_argument("--dump-stages", action="store_true", help="Write local reference tensors for controlled DSP/arithmetic comparison")
    p.add_argument("--frames", type=Path, required=True, help="RynthV --dump-acoustic JSON")
    p.add_argument("--output-dir", type=Path, required=True)
    p.add_argument("--rynthv-wav", type=Path, help="RynthV render-vocoder result, not cropped score WAV")
    p.add_argument("--device", default="cpu", choices=["cpu", "cuda"])
    args = p.parse_args()
    package = "trainsv2" if args.family == "sv2" else "opensv_train"
    if not (args.trainsv / package / "vocoder.py").is_file():
        p.error(f"--trainsv must contain the {package} package with vocoder.py")
    if args.frames.stat().st_size > 16 * 1024 * 1024:
        p.error("Acoustic dump exceeds 16 MiB")
    values = np.asarray(json.loads(args.frames.read_text(encoding="utf-8")), dtype=np.float32)
    if values.ndim != 1 or not values.size or values.size % 72 or not np.isfinite(values).all():
        p.error("Expected a flat nonempty finite 72-channel acoustic array")
    values = values.reshape(-1, 72)
    if np.any(values[:, 1] <= 0):
        p.error("Physical F0 must be positive")
    sys.path.insert(0, str(args.trainsv.resolve()))
    import torch
    if args.family == "sv2":
        from trainsv2.sv2 import Sv2Model
        from trainsv2.vocoder import Vocoder
        root = Sv2Model.load(args.model).trees["vocoder"]
    else:
        from opensv_train.dnni import DnniFile
        from opensv_train.vocoder import Vocoder
        root = DnniFile.load(args.model)
    torch.set_float32_matmul_precision("highest")
    if args.device == "cuda":
        torch.backends.cuda.matmul.allow_tf32 = False
    kwargs = {}
    if args.reference_quantization != "default":
        if "native_quantization" not in inspect.signature(Vocoder).parameters:
            p.error("Selected TrainSV version does not expose native_quantization")
        kwargs["native_quantization"] = args.reference_quantization == "native"
    model = Vocoder(root, **kwargs).to(args.device).eval()
    if model.sample_rate != 48000 or model.hop != 240:
        raise ValueError("Reference must use the same 48 kHz / 240-sample frame clock")
    with torch.inference_mode():
        out = model(torch.from_numpy(values).to(args.device),
                    source_gradient=False, deterministic_noise=True)
    # The main-branch dataclass names are checked explicitly, rather than
    # silently treating an unsupported version as an equivalent reference.
    stages = out.stages
    periodic, aperiodic = (x.detach().cpu().numpy().reshape(-1).astype(np.float32)
                           for x in (out.periodic, out.aperiodic))
    if periodic.size != len(values) * 240 or aperiodic.size != periodic.size:
        raise ValueError("TrainSV output does not match the common acoustic frame clock")
    report = {"scope": "TrainSV NHV reference, not official-engine equivalence",
              "family": args.family, "reference_quantization": args.reference_quantization,
              "acoustic_frames": len(values), "sample_rate": 48000,
              "periodic": stats(periodic), "aperiodic": stats(aperiodic),
              "combined": stats(periodic + aperiodic),
              "stages": {name: stats(stages[name].detach().cpu().numpy())
                         for name in ("normalized", "shape", "excitation", "modulation", "residual")}}
    if args.rynthv_stages or args.dump_stages:
        def numpy(t):
            return t.detach().cpu().numpy()
        shape = numpy(stages["shape"]).astype(np.float64)
        rd = (0.1 + 2.9 / (1 + np.exp(-np.clip(shape, -700, 700)))).astype(np.float32)
        expected = {
            "normalized": numpy(stages["normalized"]), "rd": rd,
            "modulation_parameters": numpy(stages["modulation_parameters"]),
            "periodic": periodic, "aperiodic": aperiodic, "samples": periodic + aperiodic,
        }
        for i, spectrum in enumerate(stages["spectra"]):
            expected[f"spectra{i}"] = numpy(spectrum)
        if args.rynthv_stages:
            from compare_flat_capture import metric
            actual = json.loads(args.rynthv_stages.read_text(encoding="utf-8"))
            report["same_input_stage_comparison"] = {k: metric(v, actual[k]) for k,v in expected.items()}
    args.output_dir.mkdir(parents=True, exist_ok=True)
    if args.dump_stages:
        np.savez_compressed(args.output_dir / "reference_stages.npz",
                            **{k: np.asarray(v, dtype=np.float32) for k, v in expected.items()})
    for name, data in (("reference", periodic + aperiodic),
                       ("reference_periodic", periodic), ("reference_aperiodic", aperiodic)):
        wavfile.write(args.output_dir / (name + ".wav"), 48000, data)
    if args.rynthv_wav:
        report["waveform_comparison"] = compare(
            read_audio(args.output_dir / "reference.wav"), read_audio(args.rynthv_wav))
    (args.output_dir / "report.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
