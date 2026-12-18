/*!
This module defines the [`InMemoryRuntimeState`] struct which implements [`RuntimeState`]
that can be used by the tierkreis runtime.

These implementations are intended to be used for testing and debugging as their
state is not persisted beyond the lifetime of the process.
*/
use std::{
    collections::HashMap,
    ops::{BitAndAssign, BitOrAssign, Not},
    sync::Arc,
};

use bitvec::vec::BitVec;
use chrono::Utc;
use dashmap::DashMap;
use futures::FutureExt;
use futures::future::{self, BoxFuture};
use miette::miette;
use tokio::sync::watch;
use tracing::instrument;
use uuid::Uuid;

use crate::{
    asset_storage::AssetSpec, event::WorkflowRunEvent, graph::WorkflowGraph,
    state::interface::RuntimeWatchState,
};
use crate::{
    event::{NodeEvent, RunningStateUpdate},
    location::Location,
    state::{
        WorkflowRunState,
        interface::{NodeState, RuntimeState, TaskIntent},
    },
};
use crate::{state::interface::WorkflowRunStateSummary, workflow_state_query::NodeCopyFilter};

/// [`RunAttemptState`] is the full state of a run.
#[derive(Debug, Default)]
struct RunAttemptState {
    workflow_id: Uuid,
    inputs: HashMap<Location, HashMap<String, AssetSpec>>,
    nodes: HashMap<Location, NodeState>,
    task_intents: HashMap<Location, TaskIntent>,
    metadata: HashMap<String, String>,
    started_time: Option<chrono::DateTime<Utc>>,
    queued_time: Option<chrono::DateTime<Utc>>,
    paused_time: Option<chrono::DateTime<Utc>>,
    complete_time: Option<chrono::DateTime<Utc>>,
    cancelled_time: Option<chrono::DateTime<Utc>>,
    error_time: Option<chrono::DateTime<Utc>>,
}

/// [`InMemoryRuntimeStateInner`] is a shared struct that can be accessed
/// by both [`InMemoryRuntimeState`] and [`InMemoryWorkflowRunState`] through shared
/// references.
#[derive(Debug, Default)]
struct InMemoryRuntimeStateInner {
    workflows: DashMap<Uuid, (Option<String>, WorkflowGraph)>,
    runs: DashMap<(Uuid, u32), RunAttemptState>,
}

/// [`InMemoryRuntimeState`] implements [`RuntimeState`] but with an in-memory backing
/// that will not be persisted outside of the tierkreis runtime process.
#[derive(Debug)]
pub struct InMemoryRuntimeState {
    inner: Arc<InMemoryRuntimeStateInner>,
    update_sender: watch::Sender<RuntimeWatchState>,
    update_receiver: watch::Receiver<RuntimeWatchState>,
}

impl InMemoryRuntimeState {
    /// Create a new [`InMemoryRuntimeState`] instance.
    #[must_use]
    pub fn new() -> Self {
        let (sender, receiver) = watch::channel(RuntimeWatchState::default());
        // In-memory state does not survive process restarts; nothing to restore.

        Self {
            inner: Arc::new(InMemoryRuntimeStateInner {
                workflows: DashMap::new(),
                runs: DashMap::new(),
            }),

            update_sender: sender,
            update_receiver: receiver,
        }
    }
}

impl Default for InMemoryRuntimeState {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeState for InMemoryRuntimeState {
    fn load_workflow(
        &self,
        workflow_id: Uuid,
    ) -> BoxFuture<'_, miette::Result<(Option<String>, WorkflowGraph)>> {
        async move {
            let workflow = self
                .inner
                .workflows
                .get(&workflow_id)
                .ok_or_else(|| miette!("Workflow not found with workflow id: {workflow_id}"))?;
            Ok(workflow.clone())
        }
        .boxed()
    }

    fn save_workflow(
        &self,
        name: Option<String>,
        workflow_graph: WorkflowGraph,
    ) -> BoxFuture<'_, miette::Result<Uuid>> {
        let workflow_id = Uuid::now_v7();
        self.inner
            .workflows
            .insert(workflow_id, (name, workflow_graph));
        future::ok(workflow_id).boxed()
    }

    fn list_workflows(&self) -> BoxFuture<'_, miette::Result<Vec<(Uuid, Option<String>)>>> {
        future::ok(
            self.inner
                .workflows
                .iter()
                .map(|workflow| (*workflow.key(), workflow.value().0.clone()))
                .collect(),
        )
        .boxed()
    }

    fn new_workflow_run_state_with_metadata(
        &self,
        workflow_id: Uuid,
        inputs: HashMap<String, AssetSpec>,
        metadata: HashMap<String, String>,
    ) -> BoxFuture<'_, miette::Result<Arc<dyn WorkflowRunState>>> {
        let run_id = Uuid::now_v7();
        let attempt = 0;

        let mut entry = self.inner.runs.entry((run_id, attempt)).or_default();
        entry.workflow_id = workflow_id;
        entry.inputs = HashMap::new();
        entry.inputs.insert(Location::root(), inputs);
        entry.metadata = metadata;
        entry.started_time = Some(chrono::Utc::now());

        self.update_sender.send_modify(|active_runs| {
            active_runs.active_runs.insert((run_id, attempt));
        });

        let state = InMemoryWorkflowRunState {
            global_state: Arc::clone(&self.inner),
            update_sender: self.update_sender.clone(),
            workflow_id: entry.workflow_id,
            run_id,
            attempt,
        };
        let state: Arc<dyn WorkflowRunState> = Arc::new(state);
        future::ok(state).boxed()
    }

    fn load_workflow_run_state(
        &self,
        run_id: Uuid,
        attempt: u32,
    ) -> BoxFuture<'_, miette::Result<Arc<dyn WorkflowRunState>>> {
        let entry = self.inner.runs.entry((run_id, attempt)).or_default();

        let state = InMemoryWorkflowRunState {
            global_state: Arc::clone(&self.inner),
            update_sender: self.update_sender.clone(),
            workflow_id: entry.workflow_id,
            run_id,
            attempt,
        };
        let state: Arc<dyn WorkflowRunState> = Arc::new(state);
        future::ok(state).boxed()
    }

    fn listen(&self) -> watch::Receiver<RuntimeWatchState> {
        self.update_receiver.clone()
    }

    fn list_workflow_run_summaries(
        &self,
    ) -> BoxFuture<'_, miette::Result<Vec<WorkflowRunStateSummary>>> {
        async move {
            let mut summaries = Vec::new();
            for item in &self.inner.runs {
                let ((run_id, attempt), run_state) = item.pair();
                let name = self
                    .inner
                    .workflows
                    .get(&run_state.workflow_id)
                    .and_then(|item| item.value().0.clone());

                summaries.push(WorkflowRunStateSummary {
                    run_id: *run_id,
                    attempt: *attempt,
                    workflow_id: run_state.workflow_id,
                    name,
                    started_time: run_state.started_time,
                    queued_time: run_state.queued_time,
                    complete_time: run_state.complete_time,
                    cancelled_time: run_state.cancelled_time,
                    error_time: run_state.error_time,
                    paused_locations: run_state
                        .nodes
                        .iter()
                        // Collect all locations that have an paused time and no unpaused time.
                        .filter_map(|(loc, node_state)| {
                            if node_state.paused_time.is_some()
                                && node_state.unpaused_time.is_none()
                            {
                                Some(loc.clone())
                            } else {
                                None
                            }
                        })
                        .collect(),
                    errored_locations: run_state
                        .nodes
                        .iter()
                        // Collect all locations that have an error time.
                        .filter_map(|(loc, node_state)| node_state.error_time.map(|_| loc.clone()))
                        .collect(),
                });
            }

            summaries.sort_by_key(|k| k.started_time);

            Ok(summaries)
        }
        .boxed()
    }

    fn new_attempt(
        &self,
        run_id: Uuid,
    ) -> BoxFuture<'_, miette::Result<Arc<dyn WorkflowRunState>>> {
        async move {
            let mut latest: Option<(u32, Uuid, HashMap<String, AssetSpec>)> = None;
            let mut metadata = HashMap::new();
            let mut attempt = 0;
            while let Some(item) = self.inner.runs.get(&(run_id, attempt)) {
                latest = Some((
                    attempt,
                    item.workflow_id,
                    item.inputs
                        .get(&Location::root())
                        .ok_or_else(|| miette!("No inputs found for previous run"))?
                        .clone(),
                ));
                metadata = item.metadata.clone();
                attempt += 1;
            }
            let (max_attempt, workflow_id, inputs) =
                latest.ok_or_else(|| miette!("No existing run found for run_id: {run_id}"))?;
            let max_attempt_summary = self
                .load_workflow_run_state(run_id, max_attempt)
                .await?
                .summary()
                .await?;
            if max_attempt_summary.cancelled_time.is_none()
                && max_attempt_summary.error_time.is_none()
                && max_attempt_summary.complete_time.is_none()
            {
                return Err(miette!(
                    "Cannot create a new attempt for a run that is still active"
                ));
            }

            let next_attempt = max_attempt + 1;
            // TODO: same as new_workflow_run_state just with provided run_id and attempt, consolidate?
            let mut entry = self.inner.runs.entry((run_id, next_attempt)).or_default();
            entry.workflow_id = workflow_id;
            entry.inputs = HashMap::new();
            entry.inputs.insert(Location::root(), inputs);
            entry.metadata = metadata;
            entry.started_time = Some(Utc::now());

            self.update_sender.send_modify(|active_runs| {
                active_runs.active_runs.insert((run_id, next_attempt));
            });

            let state = InMemoryWorkflowRunState {
                global_state: Arc::clone(&self.inner),
                update_sender: self.update_sender.clone(),
                workflow_id,
                run_id,
                attempt: next_attempt,
            };
            let state: Arc<dyn WorkflowRunState> = Arc::new(state);
            Ok(state)
        }
        .boxed()
    }
}

/// [`InMemoryWorkflowRunState`] is an implementation of [`WorkflowRunState`] that shares storage
/// with [`InMemoryRuntimeState`].
#[derive(Debug)]
pub struct InMemoryWorkflowRunState {
    global_state: Arc<InMemoryRuntimeStateInner>,
    update_sender: watch::Sender<RuntimeWatchState>,
    workflow_id: Uuid,
    run_id: Uuid,
    attempt: u32,
}

impl InMemoryWorkflowRunState {
    /// Create a test instance of [`InMemoryWorkflowRunState`] along with a stream of events from a
    /// paired [`InMemoryRuntimeState`].
    ///
    /// # Panics
    ///
    /// Will panic if `listen` returns an error, but this should be impossible.
    #[cfg(test)]
    #[must_use]
    pub fn test(
        test_inputs: HashMap<String, AssetSpec>,
    ) -> (Self, watch::Receiver<RuntimeWatchState>) {
        let global_state = InMemoryRuntimeState::new();
        let events = global_state.listen();
        let mut inputs = HashMap::new();
        inputs.insert(Location::root(), test_inputs);

        global_state.inner.runs.insert(
            (Uuid::nil(), 0),
            RunAttemptState {
                inputs,
                ..Default::default()
            },
        );
        global_state
            .update_sender
            .send_modify(|run_attempt_updated| {
                run_attempt_updated.active_runs.insert((Uuid::nil(), 0));
            });
        (
            Self {
                global_state: Arc::clone(&global_state.inner),
                update_sender: global_state.update_sender.clone(),
                workflow_id: Uuid::nil(),
                run_id: Uuid::nil(),
                attempt: 0,
            },
            events,
        )
    }

    fn get_run_state(
        &self,
    ) -> miette::Result<dashmap::mapref::one::Ref<'_, (Uuid, u32), RunAttemptState>> {
        let Some(run_state) = self.global_state.runs.get(&(self.run_id, self.attempt)) else {
            return Err(miette!(
                "Run Attempt with id {} and attempt {} not found",
                self.run_id,
                self.attempt
            ));
        };
        Ok(run_state)
    }
}

impl WorkflowRunState for InMemoryWorkflowRunState {
    fn workflow_id(&self) -> Uuid {
        self.workflow_id
    }

    fn run_id(&self) -> Uuid {
        self.run_id
    }

    fn attempt(&self) -> u32 {
        self.attempt
    }

    fn summary(&self) -> BoxFuture<'_, miette::Result<WorkflowRunStateSummary>> {
        async move {
            let run = self
                .global_state
                .runs
                .get(&(self.run_id, self.attempt))
                .ok_or_else(|| miette!("Workflow run not found"))?;

            let name = self
                .global_state
                .workflows
                .get(&self.workflow_id)
                .and_then(|item| item.value().0.clone());

            Ok(WorkflowRunStateSummary {
                run_id: self.run_id,
                attempt: self.attempt,
                workflow_id: self.workflow_id,
                name,
                started_time: run.started_time,
                queued_time: run.queued_time,
                complete_time: run.complete_time,
                cancelled_time: run.cancelled_time,
                error_time: run.error_time,
                paused_locations: run
                    .nodes
                    .iter()
                    // Collect all locations that have an paused time and no unpaused time.
                    .filter_map(|(loc, node_state)| {
                        if node_state.paused_time.is_some() && node_state.unpaused_time.is_none() {
                            Some(loc.clone())
                        } else {
                            None
                        }
                    })
                    .collect(),
                errored_locations: run
                    .nodes
                    .iter()
                    // Collect all locations that have an error time.
                    .filter_map(|(loc, node_state)| node_state.error_time.map(|_| loc.clone()))
                    .collect(),
            })
        }
        .boxed()
    }

    fn load_inputs(&self) -> BoxFuture<'_, miette::Result<HashMap<String, AssetSpec>>> {
        async move {
            let run = self
                .global_state
                .runs
                .get(&(self.run_id, self.attempt))
                .ok_or_else(|| miette!("Workflow run not found"))?;
            Ok(run
                .inputs
                .get(&Location::root())
                .ok_or_else(|| miette!("Workflow inputs not found"))?
                .clone())
        }
        .boxed()
    }

    fn load_named_input_from_location<'a>(
        &'a self,
        location: &'a Location,
        name: &'a str,
    ) -> BoxFuture<'a, miette::Result<Option<AssetSpec>>> {
        async move {
            let run = self
                .global_state
                .runs
                .get(&(self.run_id, self.attempt))
                .ok_or_else(|| miette!("Workflow run not found"))?;
            Ok(run
                .inputs
                .get(location)
                .ok_or_else(|| miette!("Inputs not found for location: `{}`", location))?
                .get(name)
                .cloned())
        }
        .boxed()
    }

    #[instrument]
    fn write(&self, event: WorkflowRunEvent) -> BoxFuture<'_, miette::Result<()>> {
        let global_state = &self.global_state;
        let mut run_state = global_state
            .runs
            .entry((self.run_id, self.attempt))
            .or_default();

        let now = Utc::now();
        let mut send_workflow_stopped = false;

        match event {
            WorkflowRunEvent::Started {} => {
                if run_state.started_time.is_none() {
                    run_state.started_time = Some(now);
                }
            }
            WorkflowRunEvent::Queued {} => {
                if run_state.queued_time.is_none() {
                    run_state.queued_time = Some(now);
                }
            }
            WorkflowRunEvent::Paused {} => {
                if run_state.paused_time.is_none() {
                    run_state.paused_time = Some(now);
                }
                send_workflow_stopped = true;
            }
            WorkflowRunEvent::Cancelled {} => {
                if run_state.cancelled_time.is_none() {
                    run_state.cancelled_time = Some(now);
                }
                send_workflow_stopped = true;
            }
            WorkflowRunEvent::Errored {} => {
                if run_state.error_time.is_none() {
                    run_state.error_time = Some(now);
                }
                send_workflow_stopped = true;
            }
            WorkflowRunEvent::Completed {} => {
                if run_state.complete_time.is_none() {
                    run_state.complete_time = Some(now);
                }
                send_workflow_stopped = true;
            }
            WorkflowRunEvent::NodeEvents(node_events) => {
                handle_node_events(run_state, node_events);
            }
        }

        self.update_sender.send_modify(|run_attempt_updated| {
            if send_workflow_stopped {
                run_attempt_updated
                    .active_runs
                    .remove(&(self.run_id, self.attempt));
            } else {
                run_attempt_updated
                    .active_runs
                    .insert((self.run_id, self.attempt));
            }
        });
        future::ok(()).boxed()
    }

    fn commit_plan(
        &self,
        events: Vec<NodeEvent>,
        intents: Vec<TaskIntent>,
    ) -> BoxFuture<'_, miette::Result<()>> {
        async move {
            let mut run = self
                .global_state
                .runs
                .get_mut(&(self.run_id, self.attempt))
                .ok_or_else(|| miette!("Workflow run not found"))?;
            let mut seen: HashMap<&Location, &TaskIntent> = HashMap::new();
            for intent in &intents {
                intent.validate_for_attempt(self.run_id, self.attempt)?;
                if let Some(existing) = run.task_intents.get(&intent.plan.loc)
                    && (existing.executor != intent.executor || existing.plan != intent.plan)
                {
                    return Err(miette!("Conflicting task intent at {}", intent.plan.loc));
                }
                if let Some(existing) = seen.insert(&intent.plan.loc, intent)
                    && (existing.executor != intent.executor || existing.plan != intent.plan)
                {
                    return Err(miette!("Conflicting task intent at {}", intent.plan.loc));
                }
            }
            for intent in intents {
                run.task_intents
                    .entry(intent.plan.loc.clone())
                    .or_insert(intent);
            }
            handle_node_events(run, events);
            self.update_sender.send_modify(|watch| {
                watch.active_runs.insert((self.run_id, self.attempt));
            });
            Ok(())
        }
        .boxed()
    }

    fn read_task_intent<'a>(
        &'a self,
        location: &'a Location,
    ) -> BoxFuture<'a, miette::Result<Option<TaskIntent>>> {
        async move { Ok(self.get_run_state()?.task_intents.get(location).cloned()) }.boxed()
    }

    #[instrument]
    fn read<'a>(&'a self, location: &'a Location) -> BoxFuture<'a, miette::Result<NodeState>> {
        async move {
            let run_state = self.get_run_state()?;
            let state = run_state
                .value()
                .nodes
                .get(location)
                .cloned()
                .unwrap_or_default();

            Ok(state)
        }
        .boxed()
    }

    fn read_by_name<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, miette::Result<HashMap<Location, NodeState>>> {
        async move {
            let run_state = self.get_run_state()?;
            let node_states = run_state
                .value()
                .nodes
                .iter()
                .filter(|(_, node_state)| node_state.name.as_deref() == Some(name))
                .map(|(loc, node_state)| (loc.clone(), node_state.clone()))
                .collect();

            Ok(node_states)
        }
        .boxed()
    }

    fn read_many<'a>(
        &'a self,
        locations: &'a mut (dyn Iterator<Item = Location> + Send),
    ) -> BoxFuture<'a, miette::Result<HashMap<Location, NodeState>>> {
        async move {
            let run_state = self.get_run_state()?;
            let states = locations.map(move |location| {
                let node_state = run_state
                    .value()
                    .nodes
                    .get(&location)
                    .cloned()
                    .unwrap_or_default();
                Ok((location, node_state))
            });

            states.collect()
        }
        .boxed()
    }

    fn add_metadata(&self, metadata: HashMap<String, String>) -> BoxFuture<'_, miette::Result<()>> {
        let entry = self.global_state.runs.entry((self.run_id, self.attempt));
        entry.or_default().metadata.extend(metadata);
        future::ok(()).boxed()
    }

    fn read_metadata(&self) -> BoxFuture<'_, miette::Result<HashMap<String, String>>> {
        let entry = self.global_state.runs.entry((self.run_id, self.attempt));
        let metadata = entry.or_default().value().metadata.clone();
        future::ok(metadata).boxed()
    }

    fn unpause<'a>(&'a self, locations: &'a [Location]) -> BoxFuture<'a, miette::Result<()>> {
        let global_state = &self.global_state;
        let mut run_state = global_state
            .runs
            .entry((self.run_id, self.attempt))
            .or_default();

        let now = Utc::now();

        for location in locations {
            let node_state = run_state.nodes.entry(location.clone()).or_default();
            node_state.unpaused_time = Some(now);
        }

        if !locations.is_empty() {
            self.update_sender.send_modify(|run_attempt_updated| {
                run_attempt_updated
                    .active_runs
                    .insert((self.run_id, self.attempt));
            });
        }

        future::ok(()).boxed()
    }

    fn copy_node_states_from<'a>(
        &'a self,
        source: &'a dyn WorkflowRunState,
        node_copy_filter: &'a NodeCopyFilter,
    ) -> BoxFuture<'a, miette::Result<()>> {
        async move {
            // This assumes that the source runtime state shares the same global state.
            let (nodes, inputs) = {
                let source_run = self
                    .global_state
                    .runs
                    .get(&(source.run_id(), source.attempt()))
                    .ok_or_else(|| miette!("Source run attempt not found"))?;
                let nodes = source_run
                    .nodes
                    .iter()
                    .filter(|(loc, _)| {
                        !node_copy_filter.clear_roots.contains(loc)
                            && !loc
                                .node_ancestors()
                                .any(|ancestor| node_copy_filter.clear_roots.contains(&ancestor))
                    })
                    .map(|(loc, state)| {
                        let mut state = state.clone();
                        if node_copy_filter.truncate_exact.contains(loc) {
                            state.scheduled_time = None;
                            state.queued_time = None;
                            state.running_time = None;
                            state.complete_time = None;
                            state.cancelled_time = None;
                            state.error_time = None;

                            state.outputs = None;
                            state.error = None;
                            state.error_detail = None;
                            state.handle = None;
                            state.stdout_log_path = None;
                            state.stderr_log_path = None;
                        }
                        if let Some(index) = node_copy_filter.reset_loop_index.get(loc) {
                            state.loop_index = Some(*index);
                        }
                        if let Some(bit_mask) = node_copy_filter.reset_map_elems.get(loc)
                            && let Some(map_completed) = state.map_completed.as_mut()
                        {
                            let mut bit_mask = bit_mask.clone();
                            bit_mask.resize(map_completed.len(), false);
                            map_completed.bitand_assign(bit_mask.not());
                        }

                        (loc.clone(), state)
                    })
                    .collect::<Vec<_>>();

                let inputs = source_run
                    .inputs
                    .iter()
                    .filter(|(loc, _)| {
                        !node_copy_filter.clear_roots.contains(loc)
                            && !loc
                                .node_ancestors()
                                .any(|ancestor| node_copy_filter.clear_roots.contains(&ancestor))
                    })
                    .map(|(loc, inputs)| (loc.clone(), inputs.clone()))
                    .collect::<Vec<_>>();

                (nodes, inputs)
            };

            let mut target_run = self
                .global_state
                .runs
                .entry((self.run_id, self.attempt))
                .or_default();

            target_run.nodes.extend(nodes);
            target_run.inputs.extend(inputs);

            Ok(())
        }
        .boxed()
    }
}

// Difficult to reduce the number of lines here without introducing functions that
// would cause unnecessary overhead.
#[allow(clippy::too_many_lines)]
fn handle_node_events(
    mut run_state: dashmap::mapref::one::RefMut<'_, (Uuid, u32), RunAttemptState>,
    node_events: Vec<NodeEvent>,
) {
    let now = Utc::now();
    for node_event in node_events {
        let node_state = run_state.nodes.entry(node_event.loc.clone()).or_default();
        if node_event.name.is_some() {
            node_state.name.clone_from(&node_event.name);
        }
        match node_event.status {
            crate::event::NodeStatus::Scheduled {
                ref execution_context,
            } => {
                if node_state.scheduled_time.is_none() {
                    node_state.scheduled_time = Some(now);
                }
                if execution_context.is_some() {
                    node_state.execution_context.clone_from(execution_context);
                }
            }
            crate::event::NodeStatus::Queued { handle } => {
                node_state.handle = handle;
                if node_state.queued_time.is_none() {
                    node_state.queued_time = Some(now);
                }
            }
            crate::event::NodeStatus::Paused {} => {
                if node_state.paused_time.is_none() {
                    node_state.paused_time = Some(now);
                }
            }
            crate::event::NodeStatus::Running {
                state_update: None, ..
            } => {
                if node_state.running_time.is_none() {
                    node_state.running_time = Some(now);
                }
            }
            crate::event::NodeStatus::Running {
                state_update:
                    Some(RunningStateUpdate::TaskStarted {
                        stdout_log_path,
                        stderr_log_path,
                    }),
                ..
            } => {
                if node_state.running_time.is_none() {
                    node_state.running_time = Some(now);
                    node_state.stdout_log_path = stdout_log_path;
                    node_state.stderr_log_path = stderr_log_path;
                }
            }
            crate::event::NodeStatus::Running {
                state_update: Some(RunningStateUpdate::Switching { cond }),
                ..
            } => {
                if node_state.running_time.is_none() {
                    node_state.running_time = Some(now);
                    node_state.cond = Some(cond);
                }
            }
            crate::event::NodeStatus::Running {
                state_update: Some(RunningStateUpdate::Evalling { inputs }),
                ..
            } => {
                if node_state.running_time.is_none() {
                    node_state.running_time = Some(now);
                    run_state.inputs.insert(node_event.loc, inputs);
                }
            }
            crate::event::NodeStatus::Running {
                state_update: Some(RunningStateUpdate::Looping { index, inputs }),
                ..
            } => {
                if node_state.running_time.is_none() {
                    node_state.running_time = Some(now);
                }
                if node_state.loop_index != Some(index) {
                    node_state.loop_index = Some(index);
                    let loop_loc = node_event.loc.with_loop_index(index);
                    run_state.inputs.insert(loop_loc, inputs);
                }
            }
            crate::event::NodeStatus::Running {
                state_update: Some(RunningStateUpdate::MapStarted { input_sets }),
                ..
            } => {
                if node_state.running_time.is_none() {
                    node_state.running_time = Some(now);
                    node_state.map_completed = Some(BitVec::repeat(false, input_sets.len()));
                    for (index, inputs) in input_sets.into_iter().enumerate() {
                        let map_loc = node_event.loc.with_map_index(index);
                        run_state.inputs.insert(map_loc, inputs);
                    }
                }
            }
            crate::event::NodeStatus::Running {
                state_update: Some(RunningStateUpdate::MapElemComplete { bits }),
                ..
            } => {
                if let Some(map_completed) = node_state.map_completed.as_mut() {
                    map_completed.bitor_assign(&bits);
                }
            }
            crate::event::NodeStatus::Complete { outputs } => {
                if node_state.complete_time.is_none() {
                    node_state.complete_time = Some(now);
                    node_state.outputs = Some(outputs);
                }
            }
            crate::event::NodeStatus::Cancelled => {
                if node_state.cancelled_time.is_none() {
                    node_state.cancelled_time = Some(now);
                }
            }
            crate::event::NodeStatus::Error { error, detail } => {
                if node_state.error_time.is_none() {
                    node_state.error_time = Some(now);
                    node_state.error = Some(error);
                    node_state.error_detail = detail;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use crate::{
        asset_storage::{AssetKey, AssetKind},
        event::NodeStatus,
    };

    use super::*;

    /// Test that reading a location returns the default value.
    #[tokio::test]
    async fn read_location_returns_default() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let run_id = Uuid::now_v7();
        let attempt = 0;
        let workflow_run_state = runtime_state
            .load_workflow_run_state(run_id, attempt)
            .await?;

        let node_state = workflow_run_state.read(&Location::root()).await?;

        assert_eq!(node_state, NodeState::default());

        Ok(())
    }

    /// Test that we can write and listen for updates.
    #[tokio::test]
    async fn write_and_listen_for_updates() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let mut recv = runtime_state.listen();

        let run_id = Uuid::now_v7();
        let attempt = 0;
        let workflow_run_state = runtime_state
            .load_workflow_run_state(run_id, attempt)
            .await?;

        workflow_run_state
            .write(WorkflowRunEvent::NodeEvents(vec![NodeEvent {
                loc: Location::root(),
                status: NodeStatus::Scheduled {
                    execution_context: None,
                },
                name: None,
            }]))
            .await?;

        let updated = recv.borrow_and_update();
        let expected_runs = HashSet::from_iter([(run_id, attempt)]);
        assert_eq!(
            *updated,
            RuntimeWatchState {
                active_runs: expected_runs,
            }
        );

        Ok(())
    }

    /// Test that we can read and write workflow run state.
    #[tokio::test]
    async fn write_and_read() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let run_id = Uuid::now_v7();
        let attempt = 0;
        let workflow_run_state = runtime_state
            .load_workflow_run_state(run_id, attempt)
            .await?;

        workflow_run_state
            .write(WorkflowRunEvent::NodeEvents(vec![NodeEvent {
                loc: Location::root(),
                status: NodeStatus::Scheduled {
                    execution_context: None,
                },
                name: None,
            }]))
            .await?;

        let node_state = workflow_run_state.read(&Location::root()).await?;

        assert!(node_state.scheduled_time.is_some());

        Ok(())
    }

    /// Test that we can read and write workflow run state.
    #[tokio::test(flavor = "multi_thread")]
    async fn copy_node_states() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let workflow_id = runtime_state
            .save_workflow(None, WorkflowGraph::new([]))
            .await?;
        let workflow_run_state1 = runtime_state
            .new_workflow_run_state(workflow_id, HashMap::new())
            .await?;

        let mut outputs = HashMap::new();
        outputs.insert(
            "foo".to_string(),
            AssetSpec {
                kind: AssetKind::Memory,
                storage_name: "my_cool_storage".to_string(),
                asset_key: AssetKey::new(),
            },
        );
        workflow_run_state1
            .write(WorkflowRunEvent::NodeEvents(vec![
                NodeEvent {
                    loc: Location::new("N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1.N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1")?,
                    status: NodeStatus::Complete { outputs },
                    name: None,
                },
            ]))
            .await?;
        workflow_run_state1
            .write(WorkflowRunEvent::Completed {})
            .await?;

        let workflow_run_state2 = runtime_state
            .new_attempt(workflow_run_state1.run_id())
            .await?;
        workflow_run_state2
            .copy_node_states_from(&*workflow_run_state1, &NodeCopyFilter::default())
            .await?;

        let node_state = workflow_run_state1.read(&Location::new("N1")?).await?;

        assert!(node_state.outputs.is_some());

        let node_state = workflow_run_state1.read(&Location::new("N1.N0")?).await?;

        assert!(node_state.outputs.is_some());

        Ok(())
    }

    /// Test that we can read and write workflow run state.
    #[tokio::test(flavor = "multi_thread")]
    async fn copy_node_states_invalidated() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let workflow_id = runtime_state
            .save_workflow(None, WorkflowGraph::new([]))
            .await?;
        let workflow_run_state1 = runtime_state
            .new_workflow_run_state(workflow_id, HashMap::new())
            .await?;

        let mut outputs = HashMap::new();
        outputs.insert(
            "foo".to_string(),
            AssetSpec {
                kind: AssetKind::Memory,
                storage_name: "my_cool_storage".to_string(),
                asset_key: AssetKey::new(),
            },
        );
        workflow_run_state1
            .write(WorkflowRunEvent::NodeEvents(vec![
                NodeEvent {
                    loc: Location::new("N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1.N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1")?,
                    status: NodeStatus::Complete { outputs },
                    name: None,
                },
            ]))
            .await?;
        workflow_run_state1
            .write(WorkflowRunEvent::Completed {})
            .await?;

        let workflow_run_state2 = runtime_state
            .new_attempt(workflow_run_state1.run_id())
            .await?;
        let mut invalidated_locations = NodeCopyFilter::default();
        invalidated_locations
            .clear_roots
            .insert(Location::new("N1")?);
        workflow_run_state2
            .copy_node_states_from(&*workflow_run_state1, &invalidated_locations)
            .await?;

        let node_state = workflow_run_state2.read(&Location::new("N0")?).await?;

        assert!(node_state.outputs.is_some());

        let node_state = workflow_run_state2.read(&Location::new("N1")?).await?;

        assert!(node_state.outputs.is_none());

        let node_state = workflow_run_state2.read(&Location::new("N1.N0")?).await?;

        assert!(node_state.outputs.is_none());

        Ok(())
    }

    /// Test that we can read and write workflow run state.
    #[tokio::test(flavor = "multi_thread")]
    async fn copy_node_states_truncate() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let workflow_id = runtime_state
            .save_workflow(None, WorkflowGraph::new([]))
            .await?;
        let workflow_run_state1 = runtime_state
            .new_workflow_run_state(workflow_id, HashMap::new())
            .await?;

        let mut outputs = HashMap::new();
        outputs.insert(
            "foo".to_string(),
            AssetSpec {
                kind: AssetKind::Memory,
                storage_name: "my_cool_storage".to_string(),
                asset_key: AssetKey::new(),
            },
        );
        workflow_run_state1
            .write(WorkflowRunEvent::NodeEvents(vec![
                NodeEvent {
                    loc: Location::new("N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1.N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1")?,
                    status: NodeStatus::Complete { outputs },
                    name: None,
                },
            ]))
            .await?;
        workflow_run_state1
            .write(WorkflowRunEvent::Completed {})
            .await?;

        let node_state = workflow_run_state1.read(&Location::new("N1")?).await?;

        assert!(node_state.complete_time.is_some());

        let workflow_run_state2 = runtime_state
            .new_attempt(workflow_run_state1.run_id())
            .await?;
        let mut invalidated_locations = NodeCopyFilter::default();

        // Truncate an eval node
        invalidated_locations
            .truncate_exact
            .insert(Location::new("N1")?);
        workflow_run_state2
            .copy_node_states_from(&*workflow_run_state1, &invalidated_locations)
            .await?;

        let node_state = workflow_run_state2.read(&Location::new("N1")?).await?;

        assert!(node_state.complete_time.is_none());

        Ok(())
    }

    /// Test that we can copy inputs to an eval node.
    #[tokio::test(flavor = "multi_thread")]
    async fn copy_node_states_copy_inputs() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let workflow_id = runtime_state
            .save_workflow(None, WorkflowGraph::new([]))
            .await?;
        let workflow_run_state1 = runtime_state
            .new_workflow_run_state(workflow_id, HashMap::new())
            .await?;

        let mut outputs = HashMap::new();
        outputs.insert(
            "foo".to_string(),
            AssetSpec {
                kind: AssetKind::Memory,
                storage_name: "my_cool_storage".to_string(),
                asset_key: AssetKey::new(),
            },
        );
        workflow_run_state1
            .write(WorkflowRunEvent::NodeEvents(vec![NodeEvent {
                loc: Location::new("N1")?,
                status: NodeStatus::Running {
                    state_update: Some(RunningStateUpdate::Evalling {
                        inputs: outputs.clone(),
                    }),
                },
                name: None,
            }]))
            .await?;
        workflow_run_state1
            .write(WorkflowRunEvent::NodeEvents(vec![
                NodeEvent {
                    loc: Location::new("N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1.N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1")?,
                    status: NodeStatus::Complete { outputs },
                    name: None,
                },
            ]))
            .await?;
        workflow_run_state1
            .write(WorkflowRunEvent::Completed {})
            .await?;
        let input_res = workflow_run_state1
            .load_named_input_from_location(&Location::new("N1")?, "foo")
            .await;
        assert!(input_res.is_ok());

        let workflow_run_state2 = runtime_state
            .new_attempt(workflow_run_state1.run_id())
            .await?;
        workflow_run_state2
            .copy_node_states_from(&*workflow_run_state1, &NodeCopyFilter::default())
            .await?;

        let input_res = workflow_run_state2
            .load_named_input_from_location(&Location::new("N1")?, "foo")
            .await;
        assert!(input_res.is_ok());

        Ok(())
    }

    /// Test that we can clear inputs to an eval node.
    #[tokio::test(flavor = "multi_thread")]
    async fn copy_node_states_clear_inputs() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let workflow_id = runtime_state
            .save_workflow(None, WorkflowGraph::new([]))
            .await?;
        let workflow_run_state1 = runtime_state
            .new_workflow_run_state(workflow_id, HashMap::new())
            .await?;

        let mut outputs = HashMap::new();
        outputs.insert(
            "foo".to_string(),
            AssetSpec {
                kind: AssetKind::Memory,
                storage_name: "my_cool_storage".to_string(),
                asset_key: AssetKey::new(),
            },
        );
        workflow_run_state1
            .write(WorkflowRunEvent::NodeEvents(vec![NodeEvent {
                loc: Location::new("N1")?,
                status: NodeStatus::Running {
                    state_update: Some(RunningStateUpdate::Evalling {
                        inputs: outputs.clone(),
                    }),
                },
                name: None,
            }]))
            .await?;
        workflow_run_state1
            .write(WorkflowRunEvent::NodeEvents(vec![
                NodeEvent {
                    loc: Location::new("N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1.N0")?,
                    status: NodeStatus::Complete {
                        outputs: outputs.clone(),
                    },
                    name: None,
                },
                NodeEvent {
                    loc: Location::new("N1")?,
                    status: NodeStatus::Complete { outputs },
                    name: None,
                },
            ]))
            .await?;
        workflow_run_state1
            .write(WorkflowRunEvent::Completed {})
            .await?;
        let input_res = workflow_run_state1
            .load_named_input_from_location(&Location::new("N1")?, "foo")
            .await;
        assert!(input_res.is_ok());

        let workflow_run_state2 = runtime_state
            .new_attempt(workflow_run_state1.run_id())
            .await?;
        let mut invalidated_locations = NodeCopyFilter::default();
        invalidated_locations
            .clear_roots
            .insert(Location::new("N1")?);
        workflow_run_state2
            .copy_node_states_from(&*workflow_run_state1, &invalidated_locations)
            .await?;

        let input_res = workflow_run_state2
            .load_named_input_from_location(&Location::new("N1")?, "foo")
            .await;
        assert!(input_res.is_err());

        Ok(())
    }

    /// Test that we can read and write metadata
    #[tokio::test]
    async fn write_and_read_metadata() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let run_id = Uuid::now_v7();
        let attempt = 0;
        let workflow_run_state = runtime_state
            .load_workflow_run_state(run_id, attempt)
            .await?;

        let metadata = HashMap::from_iter([("foo".to_string(), "bar".to_string())]);
        workflow_run_state.add_metadata(metadata.clone()).await?;

        let read_metadata = workflow_run_state.read_metadata().await?;

        assert_eq!(metadata, read_metadata);

        Ok(())
    }

    /// Test that metadata we write gets merged.
    #[tokio::test]
    async fn merge_metadata() -> miette::Result<()> {
        let runtime_state = InMemoryRuntimeState::new();

        let run_id = Uuid::now_v7();
        let attempt = 0;
        let workflow_run_state = runtime_state
            .load_workflow_run_state(run_id, attempt)
            .await?;

        let mut metadata1 = HashMap::from_iter([("foo".to_string(), "bar".to_string())]);
        workflow_run_state.add_metadata(metadata1.clone()).await?;

        let metadata2 = HashMap::from_iter([("baz".to_string(), "boo".to_string())]);
        workflow_run_state.add_metadata(metadata2.clone()).await?;

        let read_metadata = workflow_run_state.read_metadata().await?;

        metadata1.extend(metadata2.into_iter());
        assert_eq!(metadata1, read_metadata);

        Ok(())
    }
}
