//! Cooperative cancellation for one render. Prepared weights are shared, but
//! execution scopes and cancellation state belong to the captured render job.

use super::voice::{Result, VoiceError};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Debug)]
pub struct Cancellation {
    flag: Arc<AtomicBool>,
    parent: Option<Arc<Cancellation>>,
}

impl Cancellation {
    pub fn from_flag(flag: Arc<AtomicBool>) -> Self {
        Self { flag, parent: None }
    }

    /// Cancel an execution cursor without cancelling its owner render. The
    /// parent remains observable by kernels running on the cursor's worker.
    pub(crate) fn child(parent: Option<Self>) -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            parent: parent.map(Arc::new),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
            || self
                .parent
                .as_ref()
                .is_some_and(|parent| parent.is_cancelled())
    }

    pub(crate) fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }
}

use super::inference::quantized::Kernel;

thread_local! {
    static KERNEL: Cell<Kernel> = const { Cell::new(Kernel::Precise) };
}

pub(crate) fn kernel() -> Kernel { KERNEL.get() }

pub(crate) fn with_kernel<T>(kernel: Kernel, run: impl FnOnce() -> T) -> T {
    struct Restore(Kernel);
    impl Drop for Restore { fn drop(&mut self) { KERNEL.set(self.0); } }
    let _restore = Restore(KERNEL.replace(kernel));
    run()
}

/// Diagnostic-only arithmetic scope; ordinary editor rendering keeps its chosen kernel.
pub fn with_native_fixedpoint<T>(run: impl FnOnce() -> T) -> T {
    with_kernel(Kernel::NativeFixed, run)
}

thread_local! {
    static REFERENCE_DSP: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Explicit DSP override is separate from the neural arithmetic mode.
/// By default native fixed-point diagnostics also use the reference DSP.
pub(crate) fn reference_dsp() -> bool {
    reference_dsp_for_model(false)
}

pub(crate) fn reference_dsp_for_model(model_default: bool) -> bool {
    REFERENCE_DSP.get().unwrap_or_else(|| model_default || kernel() == Kernel::NativeFixed)
}

/// Scope only the source/filter strategy. Restore it even after unwinding.
pub fn with_reference_dsp<T>(reference: bool, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<bool>);
    impl Drop for Restore {
        fn drop(&mut self) { REFERENCE_DSP.set(self.0); }
    }
    let _restore = Restore(REFERENCE_DSP.replace(Some(reference)));
    run()
}

thread_local! {
    static CURRENT: RefCell<Option<Cancellation>> = const { RefCell::new(None) };
}

/// Parallel kernels must capture this on the calling thread and explicitly
/// pass the token into their work items; thread locals do not follow tasks.
pub fn current() -> Option<Cancellation> {
    CURRENT.with(|current| current.borrow().clone())
}

pub fn checkpoint() -> Result<()> {
    let cancelled = CURRENT.with(|current| {
        current
            .borrow()
            .as_ref()
            .is_some_and(Cancellation::is_cancelled)
    });
    if cancelled {
        Err(VoiceError::new("合成任务已由更新的编辑替代。"))
    } else {
        Ok(())
    }
}

/// Restore the caller's scope on both normal return and unwinding.
pub fn scope<T>(cancellation: Cancellation, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Cancellation>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.with(|current| *current.borrow_mut() = self.0.take());
        }
    }
    let previous = CURRENT.with(|current| current.replace(Some(cancellation)));
    let _restore = Restore(previous);
    run()
}

#[cfg(test)]
mod reference_scope_tests {
    use super::*;
    #[test]
    fn reference_dsp_override_is_independent_and_restored() {
        assert!(!reference_dsp());
        with_reference_dsp(true, || {
            assert!(reference_dsp());
            assert_eq!(kernel(), Kernel::Precise);
            with_reference_dsp(false, || assert!(!reference_dsp()));
            assert!(reference_dsp());
        });
        with_native_fixedpoint(|| {
            assert!(reference_dsp());
            with_reference_dsp(false, || assert!(!reference_dsp()));
            assert!(reference_dsp());
        });
        assert!(!reference_dsp());
    }
}
