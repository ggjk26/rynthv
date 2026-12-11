use rynthv::synthesis::{settings::SynthesisSettings, voice::VoiceResources};
use std::{ffi::OsString, path::PathBuf};

use super::context::ContextImport;

pub const HELP: &str = r#"RynthV synthesis tools

  rynthv-synth render-score --input SCORE.json --wav OUTPUT.wav [OPTIONS]
  rynthv-synth render-vocoder --input FRAMES.json --wav OUTPUT.wav [--chunk-frames N] [--dump-stages FILE] [--quantization float|native] [--dsp smooth|reference] [OPTIONS]
  rynthv-synth inspect-voice [OPTIONS]
  rynthv-synth prepare-voice [OPTIONS]
  rynthv-synth import-context --context-file CONTEXT.json [OPTIONS]
  rynthv-synth import-context --identity U64 [OPTIONS]
  rynthv-synth import-context --process-id PID [OPTIONS] (Windows x64 only)
  rynthv-synth import-context --session-file PATH [OPTIONS] (Windows x64 only)
  rynthv-synth plan-project --project RVP_OR_SVP [OPTIONS]
  rynthv-synth run-module --file INDEX --tree INDEX --node INDEX --input JSON [OPTIONS]
  rynthv-synth resolve-phone --file INDEX --tree INDEX --language NAME --phone TOKEN [OPTIONS]

OPTIONS: --voice PATH --output REPORT.json
Omitting --voice uses the voice selected in the saved RynthV synthesis settings.
--voice names an exact SV2 revision, binary SV1 NOFS, or Flat NOFS-JSON file.
A voice directory with a single .nofs file is also accepted.
--sv2-duration FILE supplies a matching missing SV2 Duration stage for this invocation.
--flat-models DIR overrides the configured Flat models directory.
--flat-timing FILE overrides the selected Flat Timing model by matching its ID.
For Flat legacy DNNI v3, set RYNTHV_FLAT_LEGACY_KEY to the local 64-digit hex key.
import-context saves a model condition for the selected SV2 or SV2-compatible
voice. Provide exactly one source: --context-file reads a RynthV context file;
--identity accepts a decimal or 0x-prefixed hexadecimal U64. Both work on all
supported platforms. --process-id reads an already-running supported SV2 online
session on Windows x64. --session-file reads an explicitly supplied SV2 session
file on Windows x64 without requiring a running editor. A file path is required;
no default directory is searched. Contexts are imported only on request; loading
a voice reads only the saved RynthV context. Native SV1 voices do not need model
contexts.
Only the matching voice and model generation are imported; raw session data and
model-condition values are not printed in the report.
render-score: --dump-duration FILE (write the predicted and applied phone timeline)
              --dump-acoustic FILE (write physical 72-channel frames for render-vocoder)
              --profile FILE (requires a build with --features synth-profile)
              --duration-identity U64 (explicit research conditioning;
              otherwise uses the saved RynthV context;
              not used by original SV1 models)

render-score takes explicit note/phone records and writes native float32 WAV.
See examples/synthesis/mandarin-phrase.json for the score format.
render-vocoder takes a flat frame-major array of physical 72-channel acoustics.
It bypasses score, duration, F0 prediction and timbre; optional --chunk-frames
checks the same model through a bounded streaming schedule. --dump-stages
writes diagnostic tensors from an independent full parameter pass plus PCM.
run-module takes a flat frame-major f32 JSON array and returns intermediate
model values, not audio. Indices are zero-based.
"#;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Inspect,
    Prepare,
    ImportContext,
    Plan,
    RunModule,
    ResolvePhone,
    RenderScore,
    RenderVocoder,
}

pub struct Args {
    pub command: Command,
    pub voice: PathBuf,
    pub resources: VoiceResources,
    pub output: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub module: Option<ModuleArgs>,
    pub phone: Option<PhoneArgs>,
    pub render: Option<RenderArgs>,
    pub vocoder: Option<VocoderArgs>,
    pub context: Option<ContextImport>,
}

pub struct VocoderArgs {
    pub input: PathBuf,
    pub wav: PathBuf,
    pub chunk_frames: Option<usize>,
    pub dump_stages: Option<PathBuf>,
    pub native_fixedpoint: bool,
    pub reference_dsp: Option<bool>,
}

pub struct RenderArgs {
    pub input: PathBuf,
    pub wav: PathBuf,
    pub duration_identity: Option<u64>,
    pub dump_duration: Option<PathBuf>,
    pub dump_acoustic: Option<PathBuf>,
    #[cfg(feature = "synth-profile")]
    pub profile: Option<PathBuf>,
}

pub struct PhoneArgs {
    pub file: usize,
    pub tree: usize,
    pub language: String,
    pub token: String,
}

pub struct ModuleArgs {
    pub file: usize,
    pub tree: usize,
    pub node: usize,
    pub input: PathBuf,
}

impl Args {
    pub fn parse() -> Result<Option<Self>, String> {
        let mut args = std::env::args_os().skip(1);
        let Some(command) = args.next() else {
            return Ok(None);
        };
        let command = match command.to_str() {
            Some("--help" | "-h") => return Ok(None),
            Some("inspect-voice") => Command::Inspect,
            Some("prepare-voice") => Command::Prepare,
            Some("import-context") => Command::ImportContext,
            Some("plan-project") => Command::Plan,
            Some("run-module") => Command::RunModule,
            Some("resolve-phone") => Command::ResolvePhone,
            Some("render-score") => Command::RenderScore,
            Some("render-vocoder") => Command::RenderVocoder,
            _ => {
                return Err(format!(
                    "Unknown command: {}\n{HELP}",
                    command.to_string_lossy()
                ));
            }
        };
        let mut values = std::collections::BTreeMap::new();
        while let Some(option) = args.next() {
            let key = option
                .to_str()
                .filter(|key| {
                    [
                        "--voice",
                        "--sv2-duration",
                        "--flat-models",
                        "--flat-timing",
                        "--process-id",
                        "--session-file",
                        "--context-file",
                        "--identity",
                        "--output",
                        "--project",
                        "--file",
                        "--tree",
                        "--node",
                        "--input",
                        "--language",
                        "--phone",
                        "--wav",
                        "--duration-identity",
                        "--dump-duration",
                        "--dump-acoustic",
                        "--chunk-frames",
                        "--dump-stages",
                        "--quantization",
                        "--dsp",
                        "--profile",
                    ]
                    .contains(key)
                })
                .ok_or_else(|| format!("Unknown option: {}", option.to_string_lossy()))?;
            if values.contains_key(key) {
                return Err(format!("Repeated option: {key}"));
            }
            let value = args
                .next()
                .filter(|value| !value.to_string_lossy().starts_with("--"))
                .ok_or_else(|| format!("Missing value for {key}"))?;
            values.insert(key.to_owned(), value);
        }
        let context = if command == Command::ImportContext {
            Some(ContextImport::parse(&mut values)?)
        } else {
            None
        };
        let settings = SynthesisSettings::load().map(|(settings, backup)| {
            if let Some(backup) = backup {
                eprintln!("已用内置配置恢复合成设置。原文件备份在 {}", backup.display());
            }
            settings
        });
        let mut resources = settings.as_ref().map(SynthesisSettings::voice_resources)
            .unwrap_or_default();
        if let Some(path) = values.remove("--sv2-duration") {
            resources.sv2_duration = Some(PathBuf::from(path));
        }
        if let Some(path) = values.remove("--flat-models") {
            resources.flat_models = Some(PathBuf::from(path));
        }
        if let Some(path) = values.remove("--flat-timing") {
            resources.flat_timing = Some(PathBuf::from(path));
        }
        let voice = match values.remove("--voice") {
            Some(path) => PathBuf::from(path),
            None => settings.as_ref().map_err(Clone::clone)?.selected_directory(&resources)?,
        };
        let output = values.remove("--output").map(PathBuf::from);
        let project = if command == Command::Plan {
            Some(PathBuf::from(
                values
                    .remove("--project")
                    .ok_or("plan-project requires --project SVP")?,
            ))
        } else {
            None
        };
        let module = if command == Command::RunModule {
            Some(ModuleArgs {
                file: index(values.remove("--file"), "--file")?,
                tree: index(values.remove("--tree"), "--tree")?,
                node: index(values.remove("--node"), "--node")?,
                input: PathBuf::from(
                    values
                        .remove("--input")
                        .ok_or("run-module requires --input JSON")?,
                ),
            })
        } else {
            None
        };
        let phone = if command == Command::ResolvePhone {
            Some(PhoneArgs {
                file: index(values.remove("--file"), "--file")?,
                tree: index(values.remove("--tree"), "--tree")?,
                language: required_text(values.remove("--language"), "--language")?,
                token: required_text(values.remove("--phone"), "--phone")?,
            })
        } else {
            None
        };
        let render = if command == Command::RenderScore {
            let profile = values.remove("--profile").map(PathBuf::from);
            if profile.is_some() && !cfg!(feature = "synth-profile") {
                return Err("--profile requires cargo build --release --features synth-profile --bin rynthv-synth".into());
            }
            let duration_identity = values
                .remove("--duration-identity")
                .map(|value| {
                    let text = value.to_str().ok_or("Identity must be UTF-8")?;
                    if let Some(hex) = text.strip_prefix("0x") {
                        u64::from_str_radix(hex, 16)
                    } else {
                        text.parse()
                    }
                    .map_err(|_| "Identity must be a u64 decimal or 0x-prefixed hexadecimal number")
                })
                .transpose()?;
            Some(RenderArgs {
                input: PathBuf::from(
                    values
                        .remove("--input")
                        .ok_or("render-score requires --input JSON")?,
                ),
                wav: PathBuf::from(
                    values
                        .remove("--wav")
                        .ok_or("render-score requires --wav FILE")?,
                ),
                duration_identity,
                dump_duration: values.remove("--dump-duration").map(PathBuf::from),
                dump_acoustic: values.remove("--dump-acoustic").map(PathBuf::from),
                #[cfg(feature = "synth-profile")]
                profile,
            })
        } else {
            None
        };
        let vocoder = if command == Command::RenderVocoder {
            let chunk_frames = values.remove("--chunk-frames")
                .map(|v| index(Some(v), "--chunk-frames"))
                .transpose()?;
            if chunk_frames.is_some_and(|n| n == 0 || n > 4096) {
                return Err("--chunk-frames must be within 1..=4096".into());
            }
            let input = PathBuf::from(values.remove("--input")
                .ok_or("render-vocoder requires --input JSON")?);
            let wav = PathBuf::from(values.remove("--wav")
                .ok_or("render-vocoder requires --wav FILE")?);
            let dump_stages = values.remove("--dump-stages").map(PathBuf::from);
            let native_fixedpoint = match values.remove("--quantization") {
                None => false,
                Some(value) => match value.to_str() {
                    Some("float") => false,
                    Some("native") => true,
                    _ => return Err("--quantization must be float or native".into()),
                },
            };
            let reference_dsp = match values.remove("--dsp") {
                None => None,
                Some(value) => match value.to_str() {
                    Some("smooth") => Some(false),
                    Some("reference") => Some(true),
                    _ => return Err("--dsp must be smooth or reference".into()),
                },
            };
            let mut paths = std::collections::BTreeSet::new();
            for path in [Some(&input), Some(&wav), output.as_ref(), dump_stages.as_ref()].into_iter().flatten() {
                let path = std::fs::canonicalize(path).or_else(|_| std::path::absolute(path))
                    .map_err(|e| e.to_string())?;
                if !paths.insert(path) {
                    return Err("Input, WAV, and report must be different files".into());
                }
            }
            Some(VocoderArgs { input, wav, chunk_frames, dump_stages, native_fixedpoint, reference_dsp })
        } else {
            None
        };
        if let Some(render) = &render {
            let mut paths = std::collections::BTreeSet::new();
            for path in [Some(&render.input), Some(&render.wav), render.dump_duration.as_ref(), render.dump_acoustic.as_ref(), output.as_ref()]
                .into_iter().flatten()
            {
                let path = std::fs::canonicalize(path).or_else(|_| std::path::absolute(path))
                    .map_err(|error| error.to_string())?;
                if !paths.insert(path) { return Err("Input, WAV, diagnostic dumps, and report must be different files".into()); }
            }
        }
        if !values.is_empty() {
            return Err(format!(
                "Options are not valid for this command: {}",
                values.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        Ok(Some(Self {
            command,
            voice,
            resources,
            output,
            project,
            module,
            phone,
            render,
            vocoder,
            context,
        }))
    }
}

fn index(value: Option<OsString>, name: &str) -> Result<usize, String> {
    value
        .and_then(|value| value.to_str().and_then(|text| text.parse().ok()))
        .ok_or_else(|| format!("This command requires {name} with a nonnegative index"))
}

fn required_text(value: Option<OsString>, name: &str) -> Result<String, String> {
    value
        .and_then(|value| value.into_string().ok())
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("resolve-phone requires nonempty UTF-8 {name}"))
}
