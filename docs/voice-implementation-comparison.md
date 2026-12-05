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


## Follow-up: model-owned Vocal Modes and phonetic descriptors

Reference sources at the same pinned commit:
- `voice/speakers.rs` and `voice/inventory/styles.rs`: named basis ownership and strict label parsing.
- `voice/config.rs`: explicitly empty model-version 2 style configuration.
- `voice/phonetic.rs` and `voice/phonetic/basis.rs`: 16 named descriptors and the 73-channel numerical basis.

SV2 full synthesis, legacy acoustic A and progressive acoustic B now sample pronunciation/timbre controls in the acoustic model's serialized name order rather than catalogue presentation order. F0 retains its own independent name order. Named bases reject duplicate/empty names and mismatches between names and the number of non-neutral vectors. Older unnamed layouts retain the declared order only when the vector count agrees; DDS/Flat mapping remains unchanged. Explicitly empty model-version 2 `style_config` no longer blocks configuration parsing. Missing declarations still require further catalogue work, and this does not expose hidden modes automatically or implement multi-speaker conditioning.

The phonetic resource parser validates named field order, dimensions, enumeration entries, descriptor categories, bounded lengths, exact consumption and language-specific/common phone lookup. It implements the reference 73-channel expansion (8 scalar, 16 continuous basis, 49 categorical channels). NaN missing-value sentinels follow the reference basis; infinities and invalid categorical values are rejected. The prepared-tree diagnostic includes the resource's node, languages, entry count, feature width and validation errors, with `inference_supported: false`. Descriptor resources remain non-executable in the current renderer. Model-specific duration, F0 and timbre frontends and explicit phone routing still need to be integrated and tested before enabling descriptor-based synthesis.

PR #15 initially failed compilation because two additional FloatMatrix patterns did not account for stored_bits; those patterns are now corrected in duration encoding and F0 feature preparation. The corrected FP16 build and this follow-up must pass CI. Tests cover synthetic name ordering, invalid declarations, truncated descriptor data, language fallback, categorical bounds and basis normalization. No real-bank audio quality claim is made.
