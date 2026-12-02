//! Optional, process-isolated FP32 device worker. CPU remains the default.
use super::Affine;
use std::{
    io::{self, Read, Write},
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock, mpsc},
    time::Duration,
};

struct Request {
    op: Affine,
    input: Vec<f32>,
    result: mpsc::Sender<io::Result<Vec<f32>>>,
}

struct Worker {
    child: Child,
    requests: mpsc::Sender<Request>,
}

fn transfer(input: &mut impl Write, output: &mut impl Read, job: &Request) -> io::Result<Vec<f32>> {
    let op = &job.op;
    let rows = op.output_channels();
    let cols = op.input_channels();
    let frames = job.input.len() / cols;
    for value in [op.id, rows as u64, cols as u64, frames as u64] {
        input.write_all(&value.to_le_bytes())?;
    }
    let mut hit = [0];
    output.read_exact(&mut hit)?;
    if hit[0] == 0 {
        let mut weights = Vec::with_capacity(rows * cols * 4);
        for row in 0..rows {
            weights.extend(op.matrix.row(row).flat_map(f32::to_le_bytes));
        }
        input.write_all(&weights)?;
    } else if hit[0] != 1 {
        return Err(io::Error::other("invalid GPU response"));
    }
    let bytes: Vec<_> = job.input.iter().flat_map(|v| v.to_le_bytes()).collect();
    input.write_all(&bytes)?;
    let mut bytes = vec![0; frames * rows * 4];
    output.read_exact(&mut bytes)?;
    let mut values = Vec::with_capacity(frames * rows);
    for (i, raw) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let mut value = f32::from_le_bytes(*raw);
        if let Some(bias) = op.bias() {
            value += bias[i % rows];
        }
        if !value.is_finite() {
            return Err(io::Error::other("non-finite GPU result"));
        }
        values.push(value);
    }
    Ok(values)
}

impl Worker {
    fn start(backend: &str) -> io::Result<Self> {
        let python = std::env::var_os("RYNTHV_PYTHON").ok_or_else(|| {
            io::Error::other("set RYNTHV_PYTHON to an absolute Python executable path")
        })?;
        if !std::path::Path::new(&python).is_absolute() {
            return Err(io::Error::other("RYNTHV_PYTHON must be absolute"));
        }
        let mut command = Command::new(python);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .args(["-I", "-c", include_str!("device.py"), backend])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let (requests, jobs) = mpsc::channel::<Request>();
        let worker = Self { child, requests };
        std::thread::Builder::new().spawn(move || {
            for job in jobs {
                let result = transfer(&mut input, &mut output, &job);
                let _ = job.result.send(result);
            }
        })?;
        Ok(worker)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn run(op: &Affine, input: &[f32], output: &mut [f32]) -> bool {
    static DEVICE: OnceLock<Option<Mutex<Option<Worker>>>> = OnceLock::new();
    let Some(device) = DEVICE.get_or_init(|| {
        let backend = std::env::var("RYNTHV_INFERENCE").ok()?;
        if !matches!(backend.as_str(), "cuda" | "directml") {
            return None;
        }
        match Worker::start(&backend) {
            Ok(worker) => Some(Mutex::new(Some(worker))),
            Err(error) => {
                eprintln!("RynthV GPU unavailable: {error}");
                None
            }
        }
    }) else {
        return false;
    };
    let Ok(mut slot) = device.lock() else {
        return false;
    };
    let Some(worker) = slot.as_ref() else {
        return false;
    };
    let (result, response) = mpsc::channel();
    let _ = worker.requests.send(Request {
        op: op.clone(),
        input: input.to_vec(),
        result,
    });
    match response.recv_timeout(Duration::from_secs(30)) {
        Ok(Ok(values)) => {
            output.copy_from_slice(&values);
            static READY: std::sync::Once = std::sync::Once::new();
            READY.call_once(|| eprintln!("RynthV GPU affine inference active"));
            true
        }
        error => {
            eprintln!("RynthV GPU disabled, retrying on CPU: {error:?}");
            *slot = None;
            false
        }
    }
}
