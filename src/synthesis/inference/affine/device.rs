//! Optional, process-isolated FP32 device worker. CPU remains the default.
mod python;
use super::Affine;
use crate::synthesis::tuning::{self, Backend};
use std::{
    io::{self, Read, Write},
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    path::Path,
    time::{Duration, Instant},
};

enum Operation {
    Affine { op: Affine, transient: bool },
    Special { opcode: u64, metadata: [u64;8], output_len: usize },
}
struct Request {
    operation: Operation,
    input: Vec<f32>,
    result: mpsc::Sender<io::Result<Vec<f32>>>,
}

type Response = mpsc::Receiver<io::Result<Vec<f32>>>;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CANCEL_POLL: Duration = Duration::from_millis(20);

struct Worker {
    child: Child,
    requests: mpsc::Sender<Request>,
    // An obsolete render can stop waiting without interrupting the pipe
    // protocol. Until this response arrives, new layers use CPU.
    abandoned: Option<(Response, Instant)>,
}

enum Awaited {
    Finished(io::Result<Vec<f32>>),
    Cancelled,
}

fn wait_response(response: &Response, deadline: Instant, cancelled: impl Fn() -> bool) -> Awaited {
    loop {
        if cancelled() {
            return Awaited::Cancelled;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Awaited::Finished(Err(io::Error::new(io::ErrorKind::TimedOut, "GPU request timed out")));
        }
        match response.recv_timeout(remaining.min(CANCEL_POLL)) {
            Ok(result) => return Awaited::Finished(result),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(error) => return Awaited::Finished(Err(io::Error::other(error))),
        }
    }
}

fn message(output: &mut impl Read) -> io::Result<String> {
    let mut len = [0; 2];
    output.read_exact(&mut len)?;
    let mut bytes = vec![0; u16::from_le_bytes(len) as usize];
    output.read_exact(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn tag(output: &mut impl Read) -> io::Result<u8> {
    let mut byte = [0];
    output.read_exact(&mut byte)?;
    match byte[0] {
        2 => Err(io::Error::other(message(output)?)),
        value => Ok(value),
    }
}

// Worker and host share the same little-endian FP32 representation.
fn write_tensor(pipe: &mut impl Write, values: &[f32]) -> io::Result<()> {
    // f32 has no padding. This read-only byte view lives only for the write.
    let bytes = unsafe {
        std::slice::from_raw_parts(values.as_ptr().cast(), std::mem::size_of_val(values))
    };
    pipe.write_all(bytes)
}

fn transfer(input: &mut impl Write, output: &mut impl Read, job: &Request) -> io::Result<Vec<f32>> {
    let (op, transient) = match &job.operation {
        Operation::Affine { op, transient } => (op, *transient),
        Operation::Special { opcode, metadata, output_len } =>
            return transfer_special(input, output, *opcode, metadata, &job.input, *output_len),
    };
    let rows = op.output_channels();
    let cols = op.input_channels();
    let frames = job.input.len() / cols;
    // One pipe write instead of four tiny system calls per affine batch.
    let mut header = [0_u8;32];
    let key = if transient { 0 } else { op.id };
    for (target,value) in header.chunks_exact_mut(8).zip([key, rows as u64, cols as u64, frames as u64]) {
        target.copy_from_slice(&value.to_le_bytes());
    }
    input.write_all(&header)?;
    match tag(output)? {
        0 => {
            if let Some(weights) = op.matrix.float_weights() {
                write_tensor(input, weights)?;
            } else {
                let weights: Vec<_> = (0..rows).flat_map(|row| op.matrix.row(row)).collect();
                write_tensor(input, &weights)?;
            }
        }
        1 => (),
        _ => return Err(io::Error::other("invalid GPU cache response")),
    }
    write_tensor(input, &job.input)?;
    if tag(output)? != 0 {
        return Err(io::Error::other("invalid GPU tensor response"));
    }
    let mut values = vec![0.0_f32; frames * rows];
    // All bit patterns are valid f32. No other references alias this buffer.
    let bytes =
        unsafe { std::slice::from_raw_parts_mut(values.as_mut_ptr().cast(), values.len() * 4) };
    output.read_exact(bytes)?;
    for frame in values.chunks_exact_mut(rows) {
        if let Some(bias) = op.bias() {
            for (v, b) in frame.iter_mut().zip(bias) {
                *v += b;
            }
        }
        if frame.iter().any(|v| !v.is_finite()) {
            return Err(io::Error::other("non-finite GPU result"));
        }
    }
    // Validate real model activations, not just the startup toy matrix.
    // Sample both axes (including the tail) in every transfer. A mismatch
    // disables the device and the caller recomputes the entire affine layer.
    validate_samples(op, &job.input, &values)?;
    Ok(values)
}

fn transfer_special(input: &mut impl Write, output: &mut impl Read, opcode: u64,
    metadata: &[u64;8], payload: &[f32], length: usize) -> io::Result<Vec<f32>> {
    let mut header = [0_u8;96];
    for (target,value) in header.chunks_exact_mut(8).zip(
        [u64::MAX,opcode,payload.len() as u64,length as u64].into_iter().chain(metadata.iter().copied())) {
        target.copy_from_slice(&value.to_le_bytes());
    }
    input.write_all(&header)?;
    write_tensor(input,payload)?;
    match tag(output)? {
        0 => (),
        3 => return Err(io::Error::new(io::ErrorKind::Unsupported,message(output)?)),
        _ => return Err(io::Error::other("invalid GPU operation reply")),
    }
    let mut values = vec![0.0_f32;length];
    // All bit patterns are valid f32 and the buffer is exclusively borrowed.
    let bytes = unsafe { std::slice::from_raw_parts_mut(values.as_mut_ptr().cast(),length*4) };
    output.read_exact(bytes)?;
    if values.iter().any(|x| !x.is_finite()) {
        return Err(io::Error::new(io::ErrorKind::Unsupported,"non-finite GPU operation result"));
    }
    Ok(values)
}

fn validate_samples(op: &Affine, input: &[f32], output: &[f32]) -> io::Result<()> {
    let cols = op.input_channels();
    let rows = op.output_channels();
    let frames = input.len() / cols;
    for frame in [0, frames / 2, frames - 1] {
        let x = &input[frame * cols..(frame + 1) * cols];
        for row in [0, rows / 4, rows / 2, rows - 1] {
            let expected = op.dot(row, x, None, 0.0)
                + op.bias().map_or(0.0, |b| b[row]);
            let actual = output[frame * rows + row];
            if !within_tolerance(expected, actual) {
                return Err(io::Error::other(format!(
                    "GPU affine parity mismatch: layer {}, frame {frame}, channel {row}, CPU {expected}, GPU {actual}",
                    op.id,
                )));
            }
        }
    }
    Ok(())
}

fn within_tolerance(expected: f32, actual: f32) -> bool {
    expected.is_finite() && actual.is_finite()
        && (expected - actual).abs() <= 2e-4 + 2e-4 * expected.abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_wait_does_not_consume_or_publish_late_response() {
        let (sender, response) = mpsc::channel();
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(matches!(wait_response(&response, deadline, || true), Awaited::Cancelled));
        sender.send(Ok(vec![3.0, 4.0])).unwrap();
        assert_eq!(response.try_recv().unwrap().unwrap(), vec![3.0, 4.0]);
    }

    #[test]
    fn wait_handles_completed_failed_and_expired_requests() {
        let (sender, response) = mpsc::channel();
        let deadline = Instant::now() + Duration::from_secs(1);
        sender.send(Ok(vec![2.0])).unwrap();
        match wait_response(&response, deadline, || false) {
            Awaited::Finished(Ok(values)) => assert_eq!(values, vec![2.0]),
            _ => panic!("expected completed GPU response"),
        }
        sender.send(Err(io::Error::other("test failure"))).unwrap();
        assert!(matches!(wait_response(&response, deadline, || false), Awaited::Finished(Err(_))));
        match wait_response(&response, Instant::now(), || false) {
            Awaited::Finished(Err(error)) => assert_eq!(error.kind(), io::ErrorKind::TimedOut),
            _ => panic!("expected GPU deadline error"),
        }
    }

    #[test]
    fn special_protocol_uses_reserved_id_and_recovers_unsupported_reply() {
        let mut request = Vec::new();
        let mut reply = io::Cursor::new([3_u8,3,0,b'b',b'a',b'd']);
        let error = transfer_special(&mut request,&mut reply,2,&[4,2,1,0,0,0,0,0],&[1.0;8],2).unwrap_err();
        assert_eq!(error.kind(),io::ErrorKind::Unsupported);
        assert_eq!(&request[..8],&u64::MAX.to_le_bytes());
        assert_eq!(&request[8..16],&2_u64.to_le_bytes());
        assert_eq!(request.len(),96+8*4);
        let mut request = Vec::new();
        let mut reply = io::Cursor::new([vec![0_u8],1.25_f32.to_le_bytes().to_vec(),(-0.5_f32).to_le_bytes().to_vec()].concat());
        assert_eq!(transfer_special(&mut request,&mut reply,1,&[0;8],&[0.0;2],2).unwrap(),vec![1.25,-0.5]);
    }

    #[test]
    fn parity_check_accepts_rounding_but_rejects_corruption() {
        assert!(within_tolerance(0.0, 0.00001));
        assert!(within_tolerance(4.0, 4.0001));
        assert!(!within_tolerance(0.0, 0.01));
        assert!(!within_tolerance(1.0, 0.9));
        assert!(!within_tolerance(f32::NAN, 1.0));
        assert!(!within_tolerance(1.0, f32::INFINITY));
    }
}

impl Worker {
    /// Discard an obsolete result without copying any of its rows into a
    /// later render. Never enqueue another job behind an outstanding one.
    fn available(&mut self) -> io::Result<bool> {
        let Some((response, deadline)) = &self.abandoned else { return Ok(true); };
        match response.try_recv() {
            Ok(result) => {
                self.abandoned = None;
                match result {
                    Err(error) if error.kind()==io::ErrorKind::Unsupported => Ok(true),
                    other => other.map(|_| true),
                }
            }
            Err(mpsc::TryRecvError::Empty) if Instant::now() < *deadline => Ok(false),
            Err(mpsc::TryRecvError::Empty) => Err(io::Error::new(io::ErrorKind::TimedOut, "Abandoned GPU request timed out")),
            Err(error) => Err(io::Error::other(error)),
        }
    }

    fn start(python: &Path, mode: &str) -> io::Result<(Self, String)> {
        let candidates = python::candidates_for(python, mode);
        if candidates.is_empty() {
            return Err(io::Error::other("No Python interpreter found. Select the python.exe shown by IDLE's sys.executable."));
        }
        let deadline = Instant::now() + Duration::from_secs(75);
        let mut errors = Vec::new();
        for path in candidates {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                errors.push("Automatic search time limit reached; select an interpreter manually.".into());
                break;
            }
            let timeout = remaining.min(Duration::from_secs(if python.as_os_str().is_empty() { 20 } else { 60 }));
            match Self::start_at(&path, mode, timeout) {
                Ok(worker) => return Ok(worker),
                Err(error) => errors.push(format!("{}: {error}", path.display())),
            }
        }
        Err(io::Error::other(errors.join("\n")))
    }

    fn start_at(python: &Path, backend: &str, timeout: Duration) -> io::Result<(Self, String)> {
        if !python.is_absolute() || !python.is_file() {
            return Err(io::Error::other("Select an existing absolute Python executable"));
        }
        if cfg!(target_endian = "big") {
            return Err(io::Error::other("unsupported byte order"));
        }
        let mut command = Command::new(python);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            // Ignore PYTHON* overrides, but retain the user's installed site-packages.
            // device.py removes the implicit current-directory import path.
            .args(["-E", "-c", include_str!("device.py"), backend])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let (requests, jobs) = mpsc::channel::<Request>();
        let worker = Self { child, requests, abandoned: None };
        let (ready, handshake) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            let name = tag(&mut output).and_then(|code| {
                if code != 0 {
                    return Err(io::Error::other("invalid device handshake"));
                }
                message(&mut output)
            });
            let _ = ready.send(name);
            for job in jobs {
                let result = transfer(&mut input, &mut output, &job);
                let _ = job.result.send(result);
            }
        })?;
        let name = handshake
            .recv_timeout(timeout)
            .map_err(|_| io::Error::other("Python worker startup timed out or closed its output"))??;
        Ok((worker, name))
    }
}

/// Import PyTorch in a separate, short-lived process without touching the active renderer.
pub fn inspect_python(path: &Path) -> io::Result<String> {
    Worker::start(path, "inspect").map(|(_, details)| details)
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone)]
pub enum Status {
    Idle,
    Starting,
    Ready { name: String, batches: u64 },
    Failed(String),
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);
static DEVICE: Mutex<Option<Worker>> = Mutex::new(None);

pub fn status() -> Status {
    STATUS.lock().unwrap().clone()
}

fn failed(error: io::Error) {
    eprintln!("RynthV GPU disabled, using CPU: {error}");
    *STATUS.lock().unwrap() = Status::Failed(error.to_string());
}

fn initialize(slot: &mut Option<Worker>) {
    if slot.is_some() {
        return;
    }
    *STATUS.lock().unwrap() = Status::Starting;
    let config = tuning::active();
    let mode = match config.backend {
        Backend::Cuda => "cuda",
        Backend::DirectMl => "directml",
        Backend::Cpu => { failed(io::Error::other("CPU selected")); return; }
    };
    match Worker::start(&config.python, mode) {
        Ok((worker, name)) => {
            *slot = Some(worker);
            *STATUS.lock().unwrap() = Status::Ready { name, batches: 0 };
        }
        Err(error) => failed(error),
    }
}

/// Explicit retry only. Never hold the UI thread across worker startup.
pub fn probe() {
    let mut status = STATUS.lock().unwrap();
    if !matches!(*status, Status::Idle | Status::Failed(_)) {
        return;
    }
    *status = Status::Starting;
    drop(status);
    if let Err(error) = std::thread::Builder::new().spawn(|| {
        let mut slot = DEVICE.lock().unwrap();
        if matches!(self::status(), Status::Starting) {
            initialize(&mut slot);
        }
    }) {
        failed(error);
    }
}

/// Shared device entry for eligible affine and lowered convolution batches.
/// The caller owns whole-operator CPU fallback and cancellation checks.
pub(in crate::synthesis::inference) fn run(op: &Affine, input: &[f32], output: &mut [f32]) -> bool {
    run_request(Operation::Affine { op: op.clone(), transient: false }, input, output)
}

/// Dynamic activation matrices must never consume persistent weight cache space.
pub(in crate::synthesis::inference) fn run_transient(op: &Affine, input: &[f32], output: &mut [f32]) -> bool {
    run_request(Operation::Affine { op: op.clone(), transient: true }, input, output)
}

/// One bounded, device-resident operation group. Caller checks numeric
/// parity with its original operator before publishing any result.
pub(crate) fn run_special(opcode: u64, metadata: [u64;8], input: &[f32], output: &mut [f32]) -> bool {
    if input.is_empty() || input.len()>8*1024*1024 || output.is_empty() || output.len()>4*1024*1024 {
        return false;
    }
    run_request(Operation::Special {opcode,metadata,output_len:output.len()},input,output)
}

fn run_request(operation: Operation, input: &[f32], output: &mut [f32]) -> bool {
    let cancellation = crate::synthesis::execution::current();
    let cancelled = || cancellation.as_ref().is_some_and(crate::synthesis::execution::Cancellation::is_cancelled);
    if tuning::active().backend == Backend::Cpu || cancelled() {
        return false;
    }
    // A preview layer must not wait for a different owner's device job
    // or an asynchronous interpreter search. Use the established CPU path
    // for this entire layer instead; later eligible layers may use GPU.
    let Ok(mut slot) = DEVICE.try_lock() else { return false; };
    if slot.is_none() {
        match status() {
            Status::Failed(_) | Status::Starting => return false,
            _ => initialize(&mut slot), // explicit CLI/offline first use
        }
    }
    let Some(worker) = slot.as_mut() else {
        return false;
    };
    match worker.available() {
        Ok(true) => (),
        Ok(false) => return false,
        Err(error) => {
            *slot = None;
            failed(error);
            return false;
        }
    }
    if cancelled() {
        return false;
    }
    let (result, response) = mpsc::channel();
    let _ = worker.requests.send(Request {
        operation,
        input: input.to_vec(),
        result,
    });
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    match wait_response(&response, deadline, cancelled) {
        Awaited::Cancelled => {
            // The Python request may already be on the device. Keep its
            // receiver attached to the worker until it completes, so stale
            // renders release the Rust lock without losing cached weights.
            worker.abandoned = Some((response, deadline));
            false
        }
        Awaited::Finished(Ok(values)) => {
            if cancelled() {
                return false;
            }
            output.copy_from_slice(&values);
            if let Status::Ready { batches, .. } = &mut *STATUS.lock().unwrap() {
                if *batches == 0 {
                    eprintln!("RynthV GPU inference active");
                }
                *batches += 1;
            }
            true
        }
        Awaited::Finished(Err(error)) if error.kind() == io::ErrorKind::Unsupported => {
            // A synchronized special-operation failure is not a transport
            // error. Keep the worker and its resident model weights alive.
            eprintln!("RynthV GPU operation rejected, using CPU: {error}");
            false
        }
        Awaited::Finished(Err(error)) => {
            *slot = None;
            failed(error);
            false
        }
    }
}
