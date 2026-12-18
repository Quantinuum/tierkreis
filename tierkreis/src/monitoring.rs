/*!
This module defines the central logging and tracing capabilities of the runtime.
*/
use miette::{Context, IntoDiagnostic, miette};
use opentelemetry::metrics::MeterProvider;
use opentelemetry::propagation::TextMapCompositePropagator;
use opentelemetry::{KeyValue, global, trace::TracerProvider};
use opentelemetry_otlp::{ExporterBuildError, WithExportConfig, WithTonicConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::propagation::{BaggagePropagator, TraceContextPropagator};
use opentelemetry_sdk::trace::{SdkTracerProvider, Tracer};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::SeekFrom;
use std::time::Instant;
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::process::Command;
use tracing_appender::non_blocking::{NonBlocking, WorkerGuard};
use tracing_opentelemetry::{MetricsLayer, OpenTelemetryLayer};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt;
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use uuid::Uuid;

use crate::config::tierkreis_home_dir;
use crate::location::Location;

/// The log format to use for the runtime.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum LogFormat {
    Json,
    Pretty,
    Compact,
}

/// The logging configuration for the runtime.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoggingConfig {
    log_file: Option<PathBuf>,
    log_format: LogFormat,
    log_level: Option<String>,

    otel_endpoint: Option<String>,
    service_name: Option<String>,
    service_namespace: Option<String>,
    #[serde(default)]
    otel_traces: bool,
    #[serde(default)]
    otel_metrics: bool,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        let tierkreis_log = crate::config::tierkreis_home_dir().join("tierkreis.log");

        let otel_endpoint = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok();

        LoggingConfig {
            log_file: Some(tierkreis_log),
            log_format: LogFormat::Compact,
            log_level: Some("info".to_string()),
            otel_endpoint,
            service_name: Some("tierkreis".to_string()),
            service_namespace: None,
            otel_traces: false,
            otel_metrics: false,
        }
    }
}

impl LoggingConfig {
    /// Create a new [`LoggingConfig`] with a custom service name.
    #[must_use]
    pub fn new_with_custom_name(name: &str) -> Self {
        Self {
            service_name: Some(name.to_string()),
            ..Default::default()
        }
    }

    /// Override the configured logging level.
    pub fn set_log_level(&mut self, log_level: impl Into<String>) {
        self.log_level = Some(log_level.into());
    }
}

static LOG_GUARD: Mutex<Option<WorkerGuard>> = Mutex::new(None);
static LOGGING_INITIALIZED: OnceLock<()> = OnceLock::new();
static TRACER_PROVIDER: Mutex<Option<SdkTracerProvider>> = Mutex::new(None);
static METER_PROVIDER: Mutex<Option<SdkMeterProvider>> = Mutex::new(None);
static METRICS: OnceLock<OperationMetrics> = OnceLock::new();

struct OperationMetrics {
    duration: opentelemetry::metrics::Histogram<f64>,
    operations: opentelemetry::metrics::Counter<u64>,
    bytes: opentelemetry::metrics::Counter<u64>,
    tasks: opentelemetry::metrics::UpDownCounter<i64>,
    reused: opentelemetry::metrics::Counter<u64>,
}

pub(crate) fn metrics_enabled() -> bool {
    METRICS.get().is_some()
}

/// A bounded-cardinality duration measurement, inactive without an enabled meter.
pub(crate) struct OperationTimer {
    started: Option<Instant>,
    component: &'static str,
    operation: &'static str,
}

impl OperationTimer {
    pub(crate) fn new(component: &'static str, operation: &'static str) -> Self {
        Self {
            started: METRICS.get().map(|_| Instant::now()),
            component,
            operation,
        }
    }
}

impl Drop for OperationTimer {
    fn drop(&mut self) {
        if let (Some(started), Some(metrics)) = (self.started, METRICS.get()) {
            let attributes = [
                KeyValue::new("component", self.component),
                KeyValue::new("operation", self.operation),
            ];
            metrics
                .duration
                .record(started.elapsed().as_secs_f64(), &attributes);
            metrics.operations.add(1, &attributes);
        }
    }
}

pub(crate) fn record_io_bytes(operation: &'static str, bytes: usize) {
    if let Some(metrics) = METRICS.get() {
        metrics
            .bytes
            .add(bytes as u64, &[KeyValue::new("operation", operation)]);
    }
}

pub(crate) struct QueueTracker {
    executor: &'static str,
    previous_pending: i64,
    previous_running: i64,
}

impl QueueTracker {
    pub(crate) fn new(executor: &'static str) -> Self {
        Self {
            executor,
            previous_pending: 0,
            previous_running: 0,
        }
    }

    pub(crate) fn record(&mut self, pending: usize, running: usize) {
        if let Some(metrics) = METRICS.get() {
            for (state, value, previous) in [
                ("pending", pending, &mut self.previous_pending),
                ("running", running, &mut self.previous_running),
            ] {
                let value = i64::try_from(value).expect("Task counts fit into i64");
                metrics.tasks.add(
                    value - *previous,
                    &[
                        KeyValue::new("executor", self.executor),
                        KeyValue::new("state", state),
                    ],
                );
                *previous = value;
            }
        }
    }
}

impl Drop for QueueTracker {
    fn drop(&mut self) {
        self.record(0, 0);
    }
}

pub(crate) fn record_asset_reuse() {
    if let Some(metrics) = METRICS.get() {
        metrics.reused.add(1, &[]);
    }
}

pub(crate) fn task_environment(
    environment: &mut HashMap<String, String>,
    run_id: Uuid,
    attempt: u32,
    location: &Location,
    launch_id: Uuid,
) {
    environment.extend([
        ("TKR_RUN_ID".to_string(), run_id.to_string()),
        ("TKR_ATTEMPT".to_string(), attempt.to_string()),
        ("TKR_LOCATION".to_string(), location.to_string()),
        ("TKR_LAUNCH_ID".to_string(), launch_id.to_string()),
    ]);
}

/// Export completed trace spans and metrics without shutting down the providers.
///
/// # Errors
///
/// Returns an error if the provider lock is poisoned or exporting spans fails.
pub fn flush_traces() -> miette::Result<()> {
    let provider = TRACER_PROVIDER
        .lock()
        .map_err(|error| miette::miette!("Failed to lock tracer provider: {error}"))?
        .clone();
    if let Some(provider) = provider {
        provider
            .force_flush()
            .map_err(|error| miette::miette!("Failed to flush trace spans: {error}"))?;
    }
    let provider = METER_PROVIDER
        .lock()
        .map_err(|error| miette!("Failed to lock meter provider: {error}"))?
        .clone();
    if let Some(provider) = provider {
        provider
            .force_flush()
            .map_err(|error| miette!("Failed to flush metrics: {error}"))?;
    }
    Ok(())
}

/// Flush buffered log lines to the log file and shut down OpenTelemetry.
///
/// The non-blocking appender only drains when its guard is dropped, so this
/// consumes the guard. Also shuts down the tracer provider to flush any
/// pending spans.
pub fn flush_logs() {
    if let Ok(mut guard) = LOG_GUARD.lock() {
        drop(guard.take());
    }
    // Shutdown the tracer provider to ensure all spans are flushed
    if let Ok(mut provider) = TRACER_PROVIDER.lock()
        && let Some(p) = provider.take()
        && let Err(error) = p.shutdown()
    {
        eprintln!("Failed to shut down trace exporter: {error}");
    }
    if let Ok(mut provider) = METER_PROVIDER.lock()
        && let Some(provider) = provider.take()
        && let Err(error) = provider.shutdown()
    {
        eprintln!("Failed to shut down metric exporter: {error}");
    }
}

macro_rules! with_format_layer {
    ($log_format:expr, $writer:expr, |$fmt_layer:ident| $body:block) => {
        match $log_format {
            LogFormat::Json => {
                let $fmt_layer = fmt::layer().json().with_writer($writer);
                $body
            }
            LogFormat::Pretty => {
                let $fmt_layer = fmt::layer().pretty().with_writer($writer);
                $body
            }
            LogFormat::Compact => {
                let $fmt_layer = fmt::layer().compact().with_writer($writer);
                $body
            }
        }
    };
}

fn init_tracing_layer<S>(
    otlp: &str,
    resource: &Resource,
) -> Result<OpenTelemetryLayer<S, Tracer>, ExporterBuildError>
where
    for<'s> S: LookupSpan<'s> + tracing::Subscriber,
{
    global::set_text_map_propagator(TextMapCompositePropagator::new(vec![
        Box::new(TraceContextPropagator::new()),
        Box::new(BaggagePropagator::new()),
    ]));
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_tonic()
        .with_compression(opentelemetry_otlp::Compression::Gzip)
        .with_endpoint(otlp)
        .build()?;

    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(resource.clone())
        .build();

    global::set_tracer_provider(provider.clone());

    // Store the provider so we can shutdown later
    if let Ok(mut stored_provider) = TRACER_PROVIDER.lock() {
        *stored_provider = Some(provider.clone());
    }

    Ok(tracing_opentelemetry::layer().with_tracer(provider.tracer("tierkreis")))
}

fn init_metrics_layer<S>(
    otlp: &str,
    resource: &Resource,
) -> Result<MetricsLayer<S, SdkMeterProvider>, ExporterBuildError>
where
    for<'s> S: LookupSpan<'s> + tracing::Subscriber,
{
    let exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_tonic()
        .with_compression(opentelemetry_otlp::Compression::Gzip)
        .with_endpoint(otlp)
        .build()?;

    let provider = SdkMeterProvider::builder()
        .with_resource(resource.clone())
        .with_periodic_exporter(exporter)
        .build();

    global::set_meter_provider(provider.clone());
    let meter = provider.meter("tierkreis");
    METRICS.get_or_init(|| OperationMetrics {
        duration: meter
            .f64_histogram("tierkreis.operation.duration")
            .with_unit("s")
            .build(),
        operations: meter.u64_counter("tierkreis.operations").build(),
        bytes: meter
            .u64_counter("tierkreis.io.bytes")
            .with_unit("By")
            .build(),
        tasks: meter
            .i64_up_down_counter("tierkreis.executor.tasks")
            .build(),
        reused: meter.u64_counter("tierkreis.asset.reused").build(),
    });
    if let Ok(mut stored) = METER_PROVIDER.lock() {
        *stored = Some(provider.clone());
    }

    Ok(MetricsLayer::new(provider))
}

fn log_filter(log_level: Option<&str>) -> EnvFilter {
    // EnvFilter::try_from_default_env()
    EnvFilter::new(format!("tierkreis={}", log_level.unwrap_or("info")))
}

fn service_resource(config: &LoggingConfig) -> Resource {
    Resource::builder()
        .with_attributes(vec![
            KeyValue::new(
                "service.name",
                config
                    .service_name
                    .clone()
                    .unwrap_or_else(|| "tierkreis".to_string()),
            ),
            KeyValue::new(
                "service.namespace",
                config
                    .service_namespace
                    .clone()
                    .unwrap_or_else(|| "tierkreis".to_string()),
            ),
        ])
        .build()
}

pub(crate) fn task_log_dir(
    run_id: Uuid,
    attempt: u32,
    location: &Location,
    launch_id: Uuid,
) -> miette::Result<PathBuf> {
    if location.is_root() {
        return Err(miette!("Tasks cannot be run as the root location"));
    }

    Ok(tierkreis_home_dir()
        .join("logs")
        .join("v1")
        .join("runs")
        .join(run_id.to_string())
        .join(format!("attempt-{attempt}"))
        .join(location.to_string())
        .join(launch_id.to_string()))
}

// Read the last 20 lines of a file into a String.
//
// Useful for reading the tail of log files.
pub(crate) async fn read_file_tail(file_path: &Path) -> Result<String, miette::Error> {
    let mut file = File::open(file_path)
        .await
        .into_diagnostic()
        .wrap_err("Failed to open file")?;
    let file_len = file.metadata().await.into_diagnostic()?.len();
    file.seek(SeekFrom::Start(file_len.saturating_sub(2048)))
        .await
        .into_diagnostic()
        .wrap_err("Failed to seek to near file end")?;

    // It's possible that if the lines are too long this will not be a large
    // enough buffer to get complete lines, but in this case the tail of
    // the file will not be very readable and we probably don't want to
    // save something large to the workflow state anyway.
    let mut buf = Vec::with_capacity(2048);
    file.read_buf(&mut buf)
        .await
        .into_diagnostic()
        .wrap_err("Failed to read file into buffer")?;

    let tail_str = String::from_utf8(buf).into_diagnostic()?;
    let mut tail_lines = tail_str
        .lines()
        .rev()
        .take(20)
        .fold(Vec::new(), |mut state, x| {
            state.push(x);
            state
        });

    tail_lines.reverse();
    let tail = tail_lines.join("\n");
    Ok(tail)
}

fn make_writer(path: Option<&Path>) -> BoxMakeWriter {
    if let Some(path) = path {
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let file = path.file_name().unwrap_or_else(|| "tierkreis.log".as_ref());
        let appender = tracing_appender::rolling::never(dir, file);
        let (non_blocking, guard): (NonBlocking, WorkerGuard) =
            tracing_appender::non_blocking(appender);
        LOG_GUARD.lock().expect("log guard poisoned").replace(guard);
        BoxMakeWriter::new(non_blocking)
    } else {
        BoxMakeWriter::new(std::io::stderr)
    }
}

fn init(config: &LoggingConfig, with_telemetry: bool) {
    LOGGING_INITIALIZED.get_or_init(|| {
        let filter = log_filter(config.log_level.as_deref());
        let writer = make_writer(config.log_file.as_deref());

        if with_telemetry && let Some(otlp) = config.otel_endpoint.as_deref() {
            let resource = service_resource(config);
            with_format_layer!(&config.log_format, writer, |fmt_layer| {
                let tracing = config
                    .otel_traces
                    .then(|| init_tracing_layer(otlp, &resource).expect("Failed to init tracer."));
                let metrics = config
                    .otel_metrics
                    .then(|| init_metrics_layer(otlp, &resource).expect("Failed to init metrics."));
                let subscriber = tracing_subscriber::registry()
                    .with(filter)
                    .with(fmt_layer)
                    .with(tracing)
                    .with(metrics);
                if let Err(err) = tracing::subscriber::set_global_default(subscriber) {
                    println!("Setting default subscriber failed: {err:?}");
                }
            });
            return;
        }

        with_format_layer!(&config.log_format, writer, |fmt_layer| {
            let subscriber = tracing_subscriber::registry().with(filter).with(fmt_layer);
            if let Err(err) = tracing::subscriber::set_global_default(subscriber) {
                println!("Setting default subscriber failed: {err:?}");
            }
        });
    });
}

/// Initialize logging without OpenTelemetry.
pub fn init_logging(logging_config: Option<&LoggingConfig>) {
    match logging_config {
        Some(config) => init(config, false),
        None => init(&LoggingConfig::default(), false),
    }
}

/// Initialize the runtime subscriber with logging and OpenTelemetry.
pub fn init_logging_and_tracing(logging_config: Option<&LoggingConfig>) {
    match logging_config {
        Some(config) => init(config, true),
        None => init(&LoggingConfig::default(), true),
    }
}

fn normalize_otel_env_key(key: &str) -> String {
    key.to_uppercase().replace('-', "_")
}

/// A carrier for injecting OpenTelemetry context into environment variables hash map.
pub struct EnvironmentCarrier<'a>(pub &'a mut HashMap<String, String>);

impl opentelemetry::propagation::Injector for EnvironmentCarrier<'_> {
    fn set(&mut self, key: &str, value: String) {
        self.0.insert(normalize_otel_env_key(key), value);
    }
}

/// A carrier for injecting OpenTelemetry context into a `Command`'s environment.
pub struct CommandEnvCarrier<'a>(pub &'a mut Command);
impl opentelemetry::propagation::Injector for CommandEnvCarrier<'_> {
    fn set(&mut self, key: &str, value: String) {
        self.0.env(normalize_otel_env_key(key), value);
    }
}

/// Inject the OpenTelemetry trace context into the given carrier.
pub fn inject_trace_context<T>(context: &opentelemetry::Context, carrier: &mut T)
where
    T: opentelemetry::propagation::Injector,
{
    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.inject_context(context, carrier);
    });
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;
    use tokio::io::AsyncWriteExt;

    use super::*;

    #[tokio::test]
    async fn tail_file() -> miette::Result<()> {
        let dir = tempdir().into_diagnostic()?;

        let log_file_path = dir.path().join("test.log");
        let mut file = File::create(&log_file_path).await.into_diagnostic()?;

        for num in 0..1000 {
            file.write(format!("{num}\n").as_bytes())
                .await
                .into_diagnostic()?;
        }
        file.sync_all().await.into_diagnostic()?;

        let tail = read_file_tail(&log_file_path).await?;
        assert_eq!(
            tail,
            "980\n981\n982\n983\n984\n985\n986\n987\n988\n989\n990\n991\n992\n993\n994\n995\n996\n997\n998\n999"
        );

        Ok(())
    }

    #[tokio::test]
    async fn tail_file_small_file() -> miette::Result<()> {
        let dir = tempdir().into_diagnostic()?;

        let log_file_path = dir.path().join("test.log");
        let mut file = File::create(&log_file_path).await.into_diagnostic()?;

        for num in 0..5 {
            file.write(format!("{num}\n").as_bytes())
                .await
                .into_diagnostic()?;
        }
        file.sync_all().await.into_diagnostic()?;

        let tail = read_file_tail(&log_file_path).await?;
        assert_eq!(tail, "0\n1\n2\n3\n4");

        Ok(())
    }
}
