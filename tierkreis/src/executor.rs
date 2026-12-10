/*!
This module defines the interface and some standard implementations of [Executor]
as well as some utility functions and an [`ExecutorRegistry`] type.
*/
pub(crate) mod commands;
pub mod hpc;
pub mod inmemory;
pub mod interface;
pub mod nexus;
pub mod qdmi;
#[cfg(unix)]
pub mod qrmi;
pub mod subprocess;

pub use crate::executor::hpc::HPCExecutor;
pub use crate::executor::hpc::{
    pbs::PbsWrapper,
    pjsub::PjsubWrapper,
    slurm::SlurmWrapper,
    spec::{JobSpec, SchedulerWrapper},
};
pub use crate::executor::inmemory::InMemoryExecutor;
pub use crate::executor::interface::Executor;
pub use crate::executor::nexus::NexusExecutor;
pub use crate::executor::qdmi::QdmiExecutorConfig;
#[cfg(all(feature = "qdmi", target_os = "linux"))]
pub use crate::executor::qdmi::{QdmiExecutor, QdmiPayload, QdmiProgramFormat};
#[cfg(unix)]
pub use crate::executor::qrmi::{QrmiExecutor, QrmiExecutorConfig, QrmiPayload, QrmiResourceType};
pub use crate::executor::subprocess::SubprocessExecutor;

use std::{collections::HashMap, sync::Arc};

/// [`ExecutorRegistry`] is sharable mapping of configured [Executor] names
/// to various implementations.
///
/// Note that it is possible to have multiple instances of the same [Executor]
/// implementation with different names in order to use different configurations.
pub type ExecutorRegistry = Arc<HashMap<String, Box<dyn Executor>>>;
