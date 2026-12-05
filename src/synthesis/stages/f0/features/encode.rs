use crate::synthesis::{
    stages::duration::context,
    voice::{Result, VoiceError},
};

use super::{FeatureEncoding, FeatureInputs, FeatureNetwork};

impl FeatureNetwork<'_> {
    /// Encode complete note and phoneme context rows.
    pub fn encode(&self, input: &FeatureInputs<'_>) -> Result<FeatureEncoding> {
        let phone_count=input.phone_to_note.len();
        if input.phone_ids.len()!=phone_count||input.language_ids.len()!=phone_count{
            return Err(VoiceError::new("Phone indices do not match the feature note sequence"));
        }
        let phone=self.phone_embedding.as_ref().ok_or_else(||VoiceError::new("Descriptor model requires timed phones"))?;
        let language=self.language_embedding.as_ref().ok_or_else(||VoiceError::new("Missing language embedding"))?;
        let mut phone_embeddings=zeros(phone_count,phone.features())?;
        let mut language_embeddings=zeros(phone_count,language.features())?;
        phone.execute(&input.phone_ids.iter().map(|&id|id as f32).collect::<Vec<_>>(),&mut phone_embeddings)
            .map_err(|e|VoiceError::new(e.to_string()))?;
        language.execute(&input.language_ids.iter().map(|&id|id as f32).collect::<Vec<_>>(),&mut language_embeddings)
            .map_err(|e|VoiceError::new(e.to_string()))?;
        self.encode_projected(input.notes,input.style,input.phone_to_note,&phone_embeddings,&language_embeddings)
    }

    /// Route exact timed phone symbols through the model-declared frontend.
    /// The old categorical embedding path retains its existing lookup semantics.
    pub fn encode_timed(&self,notes:&[f32],style:Option<&[f32]>,owners:&[usize],phones:&[super::super::TimedPhone])->Result<FeatureEncoding>{
        if owners.len()!=phones.len()||owners.iter().zip(phones).any(|(&owner,phone)|owner!=phone.note_index){
            return Err(VoiceError::new("Feature phone ownership differs from timeline"));
        }
        if let Some(projection)=&self.phonetic_projection{
            let encoded=projection.encode(phones)?;
            return self.encode_projected(notes,style,owners,&encoded.phone_embeddings.values,&encoded.language_embeddings.values);
        }
        let mut phone_ids=Vec::with_capacity(phones.len());
        let mut language_ids=Vec::with_capacity(phones.len());
        for phone in phones{
            let resolved=self.tree.resolve_phone(&phone.language,&phone.token)?;
            phone_ids.push(resolved.unified_phone_index);
            language_ids.push(resolved.language_index);
        }
        self.encode(&FeatureInputs{notes,style,phone_to_note:owners,phone_ids:&phone_ids,language_ids:&language_ids})
    }

    fn encode_context(&self,index:usize,input:&[f32],width:usize)->Result<Vec<f32>>{
        if self.uses_phonetic_descriptors(){
            return super::phonetic_context::encode_stack(self.tree,index,input,width,|_,_|Ok(()));
        }
        let mut values=input.to_vec();
        for &node in &self.tree.node(index)?.children{values=context::encode(self.tree,node,&values,width)?;}
        Ok(values)
    }

    fn encode_projected(&self,source_notes:&[f32],source_style:Option<&[f32]>,owners:&[usize],phone_embeddings:&[f32],language_embeddings:&[f32])->Result<FeatureEncoding>{
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("features.encode");
        let width=self.configuration.note_channels;
        if !source_notes.len().is_multiple_of(self.note_input_channels){
            return Err(VoiceError::new("Feature note input contains an incomplete row"));
        }
        let note_count=source_notes.len()/self.note_input_channels;
        let phone_count=owners.len();
        let phone_width=self.configuration.phone_embedding_channels;
        let language_width=self.configuration.language_embedding_channels;
        if owners.iter().any(|&i|i>=note_count)||phone_count.checked_mul(phone_width)!=Some(phone_embeddings.len())
            ||phone_count.checked_mul(language_width)!=Some(language_embeddings.len()){
            return Err(VoiceError::new("Projected phone rows differ from the feature note sequence"));
        }
        let style=match (self.configuration.style_channels,source_style){
            (0,None)=>None,
            (channels,Some(values)) if channels!=0&&note_count.checked_mul(channels)==Some(values.len())=>
                Some(self.tree.execute_node(self.children[3],values)?),
            _=>return Err(VoiceError::new("Feature note style presence or shape differs from model")),
        };
        let projected=self.tree.execute_node(self.children[2],source_notes)?;
        let mut notes=projected.clone();
        if let Some(style)=&style{add(&mut notes,style)?;}
        notes=self.encode_context(self.children[5],&notes,width)?;
        add(&mut notes,&projected)?;
        if note_count.checked_mul(width)!=Some(notes.len()){
            return Err(VoiceError::new("Feature note context changed shape"));
        }
        let combined_width = phone_width + language_width + width;
        let mut combined = zeros(phone_count, combined_width)?;
        for ((phone, &note), row) in owners
            .iter()
            .enumerate()
            .zip(combined.chunks_exact_mut(combined_width))
        {
            row[..phone_width]
                .copy_from_slice(&phone_embeddings[phone * phone_width..(phone + 1) * phone_width]);
            row[phone_width..phone_width + language_width].copy_from_slice(
                &language_embeddings[phone * language_width..(phone + 1) * language_width],
            );
            row[phone_width + language_width..]
                .copy_from_slice(&notes[note * width..(note + 1) * width]);
        }
        let mut phones = self.tree.execute_node(self.children[4], &combined)?;
        let phone_width = self.configuration.phone_channels;
        if let Some(style) = &style {
            if width != phone_width {
                return Err(VoiceError::new(
                    "Shared feature style has unequal note/phone widths",
                ));
            }
            for (row, &note) in phones
                .chunks_exact_mut(phone_width)
                .zip(owners)
            {
                add(row, &style[note * width..(note + 1) * width])?;
            }
        }
        phones=self.encode_context(self.children[6],&phones,phone_width)?;
        if phone_count.checked_mul(phone_width)!=Some(phones.len()){
            return Err(VoiceError::new("Feature phone context changed shape"));
        }
        Ok(FeatureEncoding {
            note_count,
            note_channels: width,
            notes: notes.into(),
            phone_count,
            phone_channels: phone_width,
            phones: phones.into(),
        })
    }
}

fn add(output: &mut [f32], input: &[f32]) -> Result<()> {
    if output.len() != input.len() {
        return Err(VoiceError::new(
            "Feature residual branches have different dimensions",
        ));
    }
    for (output, input) in output.iter_mut().zip(input) {
        *output += input;
    }
    Ok(())
}

fn zeros(rows: usize, width: usize) -> Result<Vec<f32>> {
    let count = rows
        .checked_mul(width)
        .ok_or_else(|| VoiceError::new("Feature matrix dimensions overflow"))?;
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| VoiceError::new("Could not allocate feature matrix"))?;
    values.resize(count, 0.0);
    Ok(values)
}
