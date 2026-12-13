//! Non-interactive, shell-free process execution and wrapper-owned output primitives.

mod atomic_output;
mod cancellation;
mod rg_resources;
mod runner;

pub use atomic_output::{OutputCommitError, PreparedOutput};
pub use cancellation::{CancellationKind, CancellationToken, SignalRelay, SignalRelayError};
pub use rg_resources::RgResources;
pub(crate) use runner::cancellation_from_exit_status;
pub use runner::{
    run, run_buffered, run_rg, run_rg_passthrough, run_rg_passthrough_timed, CancellationReport,
    CapturedBytes, ProcessError, ProcessOutcome, ProcessOutput, ProcessRequest, RgTiming,
    StdinMode, TerminationStage, RG_SCAN_TIMEOUT,
};
