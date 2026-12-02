//! Full-rate SV2 acoustic_a decoder. It is deliberately separate from the
//! 19-child acoustic_b streaming DAG: the two U-Net samplers and prior
//! embedding operate on different inputs and at different rates.
use super::{
    features::{assemble_normalized_acoustics, insert_vocoder_pitch, pitch_embedding},
    TimbreOutput, TimbreRequest, TimbreStyles, PreparedTimbreFeatures,
    records::{AcousticPhone, RecordsConfig, RecordsInput},
};
use crate::synthesis::{
    inference::{ModelRuntime, Sequence},
    stages::f0::{TimedPhone, frontend::{FrontendNote, NoteFrontend, NoteFeatures}, features::{FeatureNetwork, FeatureInputs, FrameFeatureInputs, FeatureRows}},
    voice::{PreparedTree, PreparedModule, Result, VoiceError},
};

pub const LEGACY_TIMBRE_ROOT_TYPE_ID: [u8; 16] = [
    0x3d, 0xe8, 0x38, 0x06, 0x8c, 0x36, 0xd8, 0xa9,
    0x93, 0xdc, 0x8e, 0x8e, 0xd6, 0x67, 0xe9, 0xbe,
];
const PRIOR: [u8; 16] = [
    0x4e,0x8a,0x08,0xad,0xd9,0xf3,0xdf,0x62,0x15,0x34,0x61,0x4f,0x81,0xad,0xbb,0x3e,
];
const SAMPLER: [u8; 16] = [
    0x93,0x6a,0x61,0x42,0x05,0x6f,0x2d,0x72,0x0b,0xd3,0x18,0xe8,0x65,0x67,0x8c,0xa9,
];
const EMPTY: [u8; 16] = [
    0xd8,0x9e,0x1b,0x8a,0x6c,0x01,0xd9,0x3d,0x18,0xa8,0xd1,0xa7,0x40,0x1e,0x1c,0x0e,
];

/// Explicit full-rate inputs. Frame features must already include the
/// legacy encoder's identity and per-frame timbre conditioning. No noise
/// or features are invented here.
pub struct LegacyTimbreConditions<'a> {
    pub frame_features: &'a Sequence,
    pub normalized_pitch: &'a [f32],
    pub phone_impulse: &'a [f32],
    pub pitch_hz: &'a [f32],
    pub controls: &'a Sequence,
    pub first_noise: &'a Sequence,
    pub second_noise: &'a Sequence,
    /// Per-frame blended pronunciation vector, including neutral style.
    pub pronunciation: &'a Sequence,
}

pub struct LegacyTimbreNetwork<'a> {
    tree: &'a PreparedTree,
    children: [usize; 16],
    prior: [usize; 3],
    sampler: [usize; 7],
    pub first_noise_width: usize,
    pub second_noise_width: usize,
    pub pitch_width: usize,
    embedding_width: usize,
    embedding_scale: f32,
    feature_network: FeatureNetwork<'a>,
    styles: TimbreStyles,
}

impl<'a> LegacyTimbreNetwork<'a> {
    pub fn prepare(tree: &'a PreparedTree) -> Result<Self> {
        let root = tree.node(tree.root_index())?;
        if root.type_id != LEGACY_TIMBRE_ROOT_TYPE_ID {
            return Err(VoiceError::new("Expected SV2 acoustic_a root"));
        }
        let children: [usize;16] = root.children.as_slice().try_into()
            .map_err(|_| VoiceError::new("Acoustic A must have sixteen children"))?;
        let payload = tree.payload(tree.root_index())?;
        let [first_noise_width, second_noise_width, pitch_width] = dimensions(&payload)?;
        let prior = tree.node(children[10])?;
        let sampler = tree.node(children[15])?;
        if prior.type_id != PRIOR || sampler.type_id != SAMPLER {
            return Err(VoiceError::new("Unexpected acoustic A prior or sampler type"));
        }
        let prior: [usize;3] = prior.children.as_slice().try_into()
            .map_err(|_| VoiceError::new("Acoustic A prior needs three children"))?;
        let sampler: [usize;7] = sampler.children.as_slice().try_into()
            .map_err(|_| VoiceError::new("Acoustic A sampler needs seven children"))?;
        for node in [prior[0], sampler[0]] {
            let node = tree.node(node)?;
            if node.type_id != EMPTY || node.payload_bytes != 0 || !node.children.is_empty() {
                return Err(VoiceError::new("Acoustic A optional slot is not empty"));
            }
        }
        for node in [sampler[2],sampler[5]] {
            if !matches!(&tree.node(node)?.module, PreparedModule::SamplerNetwork) {
                return Err(VoiceError::new("Acoustic A needs two U-Net sampler operators"));
            }
        }
        let sampler_payload = tree.payload(children[15])?;
        if sampler_payload.len() < 16 {
            return Err(VoiceError::new("Acoustic A sampler configuration is truncated"));
        }
        let embedding_width = u16::from_le_bytes([sampler_payload[10],sampler_payload[11]]) as usize;
        let embedding_scale = f32::from_le_bytes(sampler_payload[12..16].try_into().unwrap());
        if embedding_width == 0 || embedding_width % 2 != 0 || !embedding_scale.is_finite() {
            return Err(VoiceError::new("Invalid acoustic A time embedding"));
        }
        if tree.range_normalizer(children[3])?.channels() != 71 {
            return Err(VoiceError::new("Acoustic A needs a 71-channel output normalizer"));
        }
        let feature_network = FeatureNetwork::prepare(tree, children[7])?;
        let styles = TimbreStyles::prepare(tree, children[1])?;
        let config = feature_network.configuration();
        let identity = tree.tensor(children[4])?.vector()
            .ok_or_else(|| VoiceError::new("Acoustic A identity is not a vector"))?;
        if config.style_channels != identity.len() || config.style_channels == 0
            || config.condition_channels != styles.neutral.len()
            || config.condition_channels == 0 {
            return Err(VoiceError::new("Acoustic A identity or timbre conditioning width mismatch"));
        }
        NoteFrontend::prepare(tree, children[0])?;
        Ok(Self { tree, children, prior, sampler, first_noise_width, second_noise_width,
            pitch_width, embedding_width, embedding_scale, feature_network, styles })
    }

    /// Detect the architecture by its model root, not the voice label.
    pub fn matches(tree: &PreparedTree) -> Result<bool> {
        Ok(tree.node(tree.root_index())?.type_id == LEGACY_TIMBRE_ROOT_TYPE_ID)
    }

    fn note_rows(&self, notes: &[FrontendNote]) -> Result<(NoteFeatures, Vec<f32>, Vec<f32>)> {
        let frontend = NoteFrontend::prepare(self.tree,self.children[0])?;
        let encoded = frontend.encode(notes)?;
        let mut normalized = vec![0.0;encoded.values.len()];
        self.tree.range_normalizer(frontend.normalizer_node)?
            .normalize(&encoded.values,&mut normalized,true)
            .map_err(|e| VoiceError::new(e.to_string()))?;
        let identity = self.tree.tensor(self.children[4])?.vector()
            .ok_or_else(|| VoiceError::new("Acoustic A identity is not a vector"))?;
        Ok((encoded, normalized, identity.repeat(notes.len())))
    }

    pub fn prepare_features(&self, notes: &[FrontendNote], phones: &[TimedPhone]) -> Result<PreparedTimbreFeatures> {
        let (encoded, normalized, identity) = self.note_rows(notes)?;
        let mut phone_ids = Vec::with_capacity(phones.len());
        let mut language_ids = Vec::with_capacity(phones.len());
        let mut owners = Vec::with_capacity(phones.len());
        let mut total = 0_usize;
        let mut last = 0;
        for phone in phones {
            if phone.note_index >= notes.len() || phone.note_index < last {
                return Err(VoiceError::new("Acoustic A phone ownership is invalid"));
            }
            last = phone.note_index;
            total = total.checked_add(phone.frames).ok_or_else(|| VoiceError::new("Acoustic A frame count overflow"))?;
            let resolved = self.tree.resolve_phone(&phone.language,&phone.token)?;
            phone_ids.push(resolved.unified_phone_index);
            language_ids.push(resolved.language_index);
            owners.push(phone.note_index);
        }
        if total != encoded.frame_positions.len() {
            return Err(VoiceError::new("Acoustic A phone and note timelines differ"));
        }
        self.feature_network.encode(&FeatureInputs {
            notes: &normalized, style: Some(&identity), phone_to_note: &owners,
            phone_ids: &phone_ids, language_ids: &language_ids,
        })
    }

    /// The first implementation always evaluates a complete owner. Callers
    /// may publish slices, but must not restart the two U-Nets at a seek.
    pub fn render_prepared(&self, request: &TimbreRequest<'_>, features: &PreparedTimbreFeatures) -> Result<TimbreOutput> {
        if request.notes.len() != request.note_modulation.len()
            || request.phone_impulses.is_some_and(|v| v.len() != request.phones.len())
            || features.note_count != request.notes.len() || features.phone_count != request.phones.len() {
            return Err(VoiceError::new("Acoustic A prepared feature counts differ from request"));
        }
        let (note_rows,normalized,identity) = self.note_rows(request.notes)?;
        let frames = request.midi_pitch.len();
        if note_rows.frame_positions.len() != frames
            || request.note_modulation.iter().zip(&note_rows.frame_counts).any(|(n,&count)| n.frames != count) {
            return Err(VoiceError::new("Acoustic A note and F0 timelines differ"));
        }
        let positions: Vec<_> = (0..frames).collect();
        let timbre = self.styles.sample_frames(request.primary_style_weights,frames,&positions)?;
        let pronunciation = self.styles.sample_frames(request.secondary_style_weights,frames,&positions)?;
        let convert = |values: &[usize]| -> Result<Vec<u32>> {
            values.iter().map(|&v| u32::try_from(v).map_err(|_| VoiceError::new("Acoustic A frame index overflow"))).collect()
        };
        let note_durations = convert(&note_rows.frame_counts)?;
        let note_positions = convert(&note_rows.frame_positions)?;
        let phone_counts: Vec<_> = request.phones.iter().map(|p| p.frames).collect();
        let phone_durations = convert(&phone_counts)?;
        let expanded = self.feature_network.expand_encoding(&FrameFeatureInputs {
            notes: &normalized, style: Some(&identity), encoding: features,
            note_durations: &note_durations, note_positions: &note_positions, phone_durations: &phone_durations,
        },Some(FeatureRows { rows: frames, width: timbre.channels, values: &timbre.values }))?;
        let frame_features = self.feature_network.project_main(&expanded)?;
        let acoustic_phones: Vec<_> = request.phones.iter().enumerate().map(|(i,p)| AcousticPhone {
            token: &p.token, frames: p.frames, impulse: request.phone_impulses.and_then(|values| values[i]),
        }).collect();
        let config = RecordsConfig { stride: 1, ppg_width: self.first_noise_width,
            timbre_width: self.second_noise_width, ..RecordsConfig::default() };
        let records = config.prepare(RecordsInput {
            phones: &acoustic_phones, notes: request.note_modulation, midi_pitch: request.midi_pitch,
            controls: request.frame_controls, requested_frame: 0,
        })?;
        let frontend = NoteFrontend::prepare(self.tree,self.children[0])?;
        let normalizer = self.tree.range_normalizer(frontend.pitch_normalizer_node)?;
        let pitch = records.frames.iter().map(|f| normalizer.normalize_scalar(1,f.clamped_midi,true)
            .map_err(|e| VoiceError::new(e.to_string()))).collect::<Result<Vec<_>>>()?;
        let hz = records.frames.iter().map(|f| f.raw_hz).collect::<Vec<_>>();
        let impulses = records.frames.iter().map(|f| f.impulse).collect::<Vec<_>>();
        let controls = Sequence::from_values(2,records.frames.iter().flat_map(|f| f.scalars).collect())?;
        let first_noise = Sequence::from_values(self.first_noise_width,records.ppg_noise)?;
        let second_noise = Sequence::from_values(self.second_noise_width,records.timbre_noise)?;
        self.execute_full(LegacyTimbreConditions {
            frame_features: &frame_features, normalized_pitch: &pitch, phone_impulse: &impulses,
            pitch_hz: &hz, controls: &controls, first_noise: &first_noise, second_noise: &second_noise,
            pronunciation: &pronunciation,
        })
    }

    /// Independent, complete sequence. Use the existing checked runtime to
    /// execute each branch; never apply acoustic_b's stride/latent layout.
    pub fn execute_full(&self, input: LegacyTimbreConditions<'_>) -> Result<TimbreOutput> {
        let frames = input.frame_features.frames;
        if frames < 4 {
            return Err(VoiceError::new("Acoustic A requires at least four frames"));
        }
        for sequence in [input.frame_features, input.controls, input.first_noise,
            input.second_noise, input.pronunciation] {
            sequence.validate()?;
            if sequence.frames != frames || sequence.values.iter().any(|v| !v.is_finite()) {
                return Err(VoiceError::new("Acoustic A inputs have different timelines or non-finite values"));
            }
        }
        for scalar in [input.normalized_pitch,input.phone_impulse,input.pitch_hz] {
            if scalar.len() != frames || scalar.iter().any(|v| !v.is_finite()) {
                return Err(VoiceError::new("Acoustic A scalar input length or value is invalid"));
            }
        }
        if input.controls.channels != 2 || input.first_noise.channels != self.first_noise_width
            || input.second_noise.channels != self.second_noise_width || input.pitch_hz.iter().any(|&v| v <= 0.0) {
            return Err(VoiceError::new("Acoustic A control, noise or F0 shape is invalid"));
        }
        let c = self.children;
        let s = self.sampler;
        let p = self.prior;
        let execute = |node, rows: &Sequence| ModelRuntime::new(self.tree).execute(node,rows,true);
        let conditioned = |node, rows: &Sequence, condition: &Sequence|
            ModelRuntime::new(self.tree).execute_conditioned(node,rows,condition,true);
        let code = Sequence::from_values(self.pitch_width, pitch_embedding(input.normalized_pitch,self.pitch_width)?)?;
        let pitch = execute(c[8], &code)?;
        let impulse = execute(c[9], &Sequence::from_values(1,input.phone_impulse.to_vec())?)?;
        let mut x = input.frame_features.clone();
        add(&mut x,&pitch)?;
        add(&mut x,&impulse)?;
        let first_time = time_code(frames,self.embedding_width,self.embedding_scale,0.995)?;
        let later_time = time_code(frames,self.embedding_width,self.embedding_scale,0.2)?;
        let first_condition = Sequence::concat_channels(&[&x,&first_time,&later_time,input.first_noise,input.controls])?;
        let first = conditioned(s[2],input.first_noise,&first_condition)?;
        let first_latent = execute(s[3],&first)?;
        let metadata = execute(s[4],&first)?;
        let speaker = self.tree.tensor(c[5])?.vector()
            .ok_or_else(|| VoiceError::new("Acoustic A speaker condition is not a vector"))?;
        let speaker = Sequence::new(frames,speaker.len(),speaker.repeat(frames))?;
        let prior = Sequence::concat_channels(&[&first_latent,&metadata,input.controls,&speaker,input.pronunciation])?;
        let refined = conditioned(p[2],&prior,&prior)?;
        let mean = execute(s[1],&execute(p[1],&prior)?)?;
        let second_input = Sequence::concat_channels(&[input.second_noise,&first])?;
        let second_condition = Sequence::concat_channels(&[&refined,&mean])?;
        let second = conditioned(s[5],&second_input,&second_condition)?;
        let latent = execute(s[6],&second)?;
        let spectrum = execute(c[12],&conditioned(c[11],&refined,&latent)?)?;
        let auxiliary = execute(c[14],&conditioned(c[13],&refined,&spectrum)?)?;
        if spectrum.frames != frames || auxiliary.frames != frames || spectrum.channels != 64 || auxiliary.channels != 7 {
            return Err(VoiceError::new("Acoustic A output heads do not match their 64/7 channel contract"));
        }
        let normalized = assemble_normalized_acoustics(&spectrum.values,&auxiliary.values)?;
        let mut decoded = vec![0.0;normalized.len()];
        self.tree.range_normalizer(c[3])?.denormalize(&normalized,&mut decoded)
            .map_err(|e| VoiceError::new(e.to_string()))?;
        let acoustics = Sequence::from_values(72,insert_vocoder_pitch(&decoded,input.pitch_hz)?)?;
        // Legacy metadata is part of the prior. Do not fabricate a
        // two-channel vocoder metadata output when its width is different.
        Ok(TimbreOutput { first_frame: 0, acoustics, controls: None })
    }
}

fn dimensions(payload: &[u8]) -> Result<[usize;3]> {
    if payload.len() != 6 { return Err(VoiceError::new("Acoustic A header requires three u16 dimensions")); }
    let dimensions = std::array::from_fn(|i| u16::from_le_bytes([payload[i*2],payload[i*2+1]]) as usize);
    if dimensions.contains(&0) { return Err(VoiceError::new("Acoustic A dimensions must be positive")); }
    Ok(dimensions)
}

fn add(left: &mut Sequence,right: &Sequence) -> Result<()> {
    if left.frames != right.frames || left.channels != right.channels {
        return Err(VoiceError::new("Acoustic A projected branches differ in shape"));
    }
    for (l,r) in left.values.iter_mut().zip(&right.values) { *l += *r; }
    Ok(())
}

fn time_code(frames: usize,width: usize,scale: f32,time: f32) -> Result<Sequence> {
    let mut row = vec![0.0;width];
    for i in 0..width/2 {
        let theta = time*scale / 10000.0_f32.powf((2*i) as f32/width as f32);
        let (sin,cos) = theta.sin_cos();
        row[i] = sin;
        row[i+width/2] = cos;
    }
    Sequence::new(frames,width,row.repeat(frames))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_header_does_not_accept_current_stride_header() {
        assert_eq!(dimensions(&[16,0,32,0,8,0]).unwrap(),[16,32,8]);
        assert!(dimensions(&[16,0,32,0,8,0,4,0]).is_err());
        assert!(dimensions(&[0,0,32,0,8,0]).is_err());
    }
    #[test]
    fn legacy_time_embedding_is_constant_at_full_frame_rate() {
        let code = time_code(5,4,1.0,0.2).unwrap();
        assert_eq!(code.frames,5);
        for row in code.values.chunks_exact(4) {
            assert!((row[0]-0.2_f32.sin()).abs()<1e-6);
            assert!((row[1]-0.002_f32.sin()).abs()<1e-6);
            assert!((row[2]-0.2_f32.cos()).abs()<1e-6);
            assert!((row[3]-0.002_f32.cos()).abs()<1e-6);
        }
    }
}
