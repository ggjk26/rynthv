# Voice implementation comparison: aosumi-rena/rynthv

Reference: [aosumi-rena/rynthv, master at b8d7c6f1460259750a15294e6aaf1068572d7ac6](https://github.com/aosumi-rena/rynthv/tree/b8d7c6f1460259750a15294e6aaf1068572d7ac6). MIT, copyright (c) 2026 rynthv; existing repository LICENSE retains the same notice. The reference repository is not modified.

## Adapted in this change

- `src/synthesis/voice/tensor.rs` and `tensor/half.rs`: recognize the reference FP16 matrix resource and decode IEEE binary16 to f32 using the existing float inference path. The layout records 16-bit *on-disk* storage. Exact-length/overflow validation remains; non-finite FP16 weights are rejected. No claim of native FP16 GPU execution or lower runtime RAM usage. Existing integer execution semantics are intentionally unchanged.
- `src/synthesis/voice/revision.rs`: adapt alpha, beta, release and update ordering to catalog display. Do not migrate persisted `VoiceSelection` keys in this change; same numeric revision collisions still remain unavailable rather than silently selecting a different bank.
- `src/synthesis/voice/catalog/artwork.rs`: adapt header/dimension checks to existing external PNG discovery (64 MiB file ceiling, 8192x16384 dimensional ceilings and 32 million pixel ceiling). This is a bounded header preflight, not full PNG validation. Metadata icons use the same check. Embedded artwork extraction is not added.

## Candidate follow-ups (not implemented)

| Reference files | Engineering value | Integration prerequisite |
| --- | --- | --- |
| `voice/standard/`, `engine/standard/`, `r1_std/`, `r2_std/` | Separate Standard-bank synthesis paths | Native dependencies, bank descriptors, score/phoneme preparation, engine dispatch, incremental rendering, and real-bank fixtures. Do not label STD as AI or route it through the AI vocoder. |
| `voice/speakers.rs`, `voice/member_modes.rs` | Per-speaker conditioning and vocal-mode ownership | Model shape validation, per-member controls, cache identity, native project round trips, and multi-member fixtures. |
| `voice/phonetic.rs`, `voice/phonetic/basis.rs` | Explicit language-specific phonetic descriptor features | Verify model-declared input shapes and stage integration; preserve current dictionary and explicit-phone handling. |
| `voice/vocoder_override.rs` | Explicit, validated alternate vocoder source and cache | Match conditioning/layout/sample rate and complete source fingerprints; no automatic substitution across voice families. |
| `voice/catalog/names.rs` | Localized display names without changing canonical voice binding | Separate localized display fields and exact-match translations with bounded reads. |

No private runtime identity extraction, access-control changes or encrypted-model materialization are included. No model weights, voicebank files or runtime secrets are redistributed. Real voicebank compatibility and sound quality must be measured separately; these changes only broaden the supported tensor storage representation and improve catalog behavior. Regression cases are synthetic and CI is required before merging.
