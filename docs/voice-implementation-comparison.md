# Voice implementation comparison: aosumi-rena/rynthv

Reference: [aosumi-rena/rynthv, master at b8d7c6f1460259750a15294e6aaf1068572d7ac6](https://github.com/aosumi-rena/rynthv/tree/b8d7c6f1460259750a15294e6aaf1068572d7ac6). MIT, copyright (c) 2026 rynthv; existing repository LICENSE retains the same notice. The reference repository is not modified.

## Adapted in this change

- `src/synthesis/voice/tensor.rs` and `tensor/half.rs`: recognize the reference FP16 matrix resource and decode IEEE binary16 to f32 using the existing float inference path. The layout records 16-bit *on-disk* storage. Exact-length/overflow validation remains; non-finite FP16 weights are rejected. No claim of native FP16 GPU execution or lower runtime RAM usage. Existing integer execution semantics are intentionally unchanged.
- `src/synthesis/voice/revision.rs`: adapt alpha, beta, release and update ordering to catalog display. Do not migrate persisted `VoiceSelection` keys in this change; same numeric revision collisions still remain unavailable rather than silently selecting a different bank.
- `src/synthesis/voice/catalog/artwork.rs`: adapt header/dimension checks to existing external PNG discovery (64 MiB file ceiling, 8192x16384 dimensional ceilings and 32 million pixel ceiling). This is a bounded header preflight, not full PNG validation. Metadata icons use the same check. Embedded artwork is already supported by this project according to the maintainer; it is not part of this port. External PNG preflight remains separate.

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


## Follow-up: phonetic neural execution primitives

Based on the same pinned upstream commit: `inference/ops/rms_normalization.rs`, `inference/ops/attention_relative.rs`, `stages/f0/features/phonetic_context.rs` and `phonetic_context/rotary.rs`, and `phonetic_prepare.rs`.

- RMS normalization is a prepared executable operator, participates in runtime input-shape checks and local-context calculations, and appears in graph diagnostics.
- Rotary attention uses the model-declared head width, window and nonnegative distance penalty, leaving the old zero-penalty attention path unchanged. The phonetic transformer stack uses the upstream residual, RMS and gated feed-forward sequence rather than reinterpreting it as the older context block.
- `PhoneticProjection` executes the validated 73-channel phone affine and language embedding on explicitly named frontend/feature modules. A synthetic fixture tests actual affine weights, language IDs, vowel flags, alias normalization and error handling. This is an independently callable neural component, not yet connected to normal full-song Duration/F0/Timbre dispatch; matching stage topology, score and timing ownership remain prerequisites.
- Existing categorical phones now cache immutable table ownership per prepared tree and reuse resolved vowel classification during F0 preparation. Unknown-phone fallback and language ordering are unchanged.
- Embedded artwork is already available and is removed from the pending migration list. No duplicate implementation.

The full descriptor voice render path, multi-member conditioning and STD engines remain outstanding. Synthetic tests and GitHub Actions do not establish real-bank numerical parity or audio quality.


## Follow-up: descriptor feature-stage routing

The explicitly identified phonetic note frontend and ten-child feature program now route through the shared F0 and existing Acoustic A / 19-child Acoustic B feature preparation. The descriptor projection replaces categorical phone embeddings only for this schema; language embedding, note identity, context stack and direct conditional frame head use validated model ownership. The model configuration's phone/frame widths are interpreted in the newer order. F0 uses the shared convolutional source for the phonetic head, and vowel classification uses the descriptor category. Existing categorical inputs retain their lookup and noise-token semantics.

Full and bounded frame projections use the same model-owned frame head and checked convolution support. For changed descriptor owners, disable approximate local feature/pitch/PCM reuse until a context invalidation contract is established; exact completed-owner cache hits remain separate. The existing score and duration frontend is unchanged. The 16-child newer acoustic root, distinct gap/phoneme ownership semantics, additional speaker conditioning, and actual voicebank validation are not implemented in this change. This is feature-stage integration, not a claim of full AI 2 bank compatibility.

A synthetic typed graph exercises actual descriptor projection, both transformer contexts, expansion, conditional frame output, ownership rejection and full versus bounded frame parity. The test is not a real voicebank audio benchmark. No new artwork work.


## Follow-up: full-rate 16-child timbre program

Adapted from the pinned upstream `timbre/config.rs`, `sampling.rs`, `refinement/sixteen.rs` and `stream/sixteen.rs`. Typed root identity and child count select the separate 16- or 19-child architecture. The new layout has stride 1, a seven-child sampler and a distinct three-child refinement program. Root, sampler and refinement must agree. The streaming DAG retains independent queues for PPG, optional unsummed pointwise mean, pitch/impulse, refinement, spectral and auxiliary outputs. It inserts F0 into the existing 72-channel vocoder contract; the former 19-child downsampling/upsampling path remains separate. Log-pitch conditioning uses the model's normalizer and existing frame records.

The optional PPG mean requires an independent pointwise feature head; dense diagnostic input lacking that head is rejected. The current descriptor feature schema has no pointwise head, so that combination cannot be guessed or substituted. The 16-child program follows the upstream secondary-style conditioning path; independent primary timbre mode control, multi-speaker selection and revised stochastic cadence are not established by this port. Changed owners bypass approximate local edit splicing for the new architecture, preserving exact cache hits. Tests cover root selection, stride and malformed layouts and queue alignment, including absent/missing mean features. No actual bank or end-to-end numerical parity validation has been performed. This is stacked on PR #18 and requires combined CI before merging. No embedded artwork changes.


## Follow-up: version-selected stochastic cadence and vocoder preflight

Reference sources at the pinned MIT upstream commit: `voice/noise_cadence.rs`, `stages/timbre/records/noise.rs`, `voice/vocoder_override.rs` and `voice/vocoder_override/source.rs`.

Native SV2 revisions with numeric base revision above 203 draw acoustic Gaussian noise only on retained stride-end frames. All note and phoneme seed events still advance on every source frame, including skipped frames; absolute prefix replay preserves crop identity. Older and unrecognized revisions retain the previous full-rate draw policy. Unlike the upstream digit-concatenation heuristic, alpha/beta/update suffix digits are not included in the base revision (e.g. 106b10 remains 106). This is a conservative compatibility choice, not a claim of official revision semantics. For stride 1 both policies are identical. Full and progressive rendering share the same configuration; the DNNI content identity includes a cadence marker when enabled, preventing stale output reuse after a sidecar-driven switch. Existing synthetic TrainSV2 fixtures remain on the legacy policy. Tests exercise both salts, non-stride seed events, cropped output, and stride-one equivalence.

`VocoderCandidate::inspect` is an independent preflight for explicitly chosen, standalone local model graph files: bounded read, SHA-256 of the actual bytes, existing embedded model parser, same root identity, sample clock, band count and positional-conditioning presence, and successful stream preparation. No new model extraction or automatic substitution. This API returns the immutable candidate and its fingerprint, but is not yet connected to the user's settings or the voice's render cache identity. It does not establish perceptual compatibility even when the structural contract matches. No arbitrary cross-family substitution.

The upstream gap partition cache requires coordinated changes to score ownership, duration and feature expansion. It has been inspected but is not ported in this change. Tests are synthetic; no actual voicebank timbre or throughput comparison has been measured.


## Follow-up: explicit multi-member conditioning

Adapted from the pinned reference's `voice/speakers.rs` and `voice/member_modes.rs`.
The `subspeaker_config` grammar declares ordered member IDs, names, parts and dB gain. Parsing checks bounds, finite gains, missing/duplicate fields and contiguous IDs. Model-version 1 is unchanged and rejects explicit member metadata. Sidecar and embedded declarations must agree.

F0 and both legacy Acoustic A and Acoustic B (19- and 16-child programs) now have explicit `prepare_member(tree, Option<usize>)` entry points. The member ID owns the fixed identity matrix row and the corresponding named style basis; all acoustic identity consumers use the selected row, including full-rate and downsampled streaming paths. The normal single-voice preparation path still uses the original vector contract. No implicit speaker-zero fallback.

`VoiceInventory::member_vocal_modes` validates exact matrix/list cardinality and reports the intersection of declared public names with each member's pitch/acoustic modes. `validate_member_stages` additionally initializes the F0 and acoustic stage programs for every declared member. Regression fixtures exercise matrix row selection, independent basis ownership and public-name filtering. These APIs are stage-level support: editor track/project selection, member-specific render/cache identity, per-member gain application, duration conditioning and true multi-member audio rendering are not enabled by this change. The gain is parsed and exposed, not yet applied to PCM. No claim of full bank compatibility or audio verification.

This branch is stacked on the 16-child acoustic and noise-cadence work so the new conditioning is implemented for both architectures. Do not merge until the parent branches and this branch have passed CI. External vocoder UI replacement is independently developed in PR #21.


## Follow-up: per-revision external vocoder selection

Inspired by the pinned reference's `voice/vocoder_override.rs`. The editor's voice details now allow choosing/pasting a local standalone DNNI and restoring the original. This is an experimental per-revision setting, stored in synthesis.json; multiple revisions can have different selections. Existing settings omit the field by default. The same revision used by several tracks shares the selection. Saving/reapplying/restoring rescans voices, clears old workers and live PCM, and forces new cache identities. No project/voicebank files or source archives are rewritten.

DNNI v1/v2 use the existing inline model reader; v3 uses the existing signature, index and resource verification path unchanged. v3 must be a standalone archive containing exactly one registered vocoder graph without a voice configuration. Files are bounded to 512 MiB and hashed from the immutable snapshot used for execution. Both original and alternate must prepare as vocoders with identical root identity, condition descriptor, sample clock, band count, positional-sampler presence and voicing/normalizer contract. The replacement must also initialize its complete stream. Models with differing structural contracts are rejected rather than adapted or silently substituted. Structural agreement is necessary but insufficient for timbre quality: training-domain/normalizer and spectral-distribution differences can still sound wrong. No automatic replacement occurs, nor any changes to access control or model authorization.

The original Duration, F0 and Timbre graphs are shared unchanged. The active inventory reports the selected vocoder path and SHA-256; original source file inventory remains available, while prepared-tree summaries reflect the actual replacement graph. The combined original voice identity and replacement content digest key synthesis caching. Changes on disk require voice reload/reapplication; the current worker uses its immutable snapshot. Full validation occurs on the worker, so a saved but incompatible override can fail loading that voice until restored.

For controlled dry-render comparisons, use the existing offline renderer with explicit voice paths (each output must not yet exist):

```sh
rynthv-daw-render --project sample.svp --wav original.wav --voice /path/to/voice
rynthv-daw-render --project sample.svp --wav alternate.wav --voice /path/to/voice --vocoder /path/to/vocoder.dnni
```

Explicit dry rendering without --vocoder deliberately uses the original, regardless of local editor override settings; the editor/normal mix render uses per-revision settings. This allows A/B testing without changing local preferences. The CLI flag requires --voice. Tests cover malformed standalone formats, rejection without changing inventory identity, and revision-scoped settings serialization. No real compatible replacement audio or speed/quality benchmark has been run. The newer 16-child acoustic architecture, descriptor score/duration ownership, multi-speaker and STD engines remain separate work.


Integration note: the 16-child acoustic, retained-noise cadence, member conditioning and external vocoder branches are combined. The replacement preserves the source voice's noise-cadence setting; multi-member project routing is still not enabled.


## Mandarin, sustain and imported Vocal Mode compatibility

- Mandarin X-SAMPA lookup now rejects clearly foreign ARPABET dictionary rows, checks the language-local vocabulary (not merely whether a unified symbol exists), and retries the offline Mandarin dictionary if an installed reading is invalid. Hanzi on an English-default multilingual voice use Mandarin unless the note explicitly selects a language/alphabet or the project supplies a matching English dictionary. Explicit supported phones and project dictionary entries remain authoritative. The reported Studio reference for `亭 / ting` is `th i :n`; this is a narrow legacy compatibility exception, not a blanket conversion of all `-ing` finals. Other `-ing` mappings retain `N`. Dreamtonics' public phoneme table distinguishes `:n` from `N` (https://resource.dreamtonics.com/sv230b1_phoneme_changes.html#mandarin); do not infer universal equality or apply this exception to newer romanized phone inventories. Automatically cached labels can refresh from a valid render, but manual and explicitly timed phonemes remain intact.
- Native SV2 now uses the reference linked-duration approach (aosumi-rena/rynthv, MIT, `score/records.rs` at the pinned commit above). Consecutive inherited identical sustains share a single lexical phone owner while the note rows, pitches, timing, and pitch/timbre retake conditions remain distinct. No repeated vowel attack or per-tie phoneme-position restart is introduced by the frontend. Independent audible overrides, rests, breaths, explicit phone-duration or timing/strength edits remain barriers to linking. Leading consonants of the following syllable are redistributed to the last nonempty duration owner. The old DDS/SV1-compatible timing path remains unchanged. To avoid stale owner-wide phone allocations, the approximate local PCM/feature splice is disabled when either the current or previous phrase has linked durations. Exact owner-cache reuse remains available. This may increase recompute work for edited melismas; real-bank listening tests are required.
- Vocal Mode parameters are filtered only by the receiving model's named columns at sampling time. Unsupported fixed or automated styles never enter the model weights and no longer abort synthesis. Legacy DDS uses only timbre; unavailable pitch/pronunciation components remain serialized. Imported preset names and mode values round-trip; unsupported fixed mode entries can be inspected in a read-only disclosure in the voice panel, and any reset remains an explicit user operation.

Synthetic regression tests cover native phone selection in an English-default multilingual model, incorrect imported ARPABET labels, explicit Mandarin overrides, linked sustain timing and silent gaps, supported/unsupported style sampling and SVP round-trip. These tests and CI cannot establish identical proprietary Studio rendering or real-bank sound quality.


## Follow-up: linked sustains on DDS and vowel-focused timing

The previous native-SV2 linked sustain path now extends to native SV1 (including Flat voices using the native DDS path) and SV2-compatible duration. Native SV1 keeps continuous seconds, while both SV2 duration adapters use their rounded frame grid. The native DDS duration postprocessor validates every linked row, allocates the linked chain once, and splits its derived F0 note clock back into the original pitch-note rows. Positive onset borrowing is placed at the chain tail; a negative correction scales its note durations proportionally. This prevents double-counting the duration of empty linked rows. DDS timbre still consumes phone-owned modulation; different DDS timbre seeds prevent merging, as do different native SV2 duration seeds. Pitch-note rows and pitch retakes remain separate.

In all three duration paths, the model receives the full linked duration, but the extra sustain time is reserved for the original syllable's last vowel/diphthong (or final consonant for a consonant-only reading). Next-note consonants redistributed into the same record are excluded from nucleus selection by their source identity. Initial and final consonants otherwise use the original syllable's duration budget; the native DDS stop/semivowel borrowing mechanism remains active. This is an explicit timing heuristic, not a recovered proprietary Studio algorithm. Manually specified per-phone timing/strength on continuation notes, changed phones, rests and breaths continue to prevent merging. Approximate incremental preview remains disabled for linked phrases.

Regression tests cover all-family score ownership, per-note retake barriers, non-integer DDS duration splitting and nucleus selection after onset redistribution. Real voicebank output, long melisma listening comparisons, and legacy relative phoneme-duration edits on linked continuation notes have not been independently validated.


## Follow-up: sustain phoneme controls and bounded timing

Prepare legacy performance controls before building linked duration records. A source note with non-neutral legacy `dur` or `tNoteOffset`, explicit seconds or newer phoneme attributes is a separate duration owner rather than silently losing its controls in a linked tie. This applies to both the original syllable and its continuation. Unedited ties retain the continuous path. Project values are not rewritten. This deliberately favors an independently articulated note when timing edits conflict with a shared phoneme; a fully continuous edited-tie parameter representation is still future work.

Explicit phoneme syllabification attaches contiguous model-classified coda phones to the preceding vowel, including Mandarin `:n`, `N`, and `:\\i` when valid in the voice vocabulary. It does not guess the syllable boundary of an arbitrary consonant or replace an explicitly authored phone. Frame-based duration boundary allocation now retains the original total phrase frame count even with extreme onset edits or more phones than available frames; it reserves subsequent phone frames when possible and otherwise permits zero-frame phones. This avoids a late F0/timbre mismatch caused by extending the timeline. Native SV1's independent acoustic clock is unchanged.

Tests cover old per-note timing controls on both anchors and continuations, absolute explicit anchor durations, Mandarin coda partitioning, large positive/negative onset offsets and sub-frame phone sequences. These are synthetic regression tests; no audio-quality comparison or proprietary algorithm equivalence is claimed.


## Follow-up: extended language catalogues and rotary controls

Reference: aosumi-rena/rynthv at b8d7c6f1460259750a15294e6aaf1068572d7ac6, MIT, copyright 2026 rynthv. Adapted `model/language.rs`, `score/lyrics/korean/phonology.rs`, `score/lyrics/european/onset.rs`, and the master-knob design in `ui/voice_library/mode_knob.rs`.

- The language enum, SVP language selector and localized labels now recognize French, German, Portuguese and Italian in addition to the original six languages. Voice-declared support is still required. Whole-word pronunciation lookup uses matching `{language}-xsampa-dict.txt` and `{language}-xsampa-phones.txt` resources in the selected dictionary directory; Portuguese additionally accepts the `portuguese-brazil-xsampa-*` filenames. Model-local phone validation prevents inappropriate cross-language unified symbols. Unknown European words require dictionary entries or explicit phones rather than guessed English G2P. The imported onset-cluster rules preserve phoneme order while assigning legal clusters to the next syllable. This is a legacy-alphabet adapter, not a blanket implementation of newer system-symbol inventories or French/Portuguese cross-word liaison. No new third-party dictionary data or model weights are distributed.
- Korean Hangul (precomposed syllables and modern decomposed jamo) is decomposed into onsets, nuclei and codas; the reference phonology applies within-word liaison, nasal assimilation, aspiration and tensification before querying the existing Korean X-SAMPA syllable dictionary. Romanization and explicit supported phones still work. Korean requires matching resources; cross-note word-context processing is not part of this patch.
- The collapsed vocal-mode row has a master knob with three concentric arcs. Dragging applies a shared relative delta to enabled pitch, timbre and pronunciation components using the existing numeric control and undo transaction. Precise number entry sets supported components to a common value; expanded rows retain the independent knobs. Disabled components are not modified by the rotary UI. Basic voice and tuning panels offer a slider/knob presentation switch using the same model-backed parameters, ranges, fine steps, reset and numeric text entry. The switch is a UI-session preference, not a project field. No unsupported model control or expanded style range is introduced.

Regression tests cover all ten IDs and serialization, Hangul decomposition and pronunciation rules, European whole-word lookup and syllabification. Windows/Linux CI, real voicebank pronunciation and GUI interaction tests remain to be verified.


### Spanish pronunciation and persistent controls / user presets

The #25 timing and coda fixes are merged into this branch; native local-phone checks now apply to Spanish as well. Spanish uses a legacy X-SAMPA contextual transducer adapted from the same MIT reference (`score/lyrics/spanish.rs`). A matching installed whole-word dictionary takes precedence; otherwise the built-in rules handle accents, silent h/u, digraphs, rhotics, default seseo and consonant clusters. Unsupported characters/readings do not become guessed English phonemes. This is a rule-based legacy approximation: European distinción selection, newer system alphabets and full pronunciation exception coverage are not implemented. The bank must declare Spanish and accept the resulting local phones.

The slider/knob layout is now a backward-compatible persisted preference, shared by the singer panel and general settings. Vocal Mode user presets adapt the reference's revision-scoped save/apply/delete design using the existing preference storage. The local preset library is capped at 128 entries on creation (256 styles per preset); exact voice ID, revision, style catalogue and supported component mask must match before application. Applying a preset is a single undoable project edit. Only supported mode weights are replaced; unknown modes, disabled components, extension fields, scalar controls and automation remain unchanged. Duplicate names within the same revision are not silently overwritten. This narrower implementation does not import reference preset files or save entire voice/scalar/experiment state. Presets are local, but applied values and selected name survive project serialization.

Synthetic tests cover Spanish offline lookup, installed whole-word overrides, revision/component mismatch, preset serialization and preservation of unknown imported style parameters. The combined branch requires a fresh CI build; GUI operations and actual voicebank audio have not been verified locally.


### System / original phoneme aliases and bounded lexical cache

Adapted the reference phoneme-table.tsv contract and lexical caching design (aosumi-rena/rynthv, MIT, copyright 2026 rynthv, b8d7c6f1460259750a15294e6aaf1068572d7ac6). The optional TSV is read from the existing dictionary directory once per frontend, limited to 4 MiB and 32768 rows. Aliases are language-scoped (with Common fallback), duplicate System entries are rejected and reverse aliases retain ambiguity. Imported `phoneset` and `phonesetOverride` accept System and the original alphabet. Explicit System input needs a matching catalogue entry and one unambiguous valid native candidate. Original input prefers an exact native reading and only attempts aliases for missing spellings. Unmarked legacy input is unchanged. Missing or malformed mapping resources cannot disable the old native path. Conversion never edits voicebank data or source project phonemes; auto-freezing is suppressed for explicitly tagged notes and their inline editor uses the original input label. Automatic legacy dictionary output can try alias recovery for unavailable local symbols. This is not the reference's full model-specific phoneme-conversion programme or a full new System lexicon. No catalogue is bundled and no numerical model revision is used to guess the active alphabet.

Successful raw dictionary/G2P results now have an immutable-frontend-local cache, keyed by language and exact lyric. The cache clears at 4096 entries or an estimated 2 MiB payload budget; lyrics above 1024 bytes and failed results are not retained. Model-dependent validation, aliases, source timing, manual edits and cross-note context are outside the cache. Reloading the frontend reloads resources. Tests cover language separation, duplicate and ambiguous alias rejection, tagged literal lookup with a synthetic model, and cache bounds. French and Portuguese liaison in the reference depends on System-symbol inventories, so those cross-word rewrites are intentionally deferred rather than applying mismatched symbols to legacy banks. Real-bank tests and the combined CI build remain pending.

## Follow-up: Flat continuous absolute-row mixing and R3 normalization diagnostics

Reference: [db458cd](https://github.com/aosumi-rena/rynthv/tree/db458cdfbaf5ea85b618afff9317e2418f01dd94), `src/synthesis/vocal_modes.rs` and `stages/timbre/styles.rs`. The reference reads the second acoustic style child and computes exp(sum(timbre weight * coefficient)); an output-waveform application site has not been established. RynthV validates and exposes this metadata locally in the voice library; it does not apply an assumed gain or use Flat's unverified extra scalar. Invalid optional diagnostic metadata does not fail stage preparation. Flat's absolute rows now use a continuous f64 affine blend (base times 1 minus the sum of weights, plus the weighted targets), then cast to f32. This is not averaging or normalization: a 150% mode still extrapolates, and 100% selects the exact recorded vector. Native DDS and SV2 retain their existing serialized f32 additive path. Synthetic tests cover endpoints, near endpoints, mixed modes and partition invariance. The different native SV1 interpretation in desktop and Android is not resolved by this reference, which rejects ordinary SV1 vocal-mode controls outside its experimental path; no silent conversion of native SV1 is made here.
