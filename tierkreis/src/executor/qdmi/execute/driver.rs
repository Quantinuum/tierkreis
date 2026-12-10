use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Mutex,
        mpsc::{Sender, channel},
    },
    thread,
};

use miette::{Context, IntoDiagnostic, miette};
use qdmi_rs::{Device, Job, JobStatus, Session};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

use super::{JobSource, Program, QdmiPayload};

type Command = Box<dyn FnOnce(&mut Driver) + Send>;

static DRIVER_THREAD: Mutex<Option<Sender<Command>>> = Mutex::new(None);

#[derive(Default)]
struct Driver {
    connections: HashMap<Uuid, Connection>,
}

struct Connection {
    jobs: HashMap<Uuid, Job>,
    device: Device,
}

impl Driver {
    fn connection(&mut self, id: Uuid) -> miette::Result<&mut Connection> {
        self.connections
            .get_mut(&id)
            .ok_or_else(|| miette!("QDMI session is closed"))
    }
}

// The example driver has process-wide state, and qdmi-rs uses Rc and raw
// handles. Create, use and drop every native handle on this one thread.
fn driver_thread() -> miette::Result<Sender<Command>> {
    let mut stored = DRIVER_THREAD
        .lock()
        .map_err(|_| miette!("QDMI driver thread lock is poisoned"))?;
    if let Some(sender) = stored.as_ref() {
        return Ok(sender.clone());
    }

    let (sender, receiver) = channel::<Command>();
    thread::Builder::new()
        .name("tierkreis-qdmi".to_owned())
        .spawn(move || {
            let mut driver = Driver::default();
            while let Ok(command) = receiver.recv() {
                command(&mut driver);
            }
        })
        .into_diagnostic()
        .wrap_err("Failed to start QDMI driver thread")?;
    *stored = Some(sender.clone());
    Ok(sender)
}

async fn call<T: Send + 'static>(
    sender: &Sender<Command>,
    f: impl FnOnce(&mut Driver) -> miette::Result<T> + Send + 'static,
) -> miette::Result<T> {
    let (reply, result) = oneshot::channel();
    sender
        .send(Box::new(move |driver| {
            let _ = reply.send(f(driver));
        }))
        .map_err(|_| miette!("QDMI driver thread is unavailable"))?;
    result
        .await
        .into_diagnostic()
        .wrap_err("QDMI driver thread ended before replying")?
}

pub(super) struct Client {
    sender: Sender<Command>,
    id: Uuid,
}

impl Client {
    pub(super) async fn connect(device_id: String, token: Option<String>) -> miette::Result<Self> {
        let client = Self {
            sender: driver_thread()?,
            id: Uuid::new_v4(),
        };
        let id = client.id;
        call(&client.sender, move |driver| {
            let mut builder = Session::builder()
                .into_diagnostic()
                .wrap_err("Failed to allocate QDMI session")?;
            if let Some(token) = token {
                builder = builder
                    .token(&token)
                    .into_diagnostic()
                    .wrap_err("Failed to set QDMI session token")?;
            }
            let session = builder
                .connect()
                .into_diagnostic()
                .wrap_err("Failed to connect QDMI session")?;
            let device = select_device(&session, &device_id)?;
            driver.connections.insert(
                id,
                Connection {
                    device,
                    jobs: HashMap::new(),
                },
            );
            Ok(())
        })
        .await?;
        Ok(client)
    }

    pub(super) async fn start(
        &self,
        source: JobSource,
        cancellation: watch::Receiver<bool>,
    ) -> miette::Result<Option<(JobLease, String)>> {
        // Keep the lease while waiting for the reply so an abandoned future
        // still releases any native handle installed by the command.
        let lease = JobLease {
            sender: self.sender.clone(),
            connection_id: self.id,
            id: Uuid::new_v4(),
        };
        let connection_id = self.id;
        let id = lease.id;
        let job_id = call(&self.sender, move |driver| {
            let connection = driver.connection(connection_id)?;
            let (job, job_id) = match source {
                JobSource::Submit(payload) => {
                    let Some(job) = submit(&connection.device, payload, &cancellation)? else {
                        return Ok(None);
                    };
                    let job_id = match job.id() {
                        Ok(job_id) if !job_id.is_empty() && !job_id.contains('\0') => job_id,
                        result => {
                            let reason = result.err().map_or_else(
                                || "the driver returned an invalid ID".to_owned(),
                                |err| err.to_string(),
                            );
                            let cancellation = match job.cancel() {
                                Ok(()) => "Requested cancellation of the submitted job".to_owned(),
                                Err(err) => format!("The driver also rejected cancellation: {err}"),
                            };
                            return Err(miette!("{reason}. {cancellation}"))
                                .wrap_err("Failed to get submitted QDMI job ID");
                        }
                    };
                    (job, job_id)
                }
                JobSource::Recover(job_id) => {
                    let job = connection
                        .device
                        .retrieve_job(&job_id)
                        .into_diagnostic()
                        .wrap_err_with(|| format!("Failed to recover QDMI job `{job_id}`"))?;
                    (job, job_id)
                }
            };
            connection.jobs.insert(id, job);
            Ok(Some(job_id))
        })
        .await?;
        Ok(job_id.map(|job_id| (lease, job_id)))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let id = self.id;
        let _ = self.sender.send(Box::new(move |driver| {
            driver.connections.remove(&id);
        }));
    }
}

fn select_device(session: &Session, device_id: &str) -> miette::Result<Device> {
    let mut selected = None;
    for device in session
        .devices()
        .into_diagnostic()
        .wrap_err("Failed to list QDMI devices")?
    {
        match device.id() {
            Ok(id) if id == device_id => {
                if selected.replace(device).is_some() {
                    return Err(miette!("Multiple QDMI devices advertise ID `{device_id}`"));
                }
            }
            Ok(_) | Err(qdmi_rs::Error::NotSupported) => {}
            Err(err) => {
                return Err(err)
                    .into_diagnostic()
                    .wrap_err("Failed to read QDMI device ID");
            }
        }
    }
    selected.ok_or_else(|| miette!("No QDMI device advertises ID `{device_id}`"))
}

fn submit(
    device: &Device,
    payload: QdmiPayload,
    cancellation: &watch::Receiver<bool>,
) -> miette::Result<Option<Job>> {
    if *cancellation.borrow() {
        return Ok(None);
    }
    let format = payload.format.into();
    let shots = payload.shots.get();
    let program = payload.decode_program()?;
    let mut draft = device
        .create_job()
        .into_diagnostic()
        .wrap_err("Failed to create QDMI job")?;
    match program {
        Program::Text(text) => draft.set_text_program(format, &text),
        Program::Binary(bytes) => draft.set_binary_program(format, &bytes),
    }
    .into_diagnostic()
    .wrap_err("Failed to set QDMI job program")?;
    draft
        .set_shots(shots)
        .into_diagnostic()
        .wrap_err("Failed to set QDMI job shots")?;
    if *cancellation.borrow() {
        return Ok(None);
    }
    draft
        .submit()
        .map(Some)
        .into_diagnostic()
        .wrap_err("Failed to submit QDMI job")
}

pub(super) struct JobLease {
    sender: Sender<Command>,
    connection_id: Uuid,
    id: Uuid,
}

impl JobLease {
    async fn operation<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Job) -> miette::Result<T> + Send + 'static,
    ) -> miette::Result<T> {
        let connection_id = self.connection_id;
        let id = self.id;
        call(&self.sender, move |driver| {
            let job = driver
                .connection(connection_id)?
                .jobs
                .get(&id)
                .ok_or_else(|| miette!("QDMI job handle is closed"))?;
            operation(job)
        })
        .await
    }

    pub(super) async fn status(&self) -> miette::Result<JobStatus> {
        self.operation(|job| {
            job.status()
                .into_diagnostic()
                .wrap_err("Failed to poll QDMI job")
        })
        .await
    }

    pub(super) async fn request_cancellation(&self, job_id: &str) {
        if let Err(err) = self.operation(|job| job.cancel().into_diagnostic()).await {
            tracing::warn!(%job_id, %err, "QDMI job cancellation request failed");
        }
    }

    pub(super) async fn histogram(&self) -> miette::Result<BTreeMap<String, usize>> {
        self.operation(|job| {
            let counts = job
                .histogram()
                .into_diagnostic()
                .wrap_err("Failed to read QDMI job histogram")?;
            let size = counts.len();
            let histogram: BTreeMap<_, _> = counts.into_iter().collect();
            if histogram.len() != size {
                return Err(miette!("QDMI histogram contains repeated bit strings"));
            }
            Ok(histogram)
        })
        .await
    }
}

impl Drop for JobLease {
    fn drop(&mut self) {
        let connection_id = self.connection_id;
        let id = self.id;
        let _ = self.sender.send(Box::new(move |driver| {
            if let Some(connection) = driver.connections.get_mut(&connection_id) {
                connection.jobs.remove(&id);
            }
        }));
    }
}
