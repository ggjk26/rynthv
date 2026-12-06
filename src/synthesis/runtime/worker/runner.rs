use super::{
    Command, Event,
    state::{Session, WorkState},
};
use crate::synthesis::{
    audio::RenderedAudio,
    engine::{self, RenderStage, progressive},
    execution,
    inference::parallel,
    render_cache::{Completion, RenderJob},
    rendered::RenderedClip,
    runtime::{VoiceState, control::Control, events::Events},
    score::{self, LyricFrontend},
    voice::{self, PreparedVoice, VoiceError, VoiceInventory, VoiceResources},
};
use rayon::prelude::*;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

pub(super) fn run(
    path: PathBuf,
    dictionaries: Option<PathBuf>,
    resources: VoiceResources,
    vocoder_override: Option<PathBuf>,
    commands: Receiver<Command>,
    events: Events,
    alive: Arc<AtomicBool>,
    control: Arc<Control>,
) {
    if !alive.load(Ordering::Acquire) {
        return;
    }
    let loading_checkpoint = || {
        if alive.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(VoiceError::new("Voice loading cancelled"))
        }
    };
    let started = Instant::now();
    let loaded = VoiceInventory::load_with_resources(&path, &resources).and_then(|mut inventory| {
        loading_checkpoint()?;
        if let Some(path)=vocoder_override.as_deref(){inventory.apply_vocoder_override(path)?;}
        loading_checkpoint()?;
        let prepared = inventory.prepare()?;
        prepared.ensure_renderable()?;
        loading_checkpoint()?;
        let (name, version) = inventory
            .configuration
            .as_ref()
            .map(|config| (config.name.clone(), config.version.clone()))
            .ok_or_else(|| VoiceError::new("声库缺少合成配置。"))?;
        Ok((inventory, prepared, name, version))
    });
    if !alive.load(Ordering::Acquire) {
        return;
    }
    let (inventory, voice, name, version) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            let _ = events.send(Event::Voice {
                state: VoiceState::Failed(error.to_string()),
                elapsed: started.elapsed(),
            });
            return;
        }
    };
    let database_id = inventory.database_id.clone();
    let frontend = inventory
        .configuration
        .as_ref()
        .ok_or_else(|| VoiceError::new("声库缺少语言配置"))
        .and_then(|config| {
            LyricFrontend::new(
                dictionaries.as_deref(),
                &config.default_language,
                &config.supported_languages,
            )
        });
    if events
        .send(Event::Voice {
            state: VoiceState::Loaded(Box::new(inventory)),
            elapsed: started.elapsed(),
        })
        .is_err()
        || !alive.load(Ordering::Acquire)
    {
        return;
    }
    let mut context_required = false;
    let context = frontend.and_then(|lexicon| {
        loading_checkpoint()?;
        let identity = if voice.family.requires_identity() {
            Some(
                voice::session_identity::saved_identity(&name, voice.family.model_version())
                    .inspect_err(|_| context_required = true)?,
            )
        } else {
            None
        };
        loading_checkpoint()?;
        let network = progressive::Network::prepare(&voice)?;
        Ok((lexicon, identity, network))
    });
    if !alive.load(Ordering::Acquire) {
        return;
    }
    let (lexicon, identity, network) = match context {
        Ok(context) => context,
        Err(error) => {
            let error = format!("合成环境准备失败：{error}");
            let event = if context_required {
                Event::ContextRequired { error }
            } else {
                Event::Error {
                    revision: None,
                    error,
                }
            };
            let _ = events.send(event);
            return;
        }
    };
    let _ = events.send(Event::Ready);
    let mut state = WorkState::new();
    while alive.load(Ordering::Acquire) {
        state.drain(&commands);
        state.cache.reuse_queued();
        state.publish(&events);
        let pool = parallel::sessions().ok();
        let limit = pool.as_ref().map_or(1, |pool| pool.current_num_threads());
        let mut tasks = Vec::with_capacity(limit);
        let mut excluded = BTreeSet::new();
        while tasks.len() < limit {
            let Some((owner, target)) = state.next_work(&excluded) else {
                break;
            };
            excluded.insert(owner);
            if let Some(session) = state.sessions.remove(&owner) {
                tasks.push(Task::Advance(Box::new(session), target));
            } else if let Some(job) = state.cache.take_owner(owner) {
                tasks.push(Task::Prepare(job));
            }
        }
        if tasks.is_empty() {
            match commands.recv_timeout(Duration::from_millis(100)) {
                Ok(command) => state.apply(command),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }
        let work = Batch {
            voice: &voice,
            network: &network,
            lexicon: &lexicon,
            identity,
            name: &name,
            version: &version,
            database_id: &database_id,
            events: &events,
            revision: state.revision,
            seek_generation: state.seek_generation,
        };
        let active: Vec<_> = tasks
            .iter()
            .map(|task| control.register(task.job(), state.reset_generation))
            .collect();
        let outcomes = if tasks.len() > 1
            && let Some(pool) = pool
        {
            pool.install(|| {
                tasks
                    .into_par_iter()
                    .map(|task| work.run(task))
                    .collect::<Vec<_>>()
            })
        } else {
            tasks.into_iter().map(|task| work.run(task)).collect()
        };
        // Replacement plans and session reclamation run on the owner thread.
        state.drain(&commands);
        drop(active);
        for outcome in outcomes {
            publish(&mut state, &events, outcome);
        }
        state.publish(&events);
    }
}

enum Task<'network, 'tree> {
    Prepare(RenderJob),
    Advance(Box<Session<'network, 'tree>>, f64),
}

impl Task<'_, '_> {
    fn job(&self) -> &RenderJob {
        match self {
            Self::Prepare(job) => job,
            Self::Advance(session, _) => &session.job,
        }
    }
}

enum Outcome<'network, 'tree> {
    Prepared(RenderJob, voice::Result<progressive::PreparedRender>),
    Advanced(
        Box<Session<'network, 'tree>>,
        voice::Result<Vec<RenderedAudio>>,
    ),
}

struct Batch<'network, 'tree, 'a> {
    voice: &'tree PreparedVoice,
    network: &'network progressive::Network<'tree>,
    lexicon: &'a LyricFrontend,
    identity: Option<u64>,
    name: &'a str,
    version: &'a str,
    database_id: &'a str,
    events: &'a Events,
    revision: u64,
    seek_generation: u64,
}

impl<'network, 'tree> Batch<'network, 'tree, '_> {
    fn run(&self, task: Task<'network, 'tree>) -> Outcome<'network, 'tree> {
        let owner = task.job().request.owner;
        let cancellation = task.job().cancellation();
        let kernel = task.job().request.input.kernel;
        let checkpoint = |stage: RenderStage| {
            execution::checkpoint()?;
            let _ = self.events.send(Event::Progress {
                revision: self.revision,
                owner,
                stage: stage.label().into(),
            });
            Ok(())
        };
        execution::with_kernel(kernel, || {
            execution::scope(cancellation, || match task {
                Task::Prepare(job) => {
                    let result = execution::checkpoint()
                        .and_then(|()| {
                            score::validate_voice(
                                &job.request.input,
                                self.name,
                                self.version,
                                self.database_id,
                            )
                        })
                        .and_then(|()| {
                            progressive::prepare(
                                self.voice,
                                self.identity,
                                &job.request.input,
                                self.lexicon,
                                job.base.as_deref(),
                                checkpoint,
                            )
                        });
                    Outcome::Prepared(job, result)
                }
                Task::Advance(mut session, target) => {
                    let result = self.advance(&mut session, target, checkpoint);
                    Outcome::Advanced(session, result)
                }
            })
        })
    }

    fn advance(
        &self,
        session: &mut Session<'network, 'tree>,
        target: f64,
        checkpoint: impl FnMut(RenderStage) -> voice::Result<()>,
    ) -> voice::Result<Vec<RenderedAudio>> {
        execution::checkpoint()?;
        let needs = session.prepared.needs_audio(target);
        let precise = session.job.request.input.kernel
            == crate::synthesis::inference::quantized::Kernel::Precise;
        if session.seek_generation != self.seek_generation {
            session.seek_generation = self.seek_generation;
            if needs && !precise {
                session.cursor = None;
            }
        }
        // Seeking changes playback demand, not the numerical history of a
        // precision-first render. Keep the same forward cursor alive.
        if session
            .cursor
            .as_ref()
            .is_some_and(|cursor| cursor.is_finished()
                || (!precise && needs && !cursor.covers_demand(target)))
        {
            session.cursor = None;
        }
        if session.cursor.is_none() {
            session.cursor = session.prepared.start(self.network, self.voice, target)?;
        }
        match session.cursor.as_mut() {
            Some(cursor) => session.prepared.advance(cursor, 128, checkpoint),
            None if session.prepared.is_complete() => Ok(Vec::new()),
            None => Err(VoiceError::new("未完成的音符组没有可执行的音频区间")),
        }
    }
}

fn publish<'network, 'tree>(
    state: &mut WorkState<'network, 'tree>,
    events: &Events,
    outcome: Outcome<'network, 'tree>,
) {
    match outcome {
        Outcome::Prepared(job, result) if !job.is_cancelled() => {
            let owner = job.request.owner;
            match result
                .and_then(|prepared| Session::new(job.clone(), prepared, state.seek_generation))
            {
                Ok(session) => {
                    state.sessions.insert(owner, session);
                    if let Err(error) = state.publish_prepared(owner, events) {
                        state.sessions.remove(&owner);
                        finish_error(state, events, &job, error);
                    }
                }
                Err(error) => finish_error(state, events, &job, error.to_string()),
            }
        }
        Outcome::Advanced(session, result) if !session.job.is_cancelled() => {
            let mut session = *session;
            let updated = result
                .map_err(|error| error.to_string())
                .and_then(|chunks| state.publish_chunks(&mut session, chunks, events));
            if let Err(error) = updated {
                finish_error(state, events, &session.job, error);
            } else if session.prepared.is_complete()
                && session
                    .cursor
                    .as_ref()
                    .is_none_or(|cursor| cursor.is_finished())
            {
                finish(state, events, &session.job, session.prepared.finish());
            } else {
                state.sessions.insert(session.job.request.owner, session);
            }
        }
        _ => {}
    }
}

fn finish(
    state: &mut WorkState<'_, '_>,
    events: &Events,
    job: &RenderJob,
    result: voice::Result<engine::RenderResult>,
) {
    let rendered = result
        .map(|result| {
            Arc::new(RenderedClip {
                audio: Arc::new(result.audio),
                visuals: Arc::new(result.visuals),
                state: Arc::new(result.state),
            })
        })
        .map_err(|error| error.to_string());
    if let Completion::Failed(error) = state.cache.finish(job, rendered) {
        if let Some(live) = &mut state.live {
            let _ = live.fail(job.request.owner);
        }
        let _ = events.send(Event::Error {
            revision: Some(state.revision),
            error: format!("音符组合成失败：{error}"),
        });
    }
}

fn finish_error(state: &mut WorkState<'_, '_>, events: &Events, job: &RenderJob, error: String) {
    if let Completion::Failed(error) = state.cache.finish(job, Err(error)) {
        if let Some(live) = &mut state.live {
            let _ = live.fail(job.request.owner);
        }
        let _ = events.send(Event::Error {
            revision: Some(state.revision),
            error: format!("音符组合成失败：{error}"),
        });
    }
}
