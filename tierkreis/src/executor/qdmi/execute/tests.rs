use serde_json::{Value, json};
use tokio::time::timeout;

use crate::{
    asset_storage::{load_asset_from_spec, test_storage_registry},
    event::{NodeStatus, WorkflowRunEvent},
};

use super::*;

async fn executor(storage: &AssetStorageRegistry) -> miette::Result<QdmiExecutor> {
    QdmiExecutor::try_new(
        &QdmiExecutorConfig {
            device_id: "tierkreis.test".to_owned(),
            poll_interval_secs: 1,
            token_env: Some("TKR_QDMI_TEST_TOKEN".to_owned()),
        },
        storage,
        "memory",
    )
    .await
}

async fn fixture(payload: Value) -> (AssetStorageRegistry, TaskPlan, tempfile::TempDir) {
    let (storage, mut inputs, dir) =
        test_storage_registry([json!({ "payload": payload })], []).await;
    let plan = TaskPlan {
        workflow_run_id: Uuid::new_v4(),
        worker_name: WORKER_NAME.to_owned(),
        task_name: TASK_NAME.to_owned(),
        inputs: inputs.pop().unwrap(),
        outputs: [RESULT_OUTPUT.to_owned()].into(),
        ..TaskPlan::default()
    };
    (storage, plan, dir)
}

async fn status(events: &mut BoxStream<'static, RuntimeEvent>) -> NodeStatus {
    let event = timeout(Duration::from_secs(10), events.next())
        .await
        .expect("Timed out waiting for QDMI event")
        .expect("QDMI event stream closed");
    let RuntimeEvent::WorkflowRun {
        event: WorkflowRunEvent::NodeEvents(mut nodes),
        ..
    } = event
    else {
        panic!("Expected a QDMI node event");
    };
    assert_eq!(nodes.len(), 1);
    nodes.pop().unwrap().status
}

async fn queued_handle(events: &mut BoxStream<'static, RuntimeEvent>) -> String {
    let NodeStatus::Queued {
        handle: Some(handle),
    } = status(events).await
    else {
        panic!("Expected queued event with a job handle");
    };
    handle
}

#[rstest::rstest]
#[case(json!({"format": "qasm2", "program": "OPENQASM 2.0;", "shots": 0}))]
#[case(json!({"format": "qasm2", "program": "a\0b", "shots": 17}))]
#[case(json!({"format": "qpy", "program": "*", "shots": 17}))]
#[case(json!({"format": "qpy", "program": "", "shots": 17}))]
fn rejects_invalid_payloads(#[case] payload: Value) {
    let decoded = serde_json::from_value::<QdmiPayload>(payload)
        .into_diagnostic()
        .and_then(QdmiPayload::decode_program);
    assert!(decoded.is_err());
}

#[tokio::test]
#[ignore = "requires the deterministic QDMI device from just qdmi-test"]
async fn binary_job_runs_once_and_recovers_into_overridden_storage() -> miette::Result<()> {
    let (storage, mut plan, _dir) = fixture(json!({
        "format": "qpy", "program": "UQBZ", "shots": 17
    }))
    .await;
    let first = executor(&storage).await?;
    let mut events = first.listen()?;
    first.execute(vec![plan.clone()]).await?;
    let handle = queued_handle(&mut events).await;
    assert!(matches!(
        status(&mut events).await,
        NodeStatus::Running { .. }
    ));
    assert!(matches!(
        status(&mut events).await,
        NodeStatus::Complete { .. }
    ));

    let restored = executor(&storage).await?;
    drop(first);
    let mut events = restored.listen()?;
    plan.task_handle = Some(handle.clone());
    plan.inputs.get_mut(PAYLOAD_INPUT).unwrap().storage_name = "absent".to_owned();
    plan.output_storage_name = Some("file".to_owned());
    restored.execute(vec![plan]).await?;
    assert_eq!(queued_handle(&mut events).await, handle);
    let NodeStatus::Complete { outputs } = status(&mut events).await else {
        panic!("Expected the recovered QDMI job to finish");
    };
    let result = &outputs[RESULT_OUTPUT];
    assert_eq!(result.storage_name, "file");
    let data = load_asset_from_spec(&storage, result).await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&data).into_diagnostic()?,
        json!({ "00": 17 })
    );
    Ok(())
}

#[rstest::rstest]
#[case(true)]
#[case(false)]
#[tokio::test]
#[ignore = "requires the deterministic QDMI device from just qdmi-test"]
async fn cancels_before_dispatch_or_while_running(
    #[case] before_dispatch: bool,
) -> miette::Result<()> {
    let (storage, mut plan, _dir) = fixture(json!({
        "format": "qasm2", "program": "hold", "shots": 17
    }))
    .await;
    let executor = executor(&storage).await?;
    let mut events = executor.listen()?;
    let (run, attempt, loc) = (plan.workflow_run_id, plan.attempt, plan.loc.clone());
    if before_dispatch {
        executor.cancel(run, attempt, vec![loc]).await?;
        plan.inputs.get_mut(PAYLOAD_INPUT).unwrap().storage_name = "absent".to_owned();
        executor.execute(vec![plan]).await?;
    } else {
        executor.execute(vec![plan]).await?;
        queued_handle(&mut events).await;
        assert!(matches!(
            status(&mut events).await,
            NodeStatus::Running { .. }
        ));
        executor.cancel(run, attempt, vec![loc]).await?;
    }
    assert!(matches!(status(&mut events).await, NodeStatus::Cancelled));
    Ok(())
}

#[rstest::rstest]
#[case::invalid_payload(None, "Failed to decode QDMI payload")]
#[case::wrong_device(Some("example"), "Cannot recover QDMI job for device")]
#[case::unknown_job(Some("tierkreis.test"), "Failed to recover QDMI job")]
#[tokio::test]
#[ignore = "requires the deterministic QDMI device from just qdmi-test"]
async fn fails_before_queuing(
    #[case] device: Option<&str>,
    #[case] message: &str,
) -> miette::Result<()> {
    let (storage, mut plan, _dir) = fixture(json!({
        "format": "qasm2", "program": "OPENQASM 2.0;", "shots": 0
    }))
    .await;
    plan.task_handle =
        device.map(|device| json!({"device_id": device, "job_id": "missing"}).to_string());
    let executor = executor(&storage).await?;
    let mut events = executor.listen()?;
    executor.execute(vec![plan]).await?;
    let NodeStatus::Error { error, .. } = status(&mut events).await else {
        panic!("Expected a QDMI error event");
    };
    assert!(error.contains(message), "{error}");
    Ok(())
}

#[rstest::rstest]
#[case::provider_failure(true, "failed")]
#[case::storage_failure(false, "Cannot save file")]
#[tokio::test]
#[ignore = "requires the deterministic QDMI device from just qdmi-test"]
async fn fails_after_queuing(
    #[case] provider_fails: bool,
    #[case] message: &str,
) -> miette::Result<()> {
    let program = if provider_fails {
        "fail"
    } else {
        "OPENQASM 2.0;"
    };
    let (storage, mut plan, dir) = fixture(json!({
        "format": "qasm2", "program": program, "shots": 17
    }))
    .await;
    plan.output_storage_name = Some("file".to_owned());
    let executor = executor(&storage).await?;
    let mut events = executor.listen()?;
    executor.execute(vec![plan]).await?;
    queued_handle(&mut events).await;
    if !provider_fails {
        dir.close().into_diagnostic()?;
        assert!(matches!(
            status(&mut events).await,
            NodeStatus::Running { .. }
        ));
    }
    let NodeStatus::Error {
        detail: Some(detail),
        ..
    } = status(&mut events).await
    else {
        panic!("Expected a QDMI error event");
    };
    assert!(detail.contains(message), "{detail}");
    Ok(())
}
