# Vocoder reference validation

The TrainSV repository's current main branch (`pyproject.toml` version 1.0.0)
contains a differentiable NHV implementation in `opensv_train/vocoder.py`.
It is an independent reference, not an official Synthesizer V Studio
implementation. The separate TrainSV 1.3 (SV1) and 2.1 (SV2) sources have not
yet been reviewed. Keep the supported model and family contracts separate.

## Confirmed comparisons

| Area | TrainSV main | RynthV | Status |
| --- | --- | --- | --- |
| Physical frame layout | 72 channels, log of positive F0 at index 1 | Same | Shared diagnostic input |
| _vocfv2 overwrite flag | Explicitly sets voicing to one for source and neural conditions | Supports 0/1 model flag on both paths | Implemented; other values rejected |
| Range normalization | Clamp denominator to 1e-5 and result to target bounds | Add 1e-5 to denominator; clip ratio to [-1, 1] | Compare actual normalized activations before changing recovered behavior |
| LF source | Binary voicing, cumulative phase, integer count normalization | Continuous source confidence, trapezoidal voiced phase, continuous count and Nyquist taper | Intentional/experimental differences; listening and same-input evidence required |
| Final spectral overlap | Exactly one analysis window per acoustic frame | Last spectral response held for residual overlap | Boundary difference; check end-of-phrase samples |
| Residual synthesis bank | Initial subband frames held and accumulated | Centered overlap-add | Check impulse and intermediate output on exact model |
| Native SV2 positional condition | Not present in this main-branch 13-child reference | Supports positional GRU child where present | Requires the separate SV2 reference |
| Root noise gain / sample-domain normalizer | Not applied by this reference | Parsed, not applied | No verified semantics; do not apply arbitrary gain |

## Local reproduction (no model uploads)

Use the same authorized voice revision and exact vocoder model in both tools.
For repeatable CPU comparisons, unset `RYNTHV_INFERENCE` or set it to
`cpu` and set all family calibration environment variables to zero. The
headless command has no track effects. Use a short score so the acoustic
dump is within 16 MiB.

```powershell
rynthv-synth render-score --voice VOICE_PATH --input SCORE.json --wav score.wav --dump-acoustic frames.json
rynthv-synth render-vocoder --voice VOICE_PATH --input frames.json --wav rynthv.wav --output rynthv.json
rynthv-synth render-vocoder --voice VOICE_PATH --input frames.json --wav rynthv-chunked.wav --chunk-frames 17
python scripts/compare_trainsv_vocoder.py --trainsv TRAIN_SV_CHECKOUT --model MATCHING_VOCODER.dnni --frames frames.json --output-dir reference --rynthv-wav rynthv.wav
python scripts/compare_vocal_timbre.py rynthv.wav rynthv-chunked.wav
```

The first command may require the regular saved voice-specific duration
conditioning for SV2; the isolated vocoder commands do not use duration
conditioning. All input rows include the actual pre-vocoder physical acoustic
features, including model context outside the visible crop. Compare the two
isolated outputs, not the cropped score WAV. The Python reference adapter
targets the supported 13-child NHV API only and must be updated for newer
TrainSV versions if their APIs differ.

Metrics are diagnostic, not a perceptual or bit-exact equivalence claim.
Always compare the same model weights, frame clock, calibration, and inputs.
Do not commit voice files, intermediate acoustic frames, or private recordings
to the repository.
