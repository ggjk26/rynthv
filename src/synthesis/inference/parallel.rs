//! The session and operator pools own separate workers.

use crate::synthesis::cpu;
use rayon::{ThreadPool, ThreadPoolBuilder};
use std::sync::{Arc, Mutex};

type Limits = (usize, u64);
type Pool = Option<(Limits, Arc<ThreadPool>)>;
static OPERATORS: Mutex<Pool> = Mutex::new(None);
static SESSIONS: Mutex<Pool> = Mutex::new(None);

pub(super) fn pool() -> Result<Arc<ThreadPool>, String> {
    get(&OPERATORS, cpu::limits(), "synthesis-compute")
}

pub(crate) fn sessions() -> Result<Arc<ThreadPool>, String> {
    let (threads, mask) = cpu::limits();
    get(
        &SESSIONS,
        ((threads / 2).clamp(1, 4), mask),
        "synthesis-session",
    )
}

fn get(slot: &Mutex<Pool>, limits: Limits, name: &'static str) -> Result<Arc<ThreadPool>, String> {
    let mut state = slot
        .lock()
        .map_err(|_| "Synthesis pool lock is unavailable")?;
    if let Some((current, pool)) = &*state
        && *current == limits
    {
        return Ok(pool.clone());
    }
    let (threads, mask) = limits;
    let pool = Arc::new(
        ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(move |index| format!("{name}-{index}"))
            .start_handler(move |index| cpu::pin(mask, index))
            .build()
            .map_err(|error| format!("Cannot prepare {name} pool: {error}"))?,
    );
    *state = Some((limits, pool.clone()));
    Ok(pool)
}
