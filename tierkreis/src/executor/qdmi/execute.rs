use std::{
    collections::HashMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use futures::{FutureExt, StreamExt, channel::mpsc, future::BoxFuture, stream::BoxStream};
use miette::{Context, IntoDiagnostic, miette};
use qdmi_rs::{JobStatus, ProgramFormat};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{mpsc as commands, watch},
    task::JoinHandle,
};
use uuid::Uuid;

use crate::{
    asset_storage::{AssetStorageRegistry, load_asset, reserve_asset_specs, save_asset_with_spec},
    event::{
        EventReceiver, EventSender, RuntimeEvent, send_cancelled, send_complete, send_error,
        send_queued, send_running,
    },
    executor::{
        Executor,
        interface::{TaskPlan, WorkerSpec},
    },
    location::Location,
};

use self::driver::Client;
use super::QdmiExecutorConfig;

mod driver;
#[cfg(test)]
mod tests;

const WORKER_NAME: &str = "qdmi_worker";
const TASK_NAME: &str = "run";
const PAYLOAD_INPUT: &str = "payload";
const RESULT_OUTPUT: &str = "result";

/// A program format accepted by the QDMI executor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QdmiProgramFormat {
    /// `OpenQASM` 2 source text.
    Qasm2,
    /// `OpenQASM` 3 source text.
    Qasm3,
    /// Textual QIR base profile.
    QirBaseString,
    /// Binary QIR base profile, encoded in base64.
    QirBaseModule,
    /// Textual QIR adaptive profile.
    QirAdaptiveString,
    /// Binary QIR adaptive profile, encoded in base64.
    QirAdaptiveModule,
    /// Binary Qiskit QPY, encoded in base64.
    Qpy,
    /// IQM JSON source text.
    IqmJson,
}

impl From<QdmiProgramFormat> for ProgramFormat {
    fn from(format: QdmiProgramFormat) -> Self {
        match format {
            QdmiProgramFormat::Qasm2 => Self::Qasm2,
            QdmiProgramFormat::Qasm3 => Self::Qasm3,
            QdmiProgramFormat::QirBaseString => Self::QirBaseString,
            QdmiProgramFormat::QirBaseModule => Self::QirBaseModule,
            QdmiProgramFormat::QirAdaptiveString => Self::QirAdaptiveString,
            QdmiProgramFormat::QirAdaptiveModule => Self::QirAdaptiveModule,
            QdmiProgramFormat::Qpy => Self::Qpy,
            QdmiProgramFormat::IqmJson => Self::IqmJson,
        }
    }
}

/// JSON payload for `qdmi_worker.run`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QdmiPayload {
    /// The program representation.
    pub format: QdmiProgramFormat,
    /// Source text or standard base64, as specified by `format`.
    pub program: String,
    /// Positive number of shots requested for this job.
    pub shots: NonZeroUsize,
}

enum Program {
    Text(String),
    Binary(Vec<u8>),
}

impl QdmiPayload {
    fn decode_program(self) -> miette::Result<Program> {
        if self.program.is_empty() {
            return Err(miette!("QDMI program is empty"));
        }
        match self.format {
            QdmiProgramFormat::QirBaseModule
            | QdmiProgramFormat::QirAdaptiveModule
            | QdmiProgramFormat::Qpy => STANDARD
                .decode(self.program)
                .map(Program::Binary)
                .into_diagnostic()
                .wrap_err("Failed to decode QDMI binary program as base64"),
            _ if self.program.contains('\0') => Err(miette!("QDMI text program contains a NUL")),
            _ => Ok(Program::Text(self.program)),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SavedJob {
    device_id: String,
    job_id: String,
}

enum JobSource {
    Submit(QdmiPayload),
    Recover(String),
}

type TaskKey = (Uuid, u32, Location);

enum Command {
    Dispatch(Vec<TaskPlan>),
    Cancel(Vec<TaskKey>),
}

enum Registration {
    Active(watch::Sender<bool>),
    CancelBeforeDispatch,
}

struct Background {
    client: Client,
    device_id: String,
    storage: AssetStorageRegistry,
    output_storage_name: String,
    poll_interval: Duration,
}

impl Background {
    async fn job_source(&self, plan: &TaskPlan) -> miette::Result<JobSource> {
        if let Some(handle) = &plan.task_handle {
            let handle: SavedJob = serde_json::from_str(handle)
                .into_diagnostic()
                .wrap_err("Invalid saved QDMI job handle")?;
            if handle.device_id != self.device_id {
                return Err(miette!(
                    "Cannot recover QDMI job for device `{}` on device `{}`",
                    handle.device_id,
                    self.device_id
                ));
            }
            return Ok(JobSource::Recover(handle.job_id));
        }
        let asset = load_asset(&self.storage, &plan.inputs, PAYLOAD_INPUT).await?;
        let payload = serde_json::from_slice(&asset)
            .into_diagnostic()
            .wrap_err("Failed to decode QDMI payload")?;
        Ok(JobSource::Submit(payload))
    }

    async fn run_task(
        &self,
        plan: &TaskPlan,
        events: &mut EventSender,
        cancellation: &mut watch::Receiver<bool>,
    ) -> miette::Result<()> {
        let (run, attempt, loc) = (plan.workflow_run_id, plan.attempt, &plan.loc);
        if *cancellation.borrow() && plan.task_handle.is_none() {
            return send_cancelled(events, run, attempt, loc.clone()).await;
        }

        let source = self.job_source(plan).await?;
        let output_storage_name = plan
            .output_storage_name
            .as_deref()
            .unwrap_or(&self.output_storage_name);
        let output = reserve_asset_specs(&self.storage, output_storage_name, 1)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| miette!("Failed to reserve QDMI result asset"))?;
        let fresh = matches!(&source, JobSource::Submit(_));
        let Some((job, job_id)) = self.client.start(source, cancellation.clone()).await? else {
            return send_cancelled(events, run, attempt, loc.clone()).await;
        };
        let handle = serde_json::to_string(&SavedJob {
            device_id: self.device_id.clone(),
            job_id: job_id.clone(),
        })
        .into_diagnostic()?;
        if let Err(err) = send_queued(events, run, attempt, loc.clone(), Some(handle)).await {
            if fresh {
                job.request_cancellation(&job_id).await;
            }
            return Err(err);
        }

        let mut sent_running = false;
        let mut requested_cancel = false;
        loop {
            if !requested_cancel && *cancellation.borrow_and_update() {
                requested_cancel = true;
                job.request_cancellation(&job_id).await;
            }
            match job.status().await? {
                JobStatus::Created | JobStatus::Submitted | JobStatus::Queued => {}
                JobStatus::Running => {
                    if !sent_running {
                        send_running(events, run, attempt, loc.clone(), None, None).await?;
                        sent_running = true;
                    }
                }
                JobStatus::Done => {
                    let histogram =
                        serde_json::to_vec(&job.histogram().await?).into_diagnostic()?;
                    save_asset_with_spec(&self.storage, &output, histogram).await?;
                    return send_complete(
                        events,
                        run,
                        attempt,
                        vec![(
                            loc.clone(),
                            HashMap::from([(RESULT_OUTPUT.to_owned(), output)]),
                        )],
                    )
                    .await;
                }
                JobStatus::Cancelled => {
                    return send_cancelled(events, run, attempt, loc.clone()).await;
                }
                JobStatus::Failed => return Err(miette!("QDMI job `{job_id}` failed")),
                status => {
                    return Err(miette!(
                        "QDMI job `{job_id}` returned an unsupported status {status:?}"
                    ));
                }
            }
            tokio::select! {
                () = tokio::time::sleep(self.poll_interval) => {},
                Ok(()) = cancellation.changed(), if !requested_cancel => {},
            }
        }
    }

    async fn process(self, mut commands: commands::Receiver<Command>, events: EventSender) {
        let mut registrations = HashMap::new();
        let mut running = futures::stream::FuturesUnordered::new();
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Dispatch(plans)) => for plan in plans {
                        let key = (plan.workflow_run_id, plan.attempt, plan.loc.clone());
                        let cancelled = match registrations.get(&key) {
                            Some(Registration::Active(_)) => continue,
                            Some(Registration::CancelBeforeDispatch) => true,
                            None => false,
                        };
                        let (sender, mut receiver) = watch::channel(cancelled);
                        registrations.insert(key.clone(), Registration::Active(sender));
                        let mut events = events.clone();
                        let background = &self;
                        running.push(async move {
                            if let Err(err) = background.run_task(&plan, &mut events, &mut receiver).await {
                                let _ = send_error(&mut events, key.0, key.1, key.2.clone(), &err).await;
                            }
                            key
                        });
                    },
                    Some(Command::Cancel(keys)) => for key in keys {
                        match registrations.entry(key).or_insert(Registration::CancelBeforeDispatch) {
                            Registration::Active(sender) => { sender.send_replace(true); }
                            Registration::CancelBeforeDispatch => {}
                        }
                    },
                    None => break,
                },
                Some(key) = running.next() => { registrations.remove(&key); }
            }
        }
    }
}

/// Executor for single-program quantum jobs on a fixed QDMI 1.4 device.
pub struct QdmiExecutor {
    commands: commands::Sender<Command>,
    event_receiver: Mutex<Option<EventReceiver>>,
    background: JoinHandle<()>,
}

impl QdmiExecutor {
    /// Connect a QDMI session and select the configured device.
    ///
    /// # Errors
    ///
    /// Returns an error if the settings or output storage are invalid, the
    /// session cannot connect, or the configured device cannot be selected.
    pub async fn try_new(
        config: &QdmiExecutorConfig,
        asset_storage_registry: &AssetStorageRegistry,
        output_storage_name: &str,
    ) -> miette::Result<Self> {
        if !asset_storage_registry.contains_key(output_storage_name) {
            return Err(miette!(
                "Unknown QDMI output storage `{output_storage_name}`"
            ));
        }
        if config.poll_interval_secs == 0 {
            return Err(miette!("QDMI poll_interval_secs must be positive"));
        }
        if config.device_id.is_empty() || config.device_id.contains('\0') {
            return Err(miette!(
                "QDMI device_id must be nonempty and contain no NUL"
            ));
        }
        let token = config
            .token_env
            .as_ref()
            .map(|name| {
                std::env::var(name).map_err(|_| miette!("Cannot read QDMI token variable `{name}`"))
            })
            .transpose()?;
        let client = Client::connect(config.device_id.clone(), token).await?;
        let background = Background {
            client,
            device_id: config.device_id.clone(),
            storage: Arc::clone(asset_storage_registry),
            output_storage_name: output_storage_name.to_owned(),
            poll_interval: Duration::from_secs(config.poll_interval_secs),
        };
        let (commands, receiver) = commands::channel(64);
        let (events, event_receiver) = mpsc::channel(64);
        Ok(Self {
            commands,
            event_receiver: Mutex::new(Some(event_receiver)),
            background: tokio::spawn(background.process(receiver, events)),
        })
    }
}

impl Drop for QdmiExecutor {
    fn drop(&mut self) {
        self.background.abort();
    }
}

impl Executor for QdmiExecutor {
    fn workers(&self) -> BoxFuture<'_, miette::Result<Vec<WorkerSpec>>> {
        futures::future::ok(vec![WorkerSpec {
            worker_name: WORKER_NAME.to_owned(),
        }])
        .boxed()
    }

    fn execute(&self, task_plans: Vec<TaskPlan>) -> BoxFuture<'_, miette::Result<()>> {
        async move {
            for plan in &task_plans {
                if plan.worker_name != WORKER_NAME || plan.task_name != TASK_NAME {
                    return Err(miette!(
                        "Unknown QDMI task `{}.{}`",
                        plan.worker_name,
                        plan.task_name
                    ));
                }
                if plan.inputs.len() != 1 || !plan.inputs.contains_key(PAYLOAD_INPUT) {
                    return Err(miette!("QDMI task inputs must contain only `payload`"));
                }
                if plan.outputs.len() != 1 || !plan.outputs.contains(RESULT_OUTPUT) {
                    return Err(miette!("QDMI task outputs must contain only `result`"));
                }
            }
            self.commands
                .send(Command::Dispatch(task_plans))
                .await
                .map_err(|_| miette!("QDMI executor is unavailable"))
        }
        .boxed()
    }

    fn listen(&self) -> miette::Result<BoxStream<'static, RuntimeEvent>> {
        let receiver = self
            .event_receiver
            .try_lock()
            .map_err(|err| miette!("Failed to listen to QDMI executor: {err}"))?
            .take()
            .ok_or_else(|| miette!("QDMI executor is already being listened to"))?;
        Ok(receiver.boxed())
    }

    fn cancel(
        &self,
        workflow_run_id: Uuid,
        attempt: u32,
        task_locations: Vec<Location>,
    ) -> BoxFuture<'_, miette::Result<()>> {
        async move {
            let keys = task_locations
                .into_iter()
                .map(|loc| (workflow_run_id, attempt, loc))
                .collect();
            self.commands
                .send(Command::Cancel(keys))
                .await
                .map_err(|_| miette!("QDMI executor is unavailable"))
        }
        .boxed()
    }
}
