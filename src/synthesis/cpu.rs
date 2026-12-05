mod affinity;

use super::inference::quantized::{self, Kernel};
use serde::{Deserialize, Serialize};
use std::sync::{OnceLock, RwLock};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    logical: usize,
    mask: u64,
    pub threads: usize,
    pub fixed14: bool,
}

pub struct Benchmark {
    pub profile: Profile,
    pub precise_macs: f64,
    pub fixed_macs: Option<f64>,
    pub cores: Vec<(usize, f64)>,
}

impl Profile {
    pub fn performance_cpus(&self) -> u32 {
        self.mask.count_ones()
    }

    fn valid(&self) -> bool {
        self.logical == logical()
            && (1..=8).contains(&self.threads)
            && self.mask & !affinity::available() == 0
    }
}

fn logical() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

fn path() -> Result<std::path::PathBuf, String> {
    Ok(crate::platform::config_directory()?.join("cpu-profile.json"))
}

fn active() -> &'static RwLock<Option<Profile>> {
    static ACTIVE: OnceLock<RwLock<Option<Profile>>> = OnceLock::new();
    ACTIVE.get_or_init(|| {
        RwLock::new(
            path()
                .ok()
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| serde_json::from_slice::<Profile>(&bytes).ok())
                .filter(Profile::valid),
        )
    })
}

pub fn profile() -> Option<Profile> {
    active().read().ok()?.clone()
}

pub fn save(profile: &Profile) -> Result<(), String> {
    if !profile.valid() {
        return Err("CPU profile does not match this machine".into());
    }
    let path = path()?;
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|error| error.to_string())?;
    let data = serde_json::to_vec_pretty(profile).map_err(|error| error.to_string())?;
    crate::storage::atomic_write(&path, &data)?;
    *active()
        .write()
        .map_err(|_| "CPU profile lock is unavailable")? = Some(profile.clone());
    Ok(())
}

pub(crate) fn kernel(quality: bool) -> Kernel {
    if !quality && quantized::avx2() && profile().is_none_or(|profile| profile.fixed14) {
        Kernel::Fixed14
    } else {
        Kernel::Precise
    }
}

pub(crate) fn limits() -> (usize, u64) {
    profile().map_or((logical().clamp(1, 8), 0), |profile| {
        (profile.threads, profile.mask)
    })
}

pub(crate) fn pin(mask: u64, index: usize) {
    let count = mask.count_ones() as usize;
    if count > 0
        && let Some(cpu) = (0..64)
            .filter(|cpu| mask & (1_u64 << cpu) != 0)
            .nth(index % count)
    {
        let _ = affinity::pin(1_u64 << cpu);
    }
}

pub fn benchmark() -> Benchmark {
    let mask = affinity::available();
    let mut cores = Vec::new();
    for cpu in (0..64).filter(|cpu| mask & (1_u64 << cpu) != 0) {
        if let Some(previous) = affinity::pin(1_u64 << cpu) {
            let score = (0..3)
                .map(|_| quantized::benchmark(Kernel::Precise, 32))
                .fold(0.0, f64::max);
            let _ = affinity::pin(previous);
            cores.push((cpu, score));
        }
    }
    let best = cores.iter().map(|(_, rate)| *rate).fold(0.0, f64::max);
    let performance = cores
        .iter()
        .filter(|(_, rate)| *rate >= best * 0.8)
        .fold(0_u64, |mask, &(cpu, _)| mask | (1_u64 << cpu));
    let previous = affinity::pin(performance);
    let precise = quantized::benchmark(Kernel::Precise, 200);
    let fixed = quantized::avx2().then(|| quantized::benchmark(Kernel::Fixed14, 200));
    if let Some(previous) = previous {
        let _ = affinity::pin(previous);
    }
    let count = if performance == 0 {
        logical()
    } else {
        performance.count_ones() as usize
    };
    let candidates = [1, 2, 4, 8].map(|threads| threads.min(count.max(1)));
    let kernel = if fixed.is_some_and(|fixed| fixed > precise * 1.03) {
        Kernel::Fixed14
    } else {
        Kernel::Precise
    };
    let threads = candidates
        .into_iter()
        .map(|threads| {
            let start = std::sync::Barrier::new(threads + 1);
            let throughput = std::thread::scope(|scope| {
                let workers = (0..threads)
                    .map(|index| {
                        let start = &start;
                        scope.spawn(move || {
                            pin(performance, index);
                            start.wait();
                            quantized::benchmark(kernel, 48)
                        })
                    })
                    .collect::<Vec<_>>();
                start.wait();
                workers
                    .into_iter()
                    .filter_map(|worker| worker.join().ok())
                    .sum::<f64>()
            });
            (threads, throughput)
        })
        .max_by(|left, right| left.1.total_cmp(&right.1))
        .map_or(1, |pair| pair.0);
    Benchmark {
        profile: Profile {
            logical: logical(),
            mask: performance,
            threads,
            fixed14: kernel == Kernel::Fixed14,
        },
        precise_macs: precise,
        fixed_macs: fixed,
        cores,
    }
}
