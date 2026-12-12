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
    run, run_rg, run_rg_passthrough, CancellationReport, ProcessError, ProcessOutcome,
    ProcessOutput, ProcessRequest, StdinMode, TerminationStage, RG_SCAN_TIMEOUT,
};
