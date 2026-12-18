/*!
This module defines the [Orchestrator] struct that combines multiple [Executor][crate::executor::Executor]
and [`AssetStorage`][crate::asset_storage::AssetStorage] implementations to drive Workflow execution and return a stream
of [Event]s with updates about each node in the Workflow.
*/
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    iter,
    sync::{Arc, Mutex},
};

use bitvec::vec::BitVec;
use futures::{
    FutureExt, Stream, StreamExt, TryFutureExt,
    channel::mpsc,
    future,
    stream::{self, BoxStream, LocalBoxStream, select_all},
};
use miette::{Context, Diagnostic, IntoDiagnostic, miette};
use portgraph::{NodeIndex, PortIndex};
use tokio::sync::RwLock;
use tracing::{debug, instrument};
use uuid::Uuid;

use crate::{
    asset_storage::{
        AssetStorageRegistry, fold_assets, interface::AssetSpec, load_asset, save_asset,
        unfold_asset,
    },
    event::{
        EventReceiver, EventSender, NodeEvent, NodeStatus, RunningStateUpdate, RuntimeEvent,
        send_errors, send_workflow_run_complete, send_workflow_run_errored,
        send_workflow_run_paused,
    },
    executor::{
        ExecutorRegistry,
        interface::{Executor, TaskHandle, TaskPlan},
    },
    graph::{NodeDefinition, ValuePresence, WorkflowGraph},
    location::Location,
    resource_profiles::{ResolvedContext, ResourceProfiles},
    state::{
        WorkflowRunState,
        interface::{NodeState, TaskIntent},
    },
    workflow_state_query::{collect_input, collect_inputs, load_subgraph_from_asset},
};

#[cfg(test)]
use crate::event::send_node_events;

/// `Action` describes an operation the Orchestrator should perform.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// The node location in the graph where orchestration should occur.
    pub loc: Location,
    /// The kind of action to perform.
    pub kind: ActionKind,
}

/// [`ActionKind`] is a placeholder enum for operation the [`Orchestrator`] can perform
/// when interpreting a [`WorkflowGraph`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionKind {
    /// Restore a previously persisted task decision.
    RestoreTask {
        /// The stored executor and task parameters.
        intent: Box<TaskIntent>,
    },
    /// An operation performed by a Worker.
    PerformTask {
        /// The name of the Worker to call.
        worker_name: String,
        /// The name of the Task to call.
        task_name: String,
        /// The input assets for the Task.
        inputs: HashMap<String, AssetSpec>,
        /// The names of the outputs of the Task.
        outputs: HashSet<String>,
        /// A persisted handle used to reattach to a Task that was already
        /// dispatched to an Executor before a crash/restart, if any.
        task_handle: Option<TaskHandle>,
        /// Arbitrary resource requirements used for executor selection.
        resources: Box<ResolvedContext>,
    },
    /// Mark the node as paused as breakpoint has been hit.
    SetPaused {},
    /// Mark the node as switching with a particular value.
    SetSwitching {
        /// The value to mark the node with.
        cond: bool,
    },
    /// Mark the eval node as running.
    SetRunningEval {
        /// The inputs to the `Eval` node to be persisted.
        inputs: HashMap<String, AssetSpec>,
    },
    /// Mark the node as running with a particular loop index.
    SetRunningLoop {
        /// The loop index to store in the node state.
        index: u32,
        /// The inputs to the `Loop` node to be persisted.
        inputs: HashMap<String, AssetSpec>,
        /// The name of the parent Loop node if any.
        name: Option<String>,
    },
    /// Mark the node as running with a particular map size.
    SetRunningMap {
        /// The input sets to the `Map` node to be persisted.
        input_sets: Vec<HashMap<String, AssetSpec>>,
    },
    /// Mark the node as partially complete for a particular element.
    SetMapElemComplete {
        /// The size of the map.
        size: usize,
        /// The map element to mark as complete.
        index: usize,
    },
    /// Mark the node as complete with outputs.
    SetComplete {
        /// The output values for the node.
        outputs: HashMap<String, AssetSpec>,
    },
    /// Mark the overall workflow as paused.
    WorkflowPaused {},
    /// Mark the overall workflow as errored.
    WorkflowErrored {},
    /// Mark the overall workflow as complete.
    WorkflowCompleted {},
}

type EvallingActions = (Location, HashMap<String, AssetSpec>);
type LoopingActions = (Location, u32, HashMap<String, AssetSpec>, Option<String>);
type MappingActions = (Location, Vec<HashMap<String, AssetSpec>>);
type ExecutorTaskPlans = HashMap<String, Vec<TaskPlan>>;

#[derive(Debug, Clone)]
enum SetWorkflowState {
    Paused,
    Errored,
    Completed,
}

/// `OrchestrationErrors` are specific errors that occur while running the
/// Orchestrator, each has a location that they correspond to.
#[derive(Diagnostic, Debug, thiserror::Error)]
pub enum OrchestrationError {
    /// `InputError` results from a missing input value and is not recoverable.
    #[diagnostic()]
    #[error("Input with name: `{name}` not found at location: {location}`")]
    InputError {
        /// The location where the error occurred.
        location: Location,
        /// The name of the missing input
        name: String,
    },
    /// `GraphError` is not recoverable and results from things like
    /// disconnected or mislabelled ports.
    #[diagnostic()]
    #[error("Orchestration failed for workflow at {location}, with error: {err}")]
    #[help("Check your Workflow definition")]
    GraphError {
        /// The location where the error occurred.
        location: Location,
        /// The full error report.
        err: miette::Report,
    },
    /// `SerializationError` is not recoverable and results from trying to
    /// serialize or deserialize a value from from the asset storage.
    #[diagnostic()]
    #[error("Orchestration failed during asset serialization at {location}, with error: {err}")]
    SerializationError {
        /// The location where the error occurred.
        location: Location,
        /// The full error report.
        err: miette::Report,
    },
    /// `ExecutionContextError` occurs when the Orchestrator cannot determine
    /// which context to use for a task.
    #[diagnostic()]
    #[error(
        "Orchestration failed while resolving execution context for {location}, with error: {err}"
    )]
    #[help("Check your tierkreis configuration")]
    ExecutionContextError {
        /// The location where the error occurred.
        location: Location,
        /// The full error report.
        err: miette::Report,
    },
    /// `StateStorageError` occurs when interacting with runtime state and is
    /// potentially recoverable.
    #[diagnostic()]
    #[error("Orchestration failed while accessing state storage for {location}, with error: {err}")]
    StateStorageError {
        /// The location where the error occurred.
        location: Location,
        /// The full error report.
        err: miette::Report,
    },
    /// `AssetStorageError` occurs when interacting with asset storage is
    /// potentially recoverable.
    #[diagnostic()]
    #[error("Orchestration failed while accessing asset storage for {location}, with error: {err}")]
    AssetStorageError {
        /// The location where the error occurred.
        location: Location,
        /// The full error report.
        err: miette::Report,
    },
}

impl OrchestrationError {
    fn location(&self) -> Location {
        match self {
            Self::InputError { location, .. }
            | Self::GraphError { location, .. }
            | Self::SerializationError { location, .. }
            | Self::ExecutionContextError { location, .. }
            | Self::StateStorageError { location, .. }
            | Self::AssetStorageError { location, .. } => location.clone(),
        }
    }
}

#[derive(Debug, Default)]
struct ActionPlan {
    // map executor -> tasks
    tasks: ExecutorTaskPlans,
    pause: Vec<Location>,
    switching: Vec<(Location, bool)>,
    evalling: Vec<EvallingActions>,
    looping: Vec<LoopingActions>,
    mapping: Vec<MappingActions>,
    map_elem_complete: HashMap<Location, BitVec<u8>>,
    node_complete: Vec<(Location, HashMap<String, AssetSpec>)>,
    set_workflow_state: Option<SetWorkflowState>,

    errors: Vec<OrchestrationError>,
}

impl ActionPlan {
    fn into_parts(self) -> ExecutionActions {
        let Self {
            tasks,
            pause,
            switching,
            evalling,
            looping,
            mapping,
            map_elem_complete,
            node_complete,
            set_workflow_state,
            errors,
        } = self;

        let complete = node_complete.into_iter().map(|(loc, outputs)| NodeEvent {
            loc,
            status: NodeStatus::Complete { outputs },
            name: None,
        });
        let paused = pause.into_iter().map(|loc| NodeEvent {
            loc,
            status: NodeStatus::Paused {},
            name: None,
        });
        let evalling = evalling.into_iter().map(|(loc, inputs)| NodeEvent {
            loc,
            status: NodeStatus::Running {
                state_update: Some(RunningStateUpdate::Evalling { inputs }),
            },
            name: None,
        });
        let mapping = mapping.into_iter().map(|(loc, input_sets)| NodeEvent {
            loc,
            status: NodeStatus::Running {
                state_update: Some(RunningStateUpdate::MapStarted { input_sets }),
            },
            name: None,
        });
        let map_elem_complete = map_elem_complete.into_iter().map(|(loc, bits)| NodeEvent {
            loc,
            status: NodeStatus::Running {
                state_update: Some(RunningStateUpdate::MapElemComplete { bits }),
            },
            name: None,
        });
        let looping = looping
            .into_iter()
            .map(|(loc, index, inputs, name)| NodeEvent {
                loc,
                status: NodeStatus::Running {
                    state_update: Some(RunningStateUpdate::Looping { index, inputs }),
                },
                name,
            });
        let switching = switching.into_iter().map(|(loc, cond)| NodeEvent {
            loc,
            status: NodeStatus::Running {
                state_update: Some(RunningStateUpdate::Switching { cond }),
            },
            name: None,
        });
        let scheduled = tasks
            .values()
            .flatten()
            .map(|task| NodeEvent {
                loc: task.loc.clone(),
                status: NodeStatus::Scheduled {
                    execution_context: task.execution_context.clone(),
                },
                name: None,
            })
            .collect::<Vec<_>>()
            .into_iter();
        let errored = errors.into_iter().map(|err| {
            let error = err.to_string();
            let detail = err.source().map(|source| format!("Caused by: {source}"));

            NodeEvent {
                loc: err.location(),
                status: NodeStatus::Error { error, detail },
                name: None,
            }
        });

        let node_events = complete
            .chain(paused)
            .chain(evalling)
            .chain(mapping)
            .chain(map_elem_complete)
            .chain(looping)
            .chain(switching)
            .chain(scheduled)
            .chain(errored);

        ExecutionActions {
            node_events: node_events.collect(),
            tasks,
            set_workflow_state,
        }
    }
}

/// The node events and executor tasks produced by planning.
pub struct ExecutionActions {
    node_events: Vec<NodeEvent>,
    tasks: ExecutorTaskPlans,
    set_workflow_state: Option<SetWorkflowState>,
}

impl ExecutionActions {
    /// Node-state events to persist before dispatching tasks.
    #[must_use]
    pub fn node_events(&self) -> &[NodeEvent] {
        &self.node_events
    }

    /// Durable executor decisions corresponding to the planned tasks.
    #[must_use]
    pub fn task_intents(&self) -> Vec<TaskIntent> {
        self.tasks
            .iter()
            .flat_map(|(executor, plans)| {
                plans.iter().map(|plan| {
                    let mut plan = plan.clone();
                    plan.task_handle = None;
                    TaskIntent {
                        executor: executor.clone(),
                        plan,
                    }
                })
            })
            .collect()
    }
}

/// The context state for the orchestration
#[derive(Debug)]
pub struct OrchestrationContext {
    parent_loc: Location,
    profiles: Option<Arc<ResourceProfiles>>,
    inherited_context: Option<String>,
    inherited_executor: Option<String>,
    workflow_run_state: Arc<dyn WorkflowRunState>,
    // Locations scheduled in this orchestration context.
    // This solves relying on scheduled_time == Some() after a runtime restart.
    scheduled_this_lifetime: Arc<RwLock<ScheduledSet>>,
    subworkflow_cache: Arc<RwLock<SubWorkflowCache>>,
}

impl Clone for OrchestrationContext {
    fn clone(&self) -> Self {
        Self {
            parent_loc: self.parent_loc.clone(),
            profiles: self.profiles.clone(),
            inherited_context: self.inherited_context.clone(),
            inherited_executor: self.inherited_executor.clone(),
            workflow_run_state: Arc::clone(&self.workflow_run_state),
            scheduled_this_lifetime: Arc::clone(&self.scheduled_this_lifetime),
            subworkflow_cache: Arc::clone(&self.subworkflow_cache),
        }
    }
}

impl OrchestrationContext {
    /// Construct a new [`OrchestrationContext`] at the root Location.
    pub fn new(
        workflow_run_state: &Arc<dyn WorkflowRunState>,
        profiles: Option<ResourceProfiles>,
    ) -> Self {
        Self {
            parent_loc: Location::root(),
            profiles: profiles.map(Arc::new),
            inherited_context: None,
            inherited_executor: None,
            workflow_run_state: Arc::clone(workflow_run_state),
            scheduled_this_lifetime: Arc::new(RwLock::new(HashSet::new())),
            subworkflow_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Consume this [`OrchestrationContext`] for a new one at the specified Location.
    #[must_use]
    pub fn with_location(self, location: Location) -> Self {
        Self {
            parent_loc: location,
            ..self
        }
    }

    /// Consume this [`OrchestrationContext`] for a new one with specific information
    /// for executors in this context.
    #[must_use]
    pub fn with_execution_context(
        self,
        inherited_context: Option<String>,
        inherited_executor: Option<String>,
    ) -> Self {
        Self {
            inherited_context: inherited_context.or(self.inherited_context),
            inherited_executor: inherited_executor.or(self.inherited_executor),
            ..self
        }
    }

    /// Load a [`WorkflowGraph`] from the cache by location if found, or load it from
    /// the provided [`AssetStorageRegistry`] if not.
    ///
    /// # Errors
    ///
    /// Will return Err if `allow_recursion` is false and there is no `graph` input to the node
    /// or if the subgraph fails to load from the asset storage.
    pub async fn load_subgraph(
        &self,
        workflow_graph: &Arc<WorkflowGraph>,
        node_states: &NodeStates,
        asset_storage_registry: &AssetStorageRegistry,
        parent_location: &Location,
        node_index: NodeIndex,
        allow_recursion: bool,
    ) -> Result<Arc<WorkflowGraph>, OrchestrationError> {
        let graph_loc = self.parent_loc.with_node(node_index);
        let maybe_subgraph = {
            let subgraph_cache_guard = self.subworkflow_cache.read().await;
            subgraph_cache_guard.get(&graph_loc).cloned()
        };

        if let Some(subgraph) = maybe_subgraph {
            Ok(subgraph)
        } else {
            let maybe_subgraph_asset_spec = collect_input(
                workflow_graph,
                node_states,
                &self.parent_loc,
                node_index,
                "graph",
            )
            .map_err(|err| OrchestrationError::GraphError {
                location: parent_location.with_node(node_index),
                err,
            });

            let subgraph = match maybe_subgraph_asset_spec {
                Ok(subgraph_asset_spec) => Ok(Arc::new(
                    load_subgraph_from_asset(asset_storage_registry, subgraph_asset_spec)
                        .await
                        .map_err(|err| OrchestrationError::AssetStorageError {
                            location: parent_location.with_node(node_index),
                            err,
                        })?,
                )),
                Err(_) if allow_recursion => Ok(workflow_graph.clone()),
                Err(err) => Err(err),
            }?;
            let mut subgraph_cache_guard = self.subworkflow_cache.write().await;
            subgraph_cache_guard.insert(graph_loc, subgraph.clone());
            Ok(subgraph)
        }
    }
}

type NodeStates = HashMap<Location, NodeState>;
type ScheduledSet = HashSet<Location>;
type SubWorkflowCache = HashMap<Location, Arc<WorkflowGraph>>;

/// [Orchestrator] manages the Workflow execution by dispatching [Node]s to the correct
/// [Executor][crate::executor::Executor] as well as managing a shared [`AssetStorageRegistry`]
/// for the Workflow.
pub struct Orchestrator {
    event_sender: EventSender,
    event_receiver: Mutex<Option<EventReceiver>>,

    default_executor_name: String,
    executor_registry: ExecutorRegistry,

    default_storage_name: String,
    asset_storage_registry: AssetStorageRegistry,
}

impl Orchestrator {
    /// Try to create a new [Orchestrator] with an [`AssetStorageRegistry`] and an
    /// [`ExecutorRegistry`], as well as default options for the [`AssetStorage`][crate::asset_storage::AssetStorage]
    /// and [Executor][crate::executor::Executor] to use for each registry unless specified otherwise
    /// in the Workflow definition.
    ///
    /// # Errors
    ///
    /// This function will return Err if the specified `default_storage_name` does not exist
    /// inside the [`AssetStorageRegistry`] or if the specified `default_executor_name` does
    /// not exist inside the [`ExecutorRegistry`].
    pub fn try_new(
        asset_storage_registry: &AssetStorageRegistry,
        executor_registry: &ExecutorRegistry,
        default_storage_name: &str,
        default_executor_name: &str,
    ) -> miette::Result<Self> {
        let (sender, receiver) = mpsc::channel(128);

        if !asset_storage_registry.contains_key(default_storage_name) {
            return Err(miette!("default_storage_name not in registry"));
        }

        if !executor_registry.contains_key(default_executor_name) {
            return Err(miette!("default_executor_name not in registry"));
        }

        Ok(Self {
            event_sender: sender,
            event_receiver: Mutex::new(Some(receiver)),

            default_executor_name: default_executor_name.to_string(),
            executor_registry: Arc::clone(executor_registry),
            default_storage_name: default_storage_name.to_string(),
            asset_storage_registry: Arc::clone(asset_storage_registry),
        })
    }

    /// Create a stream of [`Action`]s based on [`OrchstrationContext`] and a [`WorkflowGraph`].
    ///
    /// This function effectively flattens higher order graph execution into a stream of [`Action`]s
    /// that can then be converted into an execution plan with [`plan_actions`].
    ///
    /// # Errors
    ///
    /// Will return Err if the function fails to retrieve the state of nodes from the workflow context
    /// or if it fails to record that nodes are being scheduled.
    #[allow(clippy::too_many_lines)]
    #[instrument(skip_all, fields(run_id = %context.workflow_run_state.run_id(), attempt = context.workflow_run_state.attempt()), err)]
    pub async fn build_actions<'a>(
        &'a self,
        context: OrchestrationContext,
        workflow_graph: Arc<WorkflowGraph>,
    ) -> Result<LocalBoxStream<'a, Result<Action, OrchestrationError>>, OrchestrationError> {
        let node_states = Self::collect_node_states(&context, &workflow_graph).await?;
        let loc = context.parent_loc.with_node(workflow_graph.output_idx());

        if context.scheduled_this_lifetime.read().await.contains(&loc) {
            // Output is already scheduled, no actions to perform.
            return Ok(stream::empty().boxed());
        }

        let ready_nodes: Vec<_> = {
            let scheduled_this_lifetime = context.scheduled_this_lifetime.read().await;
            Self::find_ready_nodes(
                &context.parent_loc,
                &workflow_graph,
                &node_states,
                &scheduled_this_lifetime,
            )
            .collect()
        };
        // Abort if the workflow is deadlocked.
        if ready_nodes.is_empty() {
            if node_states
                .iter()
                .any(|(_, node_state)| node_state.error_time.is_some())
            {
                return Ok(stream::once(future::ok(Action {
                    loc: context.parent_loc,
                    kind: ActionKind::WorkflowErrored {},
                }))
                .boxed());
            }
            if node_states
                .iter()
                .any(|(_, node_state)| node_state.is_paused())
            {
                return Ok(stream::once(future::ok(Action {
                    loc: context.parent_loc,
                    kind: ActionKind::WorkflowPaused {},
                }))
                .boxed());
            }
        }
        // Mark all ready nodes as scheduled.
        // Self::mark_nodes_scheduled(&context, ready_nodes.iter()).await?;
        context
            .scheduled_this_lifetime
            .write()
            .await
            .extend(ready_nodes.iter().map(|n| context.parent_loc.with_node(*n)));

        let node_states = Arc::new(node_states);
        Ok(stream::iter(ready_nodes)
            .flat_map_unordered(
                None,
                move |n| -> LocalBoxStream<Result<Action, OrchestrationError>> {
                    let node_states = Arc::clone(&node_states);
                    let Some(definition) = workflow_graph.node_definition(n) else {
                        return stream_graph_error(
                            context.parent_loc.with_node(n),
                            miette!("Could not find node definition"),
                        );
                    };

                    if workflow_graph.has_breakpoint(n)
                        && node_states
                            .get(&context.parent_loc.with_node(n))
                            .is_none_or(|state| state.unpaused_time.is_none())
                    {
                        return Self::build_pause_action(
                            context.scheduled_this_lifetime.clone(),
                            context.parent_loc.clone(),
                            n,
                        )
                        .into_stream()
                        .boxed();
                    }

                    match definition {
                        NodeDefinition::Input { name, presence } => self
                            .build_input_action(
                                context.workflow_run_state.clone(),
                                context.parent_loc.clone(),
                                n,
                                name.clone(),
                                presence.clone(),
                            )
                            .into_stream()
                            .boxed(),
                        NodeDefinition::Const { value } => self
                            .build_const_action(context.parent_loc.clone(), n, value.clone())
                            .into_stream()
                            .boxed(),
                        NodeDefinition::Output {} => self
                            .build_output_actions(
                                workflow_graph.clone(),
                                node_states,
                                context.parent_loc.clone(),
                                n,
                            )
                            .try_flatten_stream()
                            .boxed(),
                        NodeDefinition::Task {
                            worker_name,
                            task_name,
                            context: requested_context,
                            executor: requested_executor,
                            ..
                        } => {
                            let context = context.clone().with_execution_context(
                                requested_context.clone(),
                                requested_executor.clone(),
                            );
                            let workflow_graph = workflow_graph.clone();
                            let worker_name = worker_name.clone();
                            let task_name = task_name.clone();
                            async move {
                                build_task_action(
                                    context,
                                    workflow_graph,
                                    &node_states,
                                    n,
                                    &worker_name,
                                    &task_name,
                                )
                                .await
                            }
                            .into_stream()
                            .boxed()
                        }
                        NodeDefinition::Eval {
                            context: node_context,
                            executor: node_executor,
                        } => self
                            .build_eval_actions(
                                context.clone().with_execution_context(
                                    node_context.clone(),
                                    node_executor.clone(),
                                ),
                                workflow_graph.clone(),
                                node_states,
                                n,
                            )
                            .try_flatten_stream()
                            .boxed_local(),
                        NodeDefinition::Loop {
                            context: node_context,
                            executor: node_executor,
                        } => self
                            .build_loop_actions(
                                context.clone().with_execution_context(
                                    node_context.clone(),
                                    node_executor.clone(),
                                ),
                                workflow_graph.clone(),
                                node_states,
                                n,
                                workflow_graph.node_name(n),
                            )
                            .try_flatten_stream()
                            .boxed_local(),
                        NodeDefinition::Map {
                            mapped_ports,
                            context: node_context,
                            executor: node_executor,
                        } => self
                            .build_map_actions(
                                context.clone().with_execution_context(
                                    node_context.clone(),
                                    node_executor.clone(),
                                ),
                                workflow_graph.clone(),
                                node_states,
                                mapped_ports.clone(),
                                n,
                            )
                            .try_flatten_stream()
                            .boxed_local(),
                        // Eager and Lazy If else are controlled by the ready node checks
                        NodeDefinition::IfElse {} => self
                            .build_if_else_action(
                                workflow_graph.clone(),
                                node_states,
                                context.parent_loc.clone(),
                                n,
                            )
                            .into_stream()
                            .boxed(),
                        NodeDefinition::EagerIfElse {} => self
                            .build_eager_if_else_action(
                                workflow_graph.clone(),
                                node_states,
                                context.parent_loc.clone(),
                                n,
                            )
                            .into_stream()
                            .boxed(),
                    }
                },
            )
            .boxed_local())
    }

    async fn collect_node_states(
        context: &OrchestrationContext,
        workflow_graph: &Arc<WorkflowGraph>,
    ) -> Result<NodeStates, OrchestrationError> {
        context
            .workflow_run_state
            .read_many(
                &mut workflow_graph
                    .node_ids()
                    .map(|n| context.parent_loc.with_node(n)),
            )
            .await
            .map_err(|err| OrchestrationError::StateStorageError {
                location: context.parent_loc.clone(),
                err,
            })
    }

    /// Find nodes which are ready for execution, mark them as scheduled then return them.
    fn find_ready_nodes<'a>(
        parent_location: &'a Location,
        workflow_graph: &'a WorkflowGraph,
        node_states: &'a NodeStates,
        scheduled_this_lifetime: &'a HashSet<Location>,
    ) -> impl Iterator<Item = NodeIndex> + 'a {
        // Find nodes that are ready for scheduling.
        workflow_graph
            // Traverse the graph to find nodes that are yet to run, starting
            // from the output node.
            .postorder_filtered_from_output_node(
                // Returns true if a node should be traversed.
                move |n| {
                    let definition = workflow_graph
                        .node_definition(n)
                        .expect("Node definition not found");

                    // A node scheduled in a previous process will be rescheduled.
                    // The executor deals with reattaching.
                    let scheduled_this_lifetime =
                        scheduled_this_lifetime.contains(&parent_location.with_node(n));
                    let always_run = matches!(
                        definition,
                        NodeDefinition::Task { .. }
                            | NodeDefinition::Input { .. }
                            | NodeDefinition::Const { .. }
                            | NodeDefinition::Output {}
                    );

                    let outputs_missing = node_states
                        .get(&parent_location.with_node(n))
                        .is_none_or(|state| state.outputs.is_none());
                    let not_paused = node_states
                        .get(&parent_location.with_node(n))
                        .is_none_or(|state| !state.is_paused());
                    outputs_missing && not_paused && !(always_run && scheduled_this_lifetime)
                },
                // Returns true if a port should be traversed.
                |n, p| {
                    let definition = workflow_graph
                        .node_definition(n)
                        .expect("Node definition not found");
                    if matches!(definition, NodeDefinition::IfElse {}) {
                        let cond = node_states
                            .get(&parent_location.with_node(n))
                            .and_then(|state| state.cond);
                        should_traverse_if_else_port(workflow_graph, cond, p)
                    } else {
                        true
                    }
                },
            )
            // Of the nodes that have not yet run, find the nodes that can run.
            // (Because their inputs are ready or otherwise.)
            .filter(|n| {
                let definition = workflow_graph
                    .node_definition(*n)
                    .expect("Node definition not found");
                if matches!(definition, NodeDefinition::IfElse {}) {
                    Self::if_else_ready(workflow_graph, node_states, parent_location, *n)
                        .expect("Failed to check IfElse readiness")
                } else {
                    workflow_graph.all_inputs(*n, |incoming| {
                        node_states
                            .get(&parent_location.with_node(incoming))
                            .is_some_and(|state| state.outputs.is_some())
                    })
                }
            })
    }

    // Returns true if an `IfElse` node is runnable.
    fn if_else_ready(
        workflow_graph: &WorkflowGraph,
        node_states: &NodeStates,
        parent_location: &Location,
        n: NodeIndex,
    ) -> miette::Result<bool> {
        let cond = node_states
            .get(&parent_location.with_node(n))
            .and_then(|state| state.cond);
        match cond {
            None => Self::port_has_input(workflow_graph, node_states, parent_location, n, "pred")
                .wrap_err("No `pred` port on `IfElse` node"),
            Some(true) => {
                Self::port_has_input(workflow_graph, node_states, parent_location, n, "if_true")
                    .wrap_err("No `if_true` port on `IfElse` node")
            }
            Some(false) => {
                Self::port_has_input(workflow_graph, node_states, parent_location, n, "if_false")
                    .wrap_err("No `if_false` port on `IfElse` node")
            }
        }
    }

    // Returns true if a port on a node's input is available.
    fn port_has_input(
        workflow_graph: &WorkflowGraph,
        node_states: &NodeStates,
        parent_location: &Location,
        n: NodeIndex,
        port_name: &str,
    ) -> miette::Result<bool> {
        let (connected_node, _) = workflow_graph.connected_input_by_port_name(n, port_name)?;

        Ok(node_states
            .get(&parent_location.with_node(connected_node))
            .is_some_and(|state| state.outputs.is_some()))
    }

    #[instrument(
        skip_all,
        fields(location = %parent_location.with_node(n)),
        err,
    )]
    async fn build_if_else_action(
        &self,
        workflow_graph: Arc<WorkflowGraph>,
        node_states: Arc<NodeStates>,
        parent_location: Location,
        n: NodeIndex,
    ) -> Result<Action, OrchestrationError> {
        let cond = node_states
            .get(&parent_location.with_node(n))
            .and_then(|state| state.cond);
        match cond {
            None => {
                let (pred_node, connected_port) = workflow_graph
                    .connected_input_by_port_name(n, "pred")
                    .map_err(|err| OrchestrationError::GraphError {
                        location: parent_location.with_node(n),
                        err,
                    })?;
                let pred_outputs = node_states
                    .get(&parent_location.with_node(pred_node))
                    .and_then(|state| state.outputs.as_ref())
                    .ok_or_else(|| OrchestrationError::GraphError {
                        location: parent_location.with_node(n),
                        err: miette!("Node connected to `pred` port has no outputs."),
                    })?;
                let connected_port_name =
                    workflow_graph
                        .get_port_name(connected_port)
                        .map_err(|err| OrchestrationError::GraphError {
                            location: parent_location.with_node(n),
                            err,
                        })?;

                let pred_bytes = load_asset(
                    &self.asset_storage_registry,
                    pred_outputs,
                    connected_port_name,
                )
                .await
                .map_err(|err| OrchestrationError::AssetStorageError {
                    location: parent_location.with_node(n),
                    err,
                })?;

                Ok(Action {
                    loc: parent_location.with_node(n),
                    kind: ActionKind::SetSwitching {
                        cond: pred_bytes == b"true",
                    },
                })
            }
            Some(true) => Self::build_branch_action(
                &workflow_graph,
                &node_states,
                &parent_location,
                n,
                "if_true",
            ),
            Some(false) => Self::build_branch_action(
                &workflow_graph,
                &node_states,
                &parent_location,
                n,
                "if_false",
            ),
        }
    }

    fn build_branch_action(
        workflow_graph: &Arc<WorkflowGraph>,
        node_states: &NodeStates,
        parent_location: &Location,
        n: NodeIndex,
        port_name: &str,
    ) -> Result<Action, OrchestrationError> {
        let (connected_node, connected_port) = workflow_graph
            .connected_input_by_port_name(n, port_name)
            .map_err(|err| OrchestrationError::GraphError {
                location: parent_location.with_node(n),
                err,
            })?;

        let node_outputs = node_states
            .get(&parent_location.with_node(connected_node))
            .and_then(|state| state.outputs.as_ref());
        let connected_port_name = workflow_graph
            .get_port_name(connected_port)
            .map_err(|err| OrchestrationError::GraphError {
                location: parent_location.with_node(n),
                err,
            })?;

        let mut outputs = HashMap::new();
        let value = node_outputs
            .ok_or_else(|| OrchestrationError::GraphError {
                location: parent_location.with_node(n),
                err: miette!("No outputs found on node connected to `{port_name}` port."),
            })?
            .get(connected_port_name)
            .ok_or_else(|| OrchestrationError::GraphError {
                location: parent_location.with_node(n),
                err: miette!("No outputs found for `{connected_port_name}` port."),
            })?;
        outputs.insert("value".to_string(), value.clone());

        Ok(Action {
            loc: parent_location.with_node(n),
            kind: ActionKind::SetComplete { outputs },
        })
    }

    #[instrument(
        skip_all,
        fields(location = %parent_location.with_node(n)),
        err,
    )]
    async fn build_eager_if_else_action(
        &self,
        workflow_graph: Arc<WorkflowGraph>,
        node_states: Arc<NodeStates>,
        parent_location: Location,
        n: NodeIndex,
    ) -> Result<Action, OrchestrationError> {
        let mut inputs = collect_inputs(&workflow_graph, &node_states, &parent_location, n)
            .map_err(|err| OrchestrationError::GraphError {
                location: parent_location.with_node(n),
                err,
            })?;

        let pred_bytes = load_asset(&self.asset_storage_registry, &inputs, "pred")
            .await
            .map_err(|err| OrchestrationError::AssetStorageError {
                location: parent_location.with_node(n),
                err,
            })?;

        let mut outputs = HashMap::new();

        if pred_bytes == b"true" {
            let value = inputs.remove("if_true").unwrap();
            outputs.insert("value".to_string(), value);
        } else {
            let value = inputs.remove("if_false").unwrap();
            outputs.insert("value".to_string(), value);
        }

        Ok(Action {
            loc: parent_location.with_node(n),
            kind: ActionKind::SetComplete { outputs },
        })
    }

    #[instrument(
        skip_all,
        fields(location = %parent_location.with_node(n), name = name),
        err,
    )]
    async fn build_input_action(
        &self,
        workflow_run_state: Arc<dyn WorkflowRunState>,
        parent_location: Location,
        n: NodeIndex,
        name: String,
        presence: ValuePresence,
    ) -> Result<Action, OrchestrationError> {
        let input_asset_spec = workflow_run_state
            .load_named_input_from_location(&parent_location, &name)
            .await
            .map_err(|err| OrchestrationError::StateStorageError {
                location: parent_location.with_node(n),
                err,
            })?;
        let input_asset_spec = match (presence, input_asset_spec) {
            (_, Some(input_asset_spec)) => input_asset_spec,
            (ValuePresence::Required, None) => {
                return Err(OrchestrationError::InputError {
                    name,
                    location: parent_location.with_node(n),
                });
            }
            (ValuePresence::Omittable(value), None) => {
                let value_bytes = serde_json::to_vec(&value)
                    .into_diagnostic()
                    .map_err(|err| OrchestrationError::SerializationError {
                        location: parent_location.with_node(n),
                        err,
                    })?;
                save_asset(
                    &self.asset_storage_registry,
                    &self.default_storage_name,
                    value_bytes,
                )
                .await
                .map_err(|err| OrchestrationError::AssetStorageError {
                    location: parent_location.with_node(n),
                    err,
                })?
            }
        };
        let mut outputs = HashMap::new();
        outputs.insert(name, input_asset_spec);

        Ok(Action {
            loc: parent_location.with_node(n),
            kind: ActionKind::SetComplete { outputs },
        })
    }

    #[instrument(
        skip_all,
        fields(location = %parent_location.with_node(n)),
        err,
    )]
    async fn build_const_action(
        &self,
        parent_location: Location,
        n: NodeIndex,
        value: serde_json::Value,
    ) -> Result<Action, OrchestrationError> {
        let value_bytes = serde_json::to_vec(&value)
            .into_diagnostic()
            .map_err(|err| OrchestrationError::SerializationError {
                location: parent_location.with_node(n),
                err,
            })?;
        let asset_key = save_asset(
            &self.asset_storage_registry,
            &self.default_storage_name,
            value_bytes,
        )
        .await
        .map_err(|err| OrchestrationError::AssetStorageError {
            location: parent_location.with_node(n),
            err,
        })?;

        let mut outputs = HashMap::new();
        outputs.insert("value".to_string(), asset_key);
        Ok(Action {
            loc: parent_location.with_node(n),
            kind: ActionKind::SetComplete { outputs },
        })
    }

    #[instrument(
        skip_all,
        fields(location = %parent_location.with_node(n)),
        err,
    )]
    async fn build_output_actions(
        &self,
        workflow_graph: Arc<WorkflowGraph>,
        node_states: Arc<NodeStates>,
        parent_location: Location,
        n: NodeIndex,
    ) -> Result<BoxStream<'_, Result<Action, OrchestrationError>>, OrchestrationError> {
        let inputs =
            collect_inputs(&workflow_graph, &node_states, &parent_location, n).map_err(|err| {
                OrchestrationError::GraphError {
                    location: parent_location.with_node(n),
                    err,
                }
            })?;
        let loc = parent_location.with_node(n);

        let is_root_workflow = loc == Location::from_node_index_iter([workflow_graph.output_idx()]);
        let mut actions = vec![Ok(Action {
            loc: loc.clone(),
            kind: ActionKind::SetComplete { outputs: inputs },
        })];

        if is_root_workflow {
            actions.push(Ok(Action {
                loc,
                kind: ActionKind::WorkflowCompleted {},
            }));
        }

        Ok(stream::iter(actions).boxed())
    }

    #[instrument(
        skip_all,
        fields(location = %context.parent_loc.with_node(n)),
        err,
    )]
    async fn build_eval_actions<'a>(
        &'a self,
        context: OrchestrationContext,
        workflow_graph: Arc<WorkflowGraph>,
        node_states: Arc<NodeStates>,
        n: NodeIndex,
    ) -> Result<LocalBoxStream<'a, Result<Action, OrchestrationError>>, OrchestrationError> {
        let is_running = node_states
            .get(&context.parent_loc.with_node(n))
            .and_then(|state| state.running_time)
            .is_some();
        if is_running {
            let location = context.parent_loc.with_node(n);
            let subgraph = context
                .load_subgraph(
                    &workflow_graph,
                    &node_states,
                    &self.asset_storage_registry,
                    &context.parent_loc,
                    n,
                    true,
                )
                .await?;

            let subgraph_output_state = context
                .workflow_run_state
                .read(&location.with_node(subgraph.output_idx()))
                .await
                .map_err(|err| OrchestrationError::StateStorageError {
                    location: context.parent_loc.with_node(n),
                    err,
                })?;

            if let Some(subgraph_outputs) = subgraph_output_state.outputs {
                return Ok(stream::once(future::ok(Action {
                    loc: location,
                    kind: ActionKind::SetComplete {
                        outputs: subgraph_outputs,
                    },
                }))
                .boxed());
            }

            let stream = self
                .build_actions(context.with_location(location), subgraph)
                .await?;

            Ok(stream.boxed_local())
        } else {
            let mut inputs = collect_inputs(&workflow_graph, &node_states, &context.parent_loc, n)
                .map_err(|err| OrchestrationError::GraphError {
                    location: context.parent_loc.with_node(n),
                    err,
                })?;
            // The graph input is always the same, no sense in saving it.
            inputs.remove("graph");

            let location = context.parent_loc.with_node(n);

            Ok(stream::iter([Ok(Action {
                loc: location,
                kind: ActionKind::SetRunningEval { inputs },
            })])
            .boxed())
        }
    }

    #[instrument(
        skip_all,
        fields(location = %context.parent_loc.with_node(n)),
        err,
    )]
    async fn build_loop_actions<'a>(
        &'a self,
        context: OrchestrationContext,
        workflow_graph: Arc<WorkflowGraph>,
        node_states: Arc<NodeStates>,
        n: NodeIndex,
        name: Option<String>,
    ) -> Result<LocalBoxStream<'a, Result<Action, OrchestrationError>>, OrchestrationError> {
        let loc = context.parent_loc.with_node(n);
        let loop_index = node_states.get(&loc).and_then(|state| state.loop_index);
        match loop_index {
            None => {
                let mut inputs =
                    collect_inputs(&workflow_graph, &node_states, &context.parent_loc, n).map_err(
                        |err| OrchestrationError::GraphError {
                            location: context.parent_loc.with_node(n),
                            err,
                        },
                    )?;
                // The graph input is always the same, no sense in saving it.
                inputs.remove("graph");
                return Ok(stream::once(future::ok(Action {
                    loc,
                    kind: ActionKind::SetRunningLoop {
                        index: 0,
                        inputs,
                        name,
                    },
                }))
                .boxed());
            }
            Some(index) => {
                let loop_loc = loc.with_loop_index(index);
                let subgraph = context
                    .load_subgraph(
                        &workflow_graph,
                        &node_states,
                        &self.asset_storage_registry,
                        &context.parent_loc,
                        n,
                        false,
                    )
                    .await?;

                let loop_subgraph_output_loc = loop_loc.with_node(subgraph.output_idx());
                let loop_iteration_output_state = context
                    .workflow_run_state
                    .read(&loop_subgraph_output_loc)
                    .await
                    .map_err(|err| OrchestrationError::StateStorageError {
                        location: context.parent_loc.clone(),
                        err,
                    })?;

                match loop_iteration_output_state.outputs {
                    None => {
                        return self
                            .build_actions(context.with_location(loop_loc), subgraph)
                            .await;
                    }
                    Some(outputs) => {
                        let should_continue_bytes =
                            load_asset(&self.asset_storage_registry, &outputs, "should_continue")
                                .await
                                .map_err(|err| OrchestrationError::AssetStorageError {
                                    location: context.parent_loc.clone(),
                                    err,
                                })?;

                        if should_continue_bytes == b"true" {
                            let mut inputs = collect_inputs(
                                &workflow_graph,
                                &node_states,
                                &context.parent_loc,
                                n,
                            )
                            .map_err(|err| {
                                OrchestrationError::GraphError {
                                    location: context.parent_loc.with_node(n),
                                    err,
                                }
                            })?;

                            inputs.extend(outputs);
                            Ok(stream::once(future::ok(Action {
                                loc,
                                kind: ActionKind::SetRunningLoop {
                                    index: index + 1,
                                    inputs,
                                    name,
                                },
                            }))
                            .boxed())
                        } else {
                            Ok(stream::once(future::ok(Action {
                                loc,
                                kind: ActionKind::SetComplete { outputs },
                            }))
                            .boxed())
                        }
                    }
                }
            }
        }
    }

    #[instrument(
        skip_all,
        fields(location = %context.parent_loc.with_node(n)),
        err,
    )]
    async fn build_map_actions<'a>(
        &'a self,
        context: OrchestrationContext,
        workflow_graph: Arc<WorkflowGraph>,
        node_states: Arc<NodeStates>,
        mapped_ports: HashSet<String>,
        n: NodeIndex,
    ) -> Result<LocalBoxStream<'a, Result<Action, OrchestrationError>>, OrchestrationError> {
        let subgraph = context
            .load_subgraph(
                &workflow_graph,
                &node_states,
                &self.asset_storage_registry,
                &context.parent_loc,
                n,
                false,
            )
            .await?;

        let completed = node_states
            .get(&context.parent_loc.with_node(n))
            .and_then(|state| state.map_completed.as_deref());

        Ok(match completed {
            None => {
                self.build_initial_map_actions(
                    context,
                    workflow_graph,
                    node_states,
                    mapped_ports,
                    n,
                )
                .await?
            }
            Some(completed) if completed.all() => self
                .build_completed_map_action(
                    context,
                    workflow_graph,
                    n,
                    completed.len(),
                    subgraph.output_idx(),
                )
                .into_stream()
                .boxed_local(),
            Some(completed) => {
                self.build_subsequent_map_actions(context, n, completed.to_bitvec(), subgraph)
                    .await?
            }
        })
    }

    #[instrument(
        skip_all,
        fields(mapped_ports = ?mapped_ports),
        err,
    )]
    async fn build_initial_map_actions<'a>(
        &'a self,
        context: OrchestrationContext,
        workflow_graph: Arc<WorkflowGraph>,
        node_states: Arc<NodeStates>,
        mapped_ports: HashSet<String>,
        n: NodeIndex,
    ) -> Result<LocalBoxStream<'a, Result<Action, OrchestrationError>>, OrchestrationError> {
        let mut inputs = collect_inputs(&workflow_graph, &node_states, &context.parent_loc, n)
            .map_err(|err| OrchestrationError::GraphError {
                location: context.parent_loc.with_node(n),
                err,
            })?;
        // The graph input is always the same, no sense in saving it.
        inputs.remove("graph");

        let mut input_sets = Vec::new();
        for mapped_port in mapped_ports {
            let unfolded_assets = unfold_asset(&self.asset_storage_registry, &inputs, &mapped_port)
                .await
                .map_err(|err| OrchestrationError::AssetStorageError {
                    location: context.parent_loc.with_node(n),
                    err,
                })?;

            if input_sets.is_empty() {
                input_sets.extend(iter::repeat_n(inputs.clone(), unfolded_assets.len()));
            }

            for (index, asset) in unfolded_assets.into_iter().enumerate() {
                let input_set = input_sets.get_mut(index).unwrap();
                input_set.insert(mapped_port.clone(), asset);
            }
        }
        let location = context.parent_loc.with_node(n);

        Ok(stream::once(future::ok(Action {
            loc: location,
            kind: ActionKind::SetRunningMap { input_sets },
        }))
        .boxed_local())
    }

    #[instrument(skip_all, err)]
    async fn build_subsequent_map_actions<'a>(
        &'a self,
        context: OrchestrationContext,
        n: NodeIndex,
        completed: BitVec<u8>,
        subgraph: Arc<WorkflowGraph>,
    ) -> Result<LocalBoxStream<'a, Result<Action, OrchestrationError>>, OrchestrationError> {
        let output_idx = subgraph.output_idx();
        let map_size = completed.len();

        Ok(stream::iter(completed.into_iter().enumerate())
            .filter(|(_index, completed)| future::ready(!completed))
            .flat_map_unordered(None, move |(index, _completed)| {
                let location = context.parent_loc.with_node(n);
                let map_loc = location.with_map_index(index);
                let map_loc_copy = map_loc.clone();
                self.build_actions(context.clone().with_location(map_loc), subgraph.clone())
                    .try_flatten_stream()
                    .chain({
                        let workflow_run_state_copy = context.workflow_run_state.clone();
                        async move {
                            let subgraph_output_state = workflow_run_state_copy
                                .read(&map_loc_copy.with_node(output_idx))
                                .await
                                .map_err(|err| OrchestrationError::StateStorageError {
                                    location: map_loc_copy.with_node(output_idx),
                                    err,
                                })?;

                            match subgraph_output_state.outputs {
                                None => Ok(stream::empty().boxed()),
                                Some(_) => Ok(stream::once(future::ok(Action {
                                    loc: location,
                                    kind: ActionKind::SetMapElemComplete {
                                        index,
                                        size: map_size,
                                    },
                                }))
                                .boxed()),
                            }
                        }
                        .try_flatten_stream()
                    })
                    .boxed_local()
            })
            .boxed_local())
    }

    #[instrument(
        skip_all,
        fields(location = %context.parent_loc.with_node(n)),
        err,
    )]
    async fn build_completed_map_action(
        &self,
        context: OrchestrationContext,
        workflow_graph: Arc<WorkflowGraph>,
        n: NodeIndex,
        map_size: usize,
        output_idx: NodeIndex,
    ) -> Result<Action, OrchestrationError> {
        let loc = context.parent_loc.with_node(n);
        let mut asset_bundles: HashMap<String, Vec<_>> = workflow_graph
            .output_names(n)
            .map_err(|err| OrchestrationError::GraphError {
                location: context.parent_loc.with_node(n),
                err,
            })?
            .map(|name| (name.clone(), Vec::new()))
            .collect();
        for index in 0..map_size {
            let map_loc = loc.with_map_index(index);
            let subgraph_output_state = context
                .workflow_run_state
                .read(&map_loc.with_node(output_idx))
                .await
                .map_err(|err| OrchestrationError::StateStorageError {
                    location: map_loc.with_node(output_idx),
                    err,
                })?;

            let outputs = subgraph_output_state.outputs.ok_or_else(|| {
                OrchestrationError::StateStorageError {
                    location: map_loc.with_node(output_idx),
                    err: miette!("No outputs!"),
                }
            })?;

            for (k, v) in outputs {
                let entry = asset_bundles.entry(k).or_default();
                entry.push(v);
            }
        }

        let mut outputs = HashMap::new();
        for (name, asset_specs) in asset_bundles {
            let folded_asset_spec = fold_assets(
                &self.asset_storage_registry,
                &self.default_storage_name,
                asset_specs,
            )
            .await
            .map_err(|err| OrchestrationError::AssetStorageError {
                location: context.parent_loc.with_node(n),
                err,
            })?;
            outputs.insert(name, folded_asset_spec);
        }

        Ok(Action {
            loc,
            kind: ActionKind::SetComplete { outputs },
        })
    }

    #[instrument(
        skip_all,
        fields(location = %parent_location.with_node(n)),
        err,
    )]
    async fn build_pause_action(
        scheduled_this_lifetime: Arc<RwLock<ScheduledSet>>,
        parent_location: Location,
        n: NodeIndex,
    ) -> Result<Action, OrchestrationError> {
        let loc = parent_location.with_node(n);
        let mut scheduled = scheduled_this_lifetime.write().await;
        scheduled.remove(&loc);

        Ok(Action {
            loc,
            kind: ActionKind::SetPaused {},
        })
    }

    /// Build an execution plan from a series of orchestration actions.
    #[instrument(skip(self, actions), fields(run_id = %workflow_run_id, attempt))]
    pub async fn plan_actions(
        &self,
        workflow_run_id: Uuid,
        attempt: u32,
        mut actions: impl Stream<Item = Result<Action, OrchestrationError>> + Unpin,
    ) -> ExecutionActions {
        let mut plan = ActionPlan::default();
        while let Some(res) = actions.next().await {
            match res {
                Ok(Action { loc, kind }) => {
                    debug!("Running action at {loc}, kind: {kind:?}");
                    match kind {
                        ActionKind::RestoreTask { intent } => {
                            plan.tasks
                                .entry(intent.executor)
                                .or_default()
                                .push(intent.plan);
                        }
                        ActionKind::PerformTask {
                            worker_name,
                            task_name,
                            inputs,
                            outputs,
                            task_handle,
                            resources,
                        } => {
                            let resolved = *resources;
                            plan.tasks
                                .entry(
                                    resolved
                                        .executor
                                        .unwrap_or_else(|| self.default_executor_name.clone()),
                                )
                                .or_default()
                                .push(TaskPlan {
                                    workflow_run_id,
                                    attempt,
                                    loc,
                                    execution_context: resolved.name,
                                    worker_name,
                                    task_name,
                                    inputs,
                                    outputs,
                                    output_storage_name: Some(self.default_storage_name.clone()),
                                    resources: resolved.resources,
                                    environment: resolved.environment,
                                    task_handle,
                                });
                        }
                        ActionKind::SetPaused {} => {
                            plan.pause.push(loc);
                        }
                        ActionKind::SetSwitching { cond } => {
                            plan.switching.push((loc, cond));
                        }
                        ActionKind::SetRunningEval { inputs } => plan.evalling.push((loc, inputs)),
                        ActionKind::SetRunningLoop {
                            index,
                            inputs,
                            name,
                        } => {
                            plan.looping.push((loc, index, inputs, name));
                        }
                        ActionKind::SetRunningMap { input_sets } => {
                            plan.mapping.push((loc, input_sets));
                        }
                        ActionKind::SetMapElemComplete { index, size } => {
                            let entry = plan
                                .map_elem_complete
                                .entry(loc)
                                .or_insert_with(|| BitVec::repeat(false, size));
                            entry.set(index, true);
                        }
                        ActionKind::SetComplete { outputs } => {
                            plan.node_complete.push((loc, outputs));
                        }
                        ActionKind::WorkflowPaused {} => {
                            plan.set_workflow_state = Some(SetWorkflowState::Paused);
                        }
                        ActionKind::WorkflowErrored {} => {
                            plan.set_workflow_state = Some(SetWorkflowState::Errored);
                        }
                        ActionKind::WorkflowCompleted {} => {
                            plan.set_workflow_state = Some(SetWorkflowState::Completed);
                        }
                    }
                }
                Err(err) => plan.errors.push(err),
            }
        }

        plan.into_parts()
    }

    #[cfg(test)]
    async fn apply_plan(
        &self,
        workflow_run_id: Uuid,
        attempt: u32,
        plan: ActionPlan,
    ) -> miette::Result<()> {
        self.apply_plan_inner(workflow_run_id, attempt, plan.into_parts())
            .await
    }

    #[cfg(test)]
    async fn apply_plan_inner(
        &self,
        workflow_run_id: Uuid,
        attempt: u32,
        plan: ExecutionActions,
    ) -> miette::Result<()> {
        let mut event_sender = self.event_sender.clone();
        send_node_events(
            &mut event_sender,
            workflow_run_id,
            attempt,
            plan.node_events.clone(),
        )
        .await?;
        self.dispatch_plan(workflow_run_id, attempt, plan).await
    }

    /// Dispatch tasks from a plan, after its node events and task intents are persisted.
    ///
    /// # Errors
    ///
    /// Returns an error if dispatch events cannot be sent.
    pub async fn dispatch_plan(
        &self,
        workflow_run_id: Uuid,
        attempt: u32,
        plan: ExecutionActions,
    ) -> miette::Result<()> {
        let mut event_sender = self.event_sender.clone();
        let ExecutionActions {
            tasks,
            set_workflow_state,
            ..
        } = plan;

        for (name, tasks) in tasks {
            match self
                .executor_registry
                .get(&name)
                .ok_or_else(|| miette!("Unknown executor `{name}` selected by execution context"))
            {
                Ok(executor) => {
                    self.dispatch_individual_tasks(
                        workflow_run_id,
                        attempt,
                        executor.as_ref(),
                        &name,
                        tasks,
                    )
                    .await?;
                }
                Err(err) => {
                    send_errors(
                        &mut event_sender,
                        workflow_run_id,
                        attempt,
                        tasks.iter().map(|task| &task.loc),
                        &err,
                    )
                    .await?;
                }
            }
        }

        if let Some(set_workflow_state) = set_workflow_state {
            match set_workflow_state {
                SetWorkflowState::Paused => {
                    send_workflow_run_paused(&mut event_sender, workflow_run_id, attempt).await?;
                }
                SetWorkflowState::Errored => {
                    send_workflow_run_errored(&mut event_sender, workflow_run_id, attempt).await?;
                }
                SetWorkflowState::Completed => {
                    send_workflow_run_complete(&mut event_sender, workflow_run_id, attempt).await?;
                }
            }
        }

        Ok(())
    }

    async fn dispatch_individual_tasks(
        &self,
        workflow_run_id: Uuid,
        attempt: u32,
        executor: &dyn Executor,
        name: &str,
        tasks: Vec<TaskPlan>,
    ) -> miette::Result<()> {
        let mut event_sender = self.event_sender.clone();
        for task in tasks {
            let loc = task.loc.clone();
            if let Err(err) = executor
                .execute(vec![task])
                .await
                .wrap_err_with(|| format!("Could not run Task Node on `{name}`"))
            {
                send_errors(
                    &mut event_sender,
                    workflow_run_id,
                    attempt,
                    std::iter::once(&loc),
                    &err,
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Listen to a combined stream events from the Orchestrator and the
    /// Executors in the registry.
    ///
    /// This method should only be called once and the stream will exist
    /// for the duration of the Workflow execution.
    ///
    /// # Errors
    ///
    /// Will return Err if the method has already been called.
    pub fn listen(&self) -> miette::Result<impl Stream<Item = RuntimeEvent> + use<>> {
        let orchestrator_events = {
            let mut receiver = self
                .event_receiver
                .try_lock()
                .map_err(|err| miette!("Failed to listen: {}", err))?;

            receiver.take().ok_or_else(|| {
                miette!("Failed to listen: Orchestrator is already being listened to.")
            })?
        };

        let mut streams = self
            .executor_registry
            .values()
            .map(|executor| {
                let stream = executor.listen()?;
                Ok(stream)
            })
            .collect::<miette::Result<Vec<BoxStream<RuntimeEvent>>>>()?;

        streams.push(orchestrator_events.boxed());
        Ok(select_all(streams))
    }
}

fn stream_graph_error<'a>(
    location: Location,
    err: miette::Error,
) -> BoxStream<'a, Result<Action, OrchestrationError>> {
    stream::once(future::err(OrchestrationError::GraphError {
        location,
        err,
    }))
    .boxed()
}

#[instrument(
    skip_all,
    fields(location = %context.parent_loc.with_node(n)),
    err,
)]
async fn build_task_action(
    context: OrchestrationContext,
    workflow_graph: Arc<WorkflowGraph>,
    node_states: &NodeStates,
    n: NodeIndex,
    worker_name: &str,
    task_name: &str,
) -> Result<Action, OrchestrationError> {
    let loc = context.parent_loc.with_node(n);
    if let Some(mut intent) = context
        .workflow_run_state
        .read_task_intent(&loc)
        .await
        .map_err(|err| OrchestrationError::StateStorageError {
            location: loc.clone(),
            err,
        })?
    {
        intent.plan.task_handle = node_states.get(&loc).and_then(|state| state.handle.clone());
        return Ok(Action {
            loc,
            kind: ActionKind::RestoreTask {
                intent: Box::new(intent),
            },
        });
    }
    if let Some(state) = node_states.get(&loc)
        && state.scheduled_time.is_some()
        && state.handle.is_none()
    {
        tracing::warn!(location = %loc, "Recovering a legacy task without a persisted submission handle; it may already have run");
    }
    let inputs =
        collect_inputs(&workflow_graph, node_states, &context.parent_loc, n).map_err(|err| {
            OrchestrationError::GraphError {
                location: context.parent_loc.with_node(n),
                err,
            }
        })?;

    let outputs = workflow_graph
        .output_names(n)
        .map_err(|err| OrchestrationError::GraphError {
            location: context.parent_loc.with_node(n),
            err,
        })?
        .cloned()
        .collect();
    let task_handle = node_states.get(&loc).and_then(|state| state.handle.clone());

    let resolved = match context.profiles {
        Some(profiles) => profiles
            .resolve(
                context.inherited_context.as_deref(),
                context.inherited_executor.as_deref(),
            )
            .map_err(|err| OrchestrationError::ExecutionContextError {
                location: loc.clone(),
                err,
            })?,
        None if let Some(inherited_context) = context.inherited_context => {
            return Err(OrchestrationError::ExecutionContextError {
                location: loc,
                err: miette!(
                    "Requested execution context `{}` but no resource deployment is selected",
                    inherited_context,
                ),
            });
        }
        None => ResolvedContext {
            executor: context.inherited_executor,
            ..ResolvedContext::default()
        },
    };

    Ok(Action {
        loc,
        kind: ActionKind::PerformTask {
            worker_name: worker_name.to_string(),
            task_name: task_name.to_string(),
            inputs,
            outputs,
            task_handle,
            resources: Box::new(resolved),
        },
    })
}

fn should_traverse_if_else_port(
    workflow_graph: &WorkflowGraph,
    node_cond: Option<bool>,
    p: PortIndex,
) -> bool {
    let port_name = workflow_graph
        .get_port_name(p)
        .expect("Failed to get port name");
    match &**port_name {
        "pred" | "value" => true,
        "if_true" => matches!(node_cond, Some(true)),
        "if_false" => matches!(node_cond, Some(false)),
        _ => panic!("Unexpected port name for `IfElse`"),
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;
    use std::sync::Arc;

    use chrono::Utc;
    use futures::StreamExt;
    use rstest::{fixture, rstest};
    use serde_json::json;
    use tokio::sync::watch::Receiver;

    use crate::{
        asset_storage::{assert_registry_contains_values, test_storage_registry},
        builder::*,
        event::{NodeEvent, NodeStatus, WorkflowRunEvent},
        executor::{
            commands::WorkerCommands, inmemory::InMemoryExecutor, interface::Executor,
            subprocess::SubprocessExecutor,
        },
        graph::LegacyWorkflowGraph,
        state::{RuntimeWatchState, inmemory::InMemoryWorkflowRunState, interface::NodeState},
    };

    use super::*;

    fn test_executor_registry(asset_storage_registry: &AssetStorageRegistry) -> ExecutorRegistry {
        let mut executor_registry: HashMap<String, Box<dyn Executor>> = HashMap::new();

        executor_registry.insert(
            "memory".to_string(),
            Box::new(InMemoryExecutor::try_new(asset_storage_registry, "memory").unwrap()),
        );
        executor_registry.insert(
            "subprocess".to_string(),
            Box::new(
                SubprocessExecutor::try_new(
                    asset_storage_registry,
                    "file",
                    "file",
                    WorkerCommands::new(),
                    None,
                )
                .unwrap(),
            ),
        );

        Arc::new(executor_registry)
    }

    #[fixture]
    fn one_input_one_output() -> WorkflowGraph {
        let mut wf = workflow(["out"]);
        let a = input(&mut wf, "a");
        let out = output(&wf, "out");

        link(&mut wf, a, out).expect("failed to link");

        wf
    }

    #[fixture]
    fn two_inputs_two_outputs() -> WorkflowGraph {
        let mut wf = workflow(["out1", "out2"]);
        let a = input(&mut wf, "a");
        let b = input(&mut wf, "b");
        let out1 = output(&wf, "out1");
        let out2 = output(&wf, "out2");

        link(&mut wf, a, out1).expect("failed to link");
        link(&mut wf, b, out2).expect("failed to link");

        wf
    }

    #[fixture]
    fn simple_task() -> WorkflowGraph {
        let mut wf = workflow(["out"]);
        let a = input(&mut wf, "a");
        let c = constant(&mut wf, 3).expect("failed to serialize");
        let add = task(&mut wf, "builtins", "iadd", ["a", "b"], ["value"]);
        let out = output(&wf, "out");

        link(&mut wf, a, (add, "a")).expect("failed to link");
        link(&mut wf, c, (add, "b")).expect("failed to link");
        link(&mut wf, (add, "value"), out).expect("failed to link");

        wf
    }

    #[fixture]
    fn doubler_plus() -> WorkflowGraph {
        let mut wf = workflow(["out"]);

        let a = input(&mut wf, "a");
        let b = input(&mut wf, "b");
        let two = constant(&mut wf, 2).expect("failed to serialize");

        let times = task(&mut wf, "builtins", "itimes", ["a", "b"], ["value"]);
        let add = task(&mut wf, "builtins", "iadd", ["a", "b"], ["value"]);

        link(&mut wf, a, (times, "a")).expect("failed to link");
        link(&mut wf, two, (times, "b")).expect("failed to link");
        link(&mut wf, (times, "value"), (add, "a")).expect("failed to link");
        link(&mut wf, b, (add, "b")).expect("failed to link");

        let out = output(&wf, "out");

        link(&mut wf, (add, "value"), out).expect("failed to link");

        wf
    }
    #[fixture]
    fn simple_eval() -> WorkflowGraph {
        let mut wf = workflow(["out"]);
        let a = input(&mut wf, "a");
        let sub = input(&mut wf, "subworkflow");
        let eval = eval(&mut wf, ["a"], ["out"]);
        let out = output(&wf, "out");

        link(&mut wf, a, (eval, "a")).expect("failed to link");
        link(&mut wf, sub, (eval, "graph")).expect("failed to link");
        link(&mut wf, (eval, "out"), out).expect("failed to link");

        wf
    }

    #[fixture]
    fn loop_body() -> WorkflowGraph {
        let mut wf = workflow(["loop_acc", "should_continue"]);
        let loop_acc_in = input(&mut wf, "loop_acc");
        let one = constant(&mut wf, 1).expect("failed to serialize");
        let limit = constant(&mut wf, 10).expect("failed to serialize");

        let add = task(&mut wf, "builtins", "iadd", ["a", "b"], ["value"]);
        let gt = task(&mut wf, "builtins", "igt", ["a", "b"], ["value"]);

        link(&mut wf, loop_acc_in, (add, "a")).expect("failed to link");
        link(&mut wf, one, (add, "b")).expect("failed to link");
        link(&mut wf, limit, (gt, "a")).expect("failed to link");
        link(&mut wf, (add, "value"), (gt, "b")).expect("failed to link");

        let loop_acc_out = output(&wf, "loop_acc");
        let should_continue = output(&wf, "should_continue");

        link(&mut wf, (add, "value"), loop_acc_out).expect("failed to link");
        link(&mut wf, (gt, "value"), should_continue).expect("failed to link");

        wf
    }

    #[fixture]
    fn simple_loop() -> WorkflowGraph {
        let mut wf = workflow(["out"]);
        let six = constant(&mut wf, 6).expect("failed to serialize");
        let loop_body = constant(&mut wf, loop_body()).expect("failed to serialize");
        let loop_node = loop_node(&mut wf, ["loop_acc"], ["loop_acc"]);
        let out = output(&wf, "out");

        link(&mut wf, six, (loop_node, "loop_acc")).expect("failed to link");
        link(&mut wf, loop_body, (loop_node, "graph")).expect("failed to link");
        link(&mut wf, (loop_node, "loop_acc"), out).expect("failed to link");

        wf
    }

    #[fixture]
    fn simple_map() -> WorkflowGraph {
        let mut wf = workflow(["out"]);

        let list = constant(&mut wf, (0..21).collect::<Vec<_>>()).expect("failed to serialize");
        let six = constant(&mut wf, 6).expect("failed to serialize");
        let doubler_plus = constant(&mut wf, doubler_plus()).expect("failed to serialize");
        let map = map_node(&mut wf, ["a"], ["b"], ["out"]);
        let out = output(&wf, "out");

        link(&mut wf, list, (map, "a")).expect("failed to link");
        link(&mut wf, six, (map, "b")).expect("failed to link");
        link(&mut wf, doubler_plus, (map, "graph")).expect("failed to link");
        link(&mut wf, (map, "out"), out).expect("failed to link");

        wf
    }

    #[fixture]
    fn simple_if_else() -> WorkflowGraph {
        let mut wf = workflow(["out"]);

        let one = constant(&mut wf, 1).expect("failed to serialize");
        let two = constant(&mut wf, 2).expect("failed to serialize");
        let pred = input(&mut wf, "pred");
        let if_else = if_else(&mut wf);
        let out = output(&wf, "out");

        link(&mut wf, one, (if_else, "if_true")).expect("failed to link");
        link(&mut wf, two, (if_else, "if_false")).expect("failed to link");
        link(&mut wf, pred, (if_else, "pred")).expect("failed to link");
        link(&mut wf, (if_else, "value"), out).expect("failed to link");

        wf
    }

    #[fixture]
    fn simple_eager_if_else() -> WorkflowGraph {
        let mut wf = workflow(["out"]);

        let one = constant(&mut wf, 1).expect("failed to serialize");
        let two = constant(&mut wf, 2).expect("failed to serialize");
        let pred = input(&mut wf, "pred");
        let eager_if_else = eager_if_else(&mut wf);
        let out = output(&wf, "out");

        link(&mut wf, one, (eager_if_else, "if_true")).expect("failed to link");
        link(&mut wf, two, (eager_if_else, "if_false")).expect("failed to link");
        link(&mut wf, pred, (eager_if_else, "pred")).expect("failed to link");
        link(&mut wf, (eager_if_else, "value"), out).expect("failed to link");

        wf
    }

    fn if_else_map_body() -> WorkflowGraph {
        let mut wf = workflow(["out"]);
        let a = input(&mut wf, "a");
        let b = constant(&mut wf, 0).expect("failed to serialize");
        let pred = input(&mut wf, "pred");
        let branch = if_else(&mut wf);
        let out = output(&wf, "out");

        link(&mut wf, pred, (branch, "pred")).expect("failed to link");
        link(&mut wf, a, (branch, "if_true")).expect("failed to link");
        link(&mut wf, b, (branch, "if_false")).expect("failed to link");
        link(&mut wf, (branch, "value"), out).expect("failed to link");

        wf
    }

    #[fixture]
    fn if_else_map() -> WorkflowGraph {
        let mut wf = workflow(["out"]);
        let values = constant(&mut wf, vec![1, 2, 3]).expect("failed to serialize");
        let pred = constant(&mut wf, true).expect("failed to serialize");
        let body = constant(&mut wf, if_else_map_body()).expect("failed to serialize");
        let map = map_node(&mut wf, ["a"], ["pred"], ["out"]);
        let out = output(&wf, "out");

        link(&mut wf, values, (map, "a")).expect("failed to link");
        link(&mut wf, pred, (map, "pred")).expect("failed to link");
        link(&mut wf, body, (map, "graph")).expect("failed to link");
        link(&mut wf, (map, "out"), out).expect("failed to link");

        wf
    }

    #[fixture]
    fn if_else_shared_branches() -> WorkflowGraph {
        let mut wf = workflow(["out"]);

        let pred = input(&mut wf, "pred");
        let shared = input(&mut wf, "shared");
        let untuple = task(&mut wf, "builtins", "untuple", ["value"], ["a", "b"]);
        let ceil = task(&mut wf, "builtins", "fceil", ["a"], ["value"]);
        let floor = task(&mut wf, "builtins", "ffloor", ["a"], ["value"]);
        let if_else = if_else(&mut wf);
        let out = output(&wf, "out");

        link(&mut wf, shared, (untuple, "value")).expect("failed to link");
        link(&mut wf, (untuple, "a"), (ceil, "a")).expect("failed to link");
        link(&mut wf, (untuple, "b"), (floor, "a")).expect("failed to link");

        link(&mut wf, pred, (if_else, "pred")).expect("failed to link");
        link(&mut wf, (ceil, "value"), (if_else, "if_true")).expect("failed to link");
        link(&mut wf, (floor, "value"), (if_else, "if_false")).expect("failed to link");
        link(&mut wf, (if_else, "value"), out).expect("failed to link");

        wf
    }

    #[fixture]
    fn breakpoints_task() -> WorkflowGraph {
        let mut wf = workflow(["out"]);
        let a = input(&mut wf, "a");
        let c = constant(&mut wf, 3).expect("failed to serialize");
        let add = task(&mut wf, "builtins", "iadd", ["a", "b"], ["value"]);
        let out = output(&wf, "out");

        breakpoint(&mut wf, add);

        link(&mut wf, a, (add, "a")).expect("failed to link");
        link(&mut wf, c, (add, "b")).expect("failed to link");
        link(&mut wf, (add, "value"), out).expect("failed to link");

        wf
    }

    async fn next_actions(
        orchestrator: &Orchestrator,
        workflow_graph: &Arc<WorkflowGraph>,
        workflow_run_state: &Arc<dyn WorkflowRunState>,
    ) -> miette::Result<Vec<Action>> {
        let context = OrchestrationContext::new(workflow_run_state, None);
        let actions = orchestrator
            .build_actions(context, Arc::clone(workflow_graph))
            .await?;
        let actions = actions
            .collect::<Vec<Result<_, _>>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        Ok(actions)
    }

    async fn plan_and_dispatch_actions(
        orchestrator: &Orchestrator,
        workflow_run_id: Uuid,
        attempt: u32,
        actions: impl Stream<Item = Result<Action, OrchestrationError>> + Unpin,
    ) -> miette::Result<()> {
        let plan = orchestrator
            .plan_actions(workflow_run_id, attempt, actions)
            .await;
        orchestrator
            .apply_plan_inner(workflow_run_id, attempt, plan)
            .await
    }

    async fn run_until_inactive(
        mut state_recv: Receiver<RuntimeWatchState>,
        orchestrator: &Orchestrator,
        context: OrchestrationContext,
        workflow_graph: &Arc<WorkflowGraph>,
        workflow_run_state: &Arc<dyn WorkflowRunState>,
    ) -> miette::Result<()> {
        loop {
            {
                let updated = state_recv.borrow_and_update();
                if updated.active_runs.is_empty() {
                    break;
                }
            }

            let actions = orchestrator
                .build_actions(context.clone(), workflow_graph.clone())
                .await?;

            plan_and_dispatch_actions(
                orchestrator,
                workflow_run_state.run_id(),
                workflow_run_state.attempt(),
                actions,
            )
            .await?;
            state_recv.changed().await.into_diagnostic()?;
        }
        Ok(())
    }

    #[test]
    fn if_else_branch_ready() {
        let mut wf = workflow(["out"]);

        let pred = input(&mut wf, "pred");
        let shared = input(&mut wf, "shared");
        let untuple = task(&mut wf, "builtins", "untuple", ["value"], ["a", "b"]);
        let ceil = task(&mut wf, "builtins", "fceil", ["a"], ["value"]);
        let floor = task(&mut wf, "builtins", "ffloor", ["a"], ["value"]);
        let if_else = if_else(&mut wf);
        let out = output(&wf, "out");

        link(&mut wf, shared, (untuple, "value")).expect("failed to link");
        link(&mut wf, (untuple, "a"), (ceil, "a")).expect("failed to link");
        link(&mut wf, (untuple, "b"), (floor, "a")).expect("failed to link");

        link(&mut wf, pred, (if_else, "pred")).expect("failed to link");
        link(&mut wf, (ceil, "value"), (if_else, "if_true")).expect("failed to link");
        link(&mut wf, (floor, "value"), (if_else, "if_false")).expect("failed to link");
        link(&mut wf, (if_else, "value"), out).expect("failed to link");

        let mut node_states = NodeStates::new();
        let ready =
            Orchestrator::find_ready_nodes(&Location::root(), &wf, &node_states, &HashSet::new())
                .collect::<Vec<_>>();

        assert_eq!(&ready.iter().collect::<Vec<_>>(), &[&pred.0]);

        // Check that if the node connected to pred is complete and has
        // outputs, we schedule the IfElse node.
        node_states.insert(
            Location::root().with_node(pred.0),
            NodeState {
                complete_time: Some(Utc::now()),
                // find_ready_nodes doesn't actually look at the outputs,
                // it only cares that the connected node has outputs.
                outputs: Some(HashMap::new()),
                ..Default::default()
            },
        );

        let ready =
            Orchestrator::find_ready_nodes(&Location::root(), &wf, &node_states, &HashSet::new())
                .collect::<Vec<_>>();

        assert_eq!(&ready.iter().collect::<Vec<_>>(), &[&if_else]);

        // Check that if the IfElse node is running and is set to true
        // we traverse the if_true port up to the input
        node_states.insert(
            Location::root().with_node(if_else),
            NodeState {
                running_time: Some(Utc::now()),
                cond: Some(true),
                ..Default::default()
            },
        );

        let ready =
            Orchestrator::find_ready_nodes(&Location::root(), &wf, &node_states, &HashSet::new())
                .collect::<Vec<_>>();

        assert_eq!(&ready.iter().collect::<Vec<_>>(), &[&shared.0]);

        // Check that the task that shares an input with another branch
        // is properly scheduled
        node_states.insert(
            Location::root().with_node(shared.0),
            NodeState {
                complete_time: Some(Utc::now()),
                outputs: Some(HashMap::new()),
                ..Default::default()
            },
        );

        let ready =
            Orchestrator::find_ready_nodes(&Location::root(), &wf, &node_states, &HashSet::new())
                .collect::<Vec<_>>();

        assert_eq!(&ready.iter().collect::<Vec<_>>(), &[&untuple]);

        // Check that the task that shares a task with another branch
        // is properly scheduled
        node_states.insert(
            Location::root().with_node(untuple),
            NodeState {
                complete_time: Some(Utc::now()),
                outputs: Some(HashMap::new()),
                ..Default::default()
            },
        );

        let ready =
            Orchestrator::find_ready_nodes(&Location::root(), &wf, &node_states, &HashSet::new())
                .collect::<Vec<_>>();

        assert_eq!(&ready.iter().collect::<Vec<_>>(), &[&ceil]);
    }

    // Test that we can plan a workflow with two input nodes.
    #[rstest]
    #[case::memory("memory")]
    #[case::file("file")]
    #[tokio::test]
    #[test_log::test]
    async fn plan_two_input_workflow(
        #[case] default_storage_name: &str,
        two_inputs_two_outputs: WorkflowGraph,
    ) -> miette::Result<()> {
        let (registry, input_sets, _dir) =
            test_storage_registry(vec![json!({"a": 1, "b": 4})], vec![]).await;
        let executor_registry = test_executor_registry(&registry);
        let orchestrator = Orchestrator::try_new(
            &registry,
            &executor_registry,
            default_storage_name,
            "memory",
        )?;

        let workflow_graph = Arc::new(two_inputs_two_outputs);

        let inputs = input_sets[0].clone();
        let (workflow_run_state, _state_events) = InMemoryWorkflowRunState::test(inputs);
        let workflow_run_state: Arc<dyn WorkflowRunState> = Arc::new(workflow_run_state);
        let actions = next_actions(&orchestrator, &workflow_graph, &workflow_run_state).await?;

        assert_eq!(actions.len(), 2);
        assert_matches!(actions[0].kind, ActionKind::SetComplete { .. });
        assert_matches!(actions[1].kind, ActionKind::SetComplete { .. });

        Ok(())
    }

    #[tokio::test]
    async fn apply_plan_batches_mixed_node_events() -> miette::Result<()> {
        let (registry, _input_sets, _dir) = test_storage_registry(vec![], vec![]).await;
        let executor_registry = test_executor_registry(&registry);
        let orchestrator =
            Orchestrator::try_new(&registry, &executor_registry, "memory", "memory")?;
        let mut stream = orchestrator.listen()?;

        let mut plan = ActionPlan::default();
        plan.node_complete
            .push((Location::new("N1")?, HashMap::new()));
        plan.pause.push(Location::new("N2")?);
        plan.evalling.push((Location::new("N3")?, HashMap::new()));
        plan.switching.push((Location::new("N4")?, true));

        orchestrator.apply_plan(Uuid::nil(), 0, plan).await?;

        assert_matches!(
            stream.next().await,
            Some(RuntimeEvent::WorkflowRun {
                event: WorkflowRunEvent::NodeEvents(node_events),
                ..
            }) if matches!(
                node_events.as_slice(),
                [
                    NodeEvent { status: NodeStatus::Complete { .. }, .. },
                    NodeEvent { status: NodeStatus::Paused {}, .. },
                    NodeEvent {
                        status: NodeStatus::Running {
                            state_update: Some(RunningStateUpdate::Evalling { .. }),
                        },
                        ..
                    },
                    NodeEvent {
                        status: NodeStatus::Running {
                            state_update: Some(RunningStateUpdate::Switching { cond: true }),
                        },
                        ..
                    },
                ]
            )
        );

        Ok(())
    }

    // Test that we can plan the first actions of a workflow and run them.
    #[rstest]
    #[case::memory("memory")]
    #[case::file("file")]
    #[tokio::test]
    #[test_log::test]
    async fn plan_and_run_simple_io_workflow(
        #[case] default_storage_name: &str,
        one_input_one_output: WorkflowGraph,
    ) -> miette::Result<()> {
        let (registry, input_sets, _dir) =
            test_storage_registry(vec![json!({"a": 1})], vec![]).await;
        let executor_registry = test_executor_registry(&registry);
        let orchestrator = Orchestrator::try_new(
            &registry,
            &executor_registry,
            default_storage_name,
            "memory",
        )?;
        let mut stream = orchestrator.listen()?;
        let workflow_graph = Arc::new(one_input_one_output);

        let inputs = input_sets[0].clone();
        let (workflow_run_state, _state_events) = InMemoryWorkflowRunState::test(inputs);
        let workflow_run_state: Arc<dyn WorkflowRunState> = Arc::new(workflow_run_state);
        let actions = next_actions(&orchestrator, &workflow_graph, &workflow_run_state).await?;

        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].loc, Location::new("N1")?);
        assert_matches!(actions[0].kind, ActionKind::SetComplete { .. });

        plan_and_dispatch_actions(
            &orchestrator,
            Uuid::nil(),
            0,
            stream::iter(actions.into_iter().map(Ok)),
        )
        .await?;
        let input_complete_event = stream.next().await.unwrap();
        let input_complete_outputs = input_complete_event.clone().outputs();
        assert_registry_contains_values(
            &registry,
            "memory", // Asset is not modified so it remains in memory.
            &input_complete_outputs[0],
            json!({"a": 1}),
        )
        .await;

        let input_complete_event = match input_complete_event {
            RuntimeEvent::WorkflowRun { event, .. } => event,
        };

        workflow_run_state.write(input_complete_event).await?;
        let actions = next_actions(&orchestrator, &workflow_graph, &workflow_run_state).await?;

        assert_eq!(actions.len(), 2);
        assert_eq!(
            actions[0].loc,
            Location::from_node_index_iter([workflow_graph.output_idx()])
        );
        assert_matches!(actions[0].kind, ActionKind::SetComplete { .. });
        assert_eq!(
            actions[1].loc,
            Location::from_node_index_iter([workflow_graph.output_idx()])
        );
        assert_matches!(actions[1].kind, ActionKind::WorkflowCompleted {});

        plan_and_dispatch_actions(
            &orchestrator,
            workflow_run_state.run_id(),
            workflow_run_state.attempt(),
            stream::iter(actions.into_iter().map(Ok)),
        )
        .await?;
        let output_complete_event = stream.next().await.unwrap();
        let output_complete_outputs = output_complete_event.outputs();
        assert_registry_contains_values(
            &registry,
            "memory", // Asset is not modified so it remains in memory.
            &output_complete_outputs[0],
            json!({"out": 1}),
        )
        .await;

        Ok(())
    }

    // Test that we can plan the first actions of a workflow and run them.
    #[rstest]
    #[case::memory("memory")]
    #[case::file("file")]
    #[tokio::test]
    #[test_log::test]
    async fn plan_and_run_simple_eval_workflow(
        #[case] default_storage_name: &str,
        one_input_one_output: WorkflowGraph,
        simple_eval: WorkflowGraph,
    ) -> miette::Result<()> {
        let (registry, input_sets, _dir) = test_storage_registry(
            vec![json!({"a": 1, "subworkflow": one_input_one_output})],
            vec![],
        )
        .await;
        let executor_registry = test_executor_registry(&registry);
        let orchestrator = Orchestrator::try_new(
            &registry,
            &executor_registry,
            default_storage_name,
            "memory",
        )?;
        let mut stream = orchestrator.listen()?;

        let workflow_graph = Arc::new(simple_eval);

        let inputs = input_sets[0].clone();
        let (workflow_run_state, _state_events) = InMemoryWorkflowRunState::test(inputs);
        let workflow_run_state: Arc<dyn WorkflowRunState> = Arc::new(workflow_run_state);
        let actions = next_actions(&orchestrator, &workflow_graph, &workflow_run_state).await?;

        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0].loc, Location::new("N2")?);
        assert_matches!(actions[0].kind, ActionKind::SetComplete { .. });
        assert_eq!(actions[1].loc, Location::new("N1")?);
        assert_matches!(actions[1].kind, ActionKind::SetComplete { .. });

        plan_and_dispatch_actions(
            &orchestrator,
            Uuid::nil(),
            0,
            stream::iter(actions.into_iter().map(Ok)),
        )
        .await?;

        let inputs_complete_event = stream.next().await.unwrap();
        let inputs_complete_outputs = inputs_complete_event.clone().outputs();
        assert_registry_contains_values(
            &registry,
            "memory", // Asset is not modified so it remains in memory.
            &inputs_complete_outputs[0],
            json!({"subworkflow": one_input_one_output}),
        )
        .await;
        assert_registry_contains_values(
            &registry,
            "memory", // Asset is not modified so it remains in memory.
            &inputs_complete_outputs[1],
            json!({"a": 1}),
        )
        .await;

        let inputs_complete_event = match inputs_complete_event {
            RuntimeEvent::WorkflowRun { event, .. } => event,
        };

        workflow_run_state.write(inputs_complete_event).await?;

        let actions = next_actions(&orchestrator, &workflow_graph, &workflow_run_state).await?;

        assert_eq!(actions.len(), 1);
        dbg!(&actions);
        assert_eq!(actions[0].loc, Location::new("N3")?);
        assert_matches!(actions[0].kind, ActionKind::SetRunningEval { .. });

        plan_and_dispatch_actions(
            &orchestrator,
            workflow_run_state.run_id(),
            workflow_run_state.attempt(),
            stream::iter(actions.into_iter().map(Ok)),
        )
        .await?;
        let eval_running_event = stream.next().await.unwrap();
        let eval_running_event = match eval_running_event {
            RuntimeEvent::WorkflowRun { event, .. } => event,
        };

        workflow_run_state.write(eval_running_event).await?;
        let actions = next_actions(&orchestrator, &workflow_graph, &workflow_run_state).await?;

        assert_eq!(actions.len(), 1);
        dbg!(&actions);
        assert_eq!(actions[0].loc, Location::new("N3.N1")?);
        assert_matches!(actions[0].kind, ActionKind::SetComplete { .. });

        plan_and_dispatch_actions(
            &orchestrator,
            workflow_run_state.run_id(),
            workflow_run_state.attempt(),
            stream::iter(actions.into_iter().map(Ok)),
        )
        .await?;
        let inner_inputs_complete_event = stream.next().await.unwrap();
        let inner_inputs_complete_outputs = inner_inputs_complete_event.clone().outputs();
        assert_registry_contains_values(
            &registry,
            "memory", // Asset is not modified so it remains in memory.
            &inner_inputs_complete_outputs[0],
            json!({"a": 1}),
        )
        .await;

        let inner_inputs_complete_event = match inner_inputs_complete_event {
            RuntimeEvent::WorkflowRun { event, .. } => event,
        };

        workflow_run_state
            .write(inner_inputs_complete_event)
            .await?;
        let actions = next_actions(&orchestrator, &workflow_graph, &workflow_run_state).await?;

        plan_and_dispatch_actions(
            &orchestrator,
            workflow_run_state.run_id(),
            workflow_run_state.attempt(),
            stream::iter(actions.into_iter().map(Ok)),
        )
        .await?;
        let inner_output_complete_event = stream.next().await.unwrap();
        let inner_output_complete_outputs = inner_output_complete_event.clone().outputs();
        assert_registry_contains_values(
            &registry,
            "memory", // Asset is not modified so it remains in memory.
            &inner_output_complete_outputs[0],
            json!({"out": 1}),
        )
        .await;

        let inner_output_complete_event = match inner_output_complete_event {
            RuntimeEvent::WorkflowRun { event, .. } => event,
        };

        let eval_complete_event = WorkflowRunEvent::NodeEvents(vec![NodeEvent {
            loc: Location::new("N3")?,
            status: NodeStatus::Complete {
                outputs: inner_output_complete_outputs[0].clone(),
            },
            name: None,
        }]);
        workflow_run_state
            .write(inner_output_complete_event)
            .await?;
        workflow_run_state.write(eval_complete_event).await?;
        let actions = next_actions(&orchestrator, &workflow_graph, &workflow_run_state).await?;

        plan_and_dispatch_actions(
            &orchestrator,
            Uuid::nil(),
            0,
            stream::iter(actions.into_iter().map(Ok)),
        )
        .await?;
        let output_complete_event = stream.next().await.unwrap();
        let output_complete_outputs = output_complete_event.outputs();
        assert_registry_contains_values(
            &registry,
            "memory", // Asset is not modified so it remains in memory.
            &output_complete_outputs[0],
            json!({"out": 1}),
        )
        .await;

        Ok(())
    }

    // Test that we can plan the first actions of a workflow and run them.
    #[rstest]
    #[case::memory("memory")]
    #[case::file("file")]
    #[tokio::test]
    #[test_log::test]
    async fn run_simple_task_workflow(
        #[case] default_storage_name: &str,
        simple_task: WorkflowGraph,
    ) -> miette::Result<()> {
        let workflow_graph = Arc::new(simple_task);

        let (registry, input_sets, _dir) =
            test_storage_registry(vec![json!({"a": 1})], vec![]).await;
        let executor_registry = test_executor_registry(&registry);
        let orchestrator = Orchestrator::try_new(
            &registry,
            &executor_registry,
            default_storage_name,
            "memory",
        )?;

        let inputs = input_sets[0].clone();
        let (workflow_run_state, state_recv) = InMemoryWorkflowRunState::test(inputs);
        let workflow_run_state: Arc<dyn WorkflowRunState> = Arc::new(workflow_run_state);
        let context = OrchestrationContext::new(&workflow_run_state, None);
        let mut stream = orchestrator.listen()?;
        let state = Arc::clone(&workflow_run_state);

        tokio::spawn(async move {
            while let Some(event) = stream.next().await {
                match event {
                    RuntimeEvent::WorkflowRun { event, .. } => {
                        state.write(event).await.unwrap();
                    }
                }
            }
        });
        run_until_inactive(
            state_recv,
            &orchestrator,
            context,
            &workflow_graph,
            &workflow_run_state,
        )
        .await?;

        let a_input_state = workflow_run_state.read(&Location::new("N1")?).await?;

        assert_matches!(
            a_input_state,
            NodeState {
                complete_time: Some(..),
                outputs: Some(..),
                ..
            }
        );

        let const_state = workflow_run_state.read(&Location::new("N2")?).await?;

        assert_matches!(
            const_state,
            NodeState {
                complete_time: Some(..),
                outputs: Some(..),
                ..
            }
        );

        let task_state = workflow_run_state.read(&Location::new("N3")?).await?;

        assert_matches!(
            task_state,
            NodeState {
                complete_time: Some(..),
                outputs: Some(..),
                ..
            }
        );

        let output_state = workflow_run_state.read(&Location::new("N0")?).await?;

        let outputs = output_state.outputs.expect("no outputs found");

        assert_registry_contains_values(
            &registry,
            default_storage_name,
            &outputs,
            json!({"out": 4}),
        )
        .await;

        Ok(())
    }

    // Test that we can plan the first actions of a workflow and run them.
    #[rstest]
    #[case::memory("memory")]
    #[case::file("file")]
    #[tokio::test]
    #[test_log::test]
    async fn run_breakpoint_task_workflow(
        #[case] default_storage_name: &str,
        breakpoints_task: WorkflowGraph,
    ) -> miette::Result<()> {
        let workflow_graph = Arc::new(breakpoints_task);

        let (registry, input_sets, _dir) =
            test_storage_registry(vec![json!({"a": 1})], vec![]).await;
        let executor_registry = test_executor_registry(&registry);
        let orchestrator = Orchestrator::try_new(
            &registry,
            &executor_registry,
            default_storage_name,
            "memory",
        )?;

        let inputs = input_sets[0].clone();
        let (workflow_run_state, state_recv) = InMemoryWorkflowRunState::test(inputs);
        let workflow_run_state: Arc<dyn WorkflowRunState> = Arc::new(workflow_run_state);
        let context = OrchestrationContext::new(&workflow_run_state, None);
        let mut stream = orchestrator.listen()?;
        let state = Arc::clone(&workflow_run_state);

        tokio::spawn(async move {
            while let Some(event) = stream.next().await {
                match event {
                    RuntimeEvent::WorkflowRun { event, .. } => {
                        state.write(event).await.unwrap();
                    }
                }
            }
        });
        run_until_inactive(
            state_recv.clone(),
            &orchestrator,
            context.clone(),
            &workflow_graph,
            &workflow_run_state,
        )
        .await?;

        let a_input_state = workflow_run_state.read(&Location::new("N1")?).await?;

        assert_matches!(
            a_input_state,
            NodeState {
                complete_time: Some(..),
                outputs: Some(..),
                ..
            }
        );

        let const_state = workflow_run_state.read(&Location::new("N2")?).await?;

        assert_matches!(
            const_state,
            NodeState {
                complete_time: Some(..),
                outputs: Some(..),
                ..
            }
        );

        let task_state = workflow_run_state.read(&Location::new("N3")?).await?;

        assert_matches!(
            task_state,
            NodeState {
                paused_time: Some(_),
                ..
            }
        );

        workflow_run_state.unpause(&[Location::new("N3")?]).await?;

        // We need a fresh orchestration context as "scheduled_life_time"
        // prevents the nodes from being rescheduled otherwise.
        run_until_inactive(
            state_recv,
            &orchestrator,
            context,
            &workflow_graph,
            &workflow_run_state,
        )
        .await?;

        let task_state = workflow_run_state.read(&Location::new("N3")?).await?;

        assert_matches!(
            task_state,
            NodeState {
                paused_time: Some(_),
                unpaused_time: Some(_),
                complete_time: Some(_),
                outputs: Some(..),
                ..
            }
        );

        Ok(())
    }

    // Test that we can plan the first actions of a workflow and run them.
    #[rstest]
    #[case::memory("memory")]
    #[case::file("file")]
    #[tokio::test]
    #[test_log::test]
    async fn run_simple_eval_workflow(
        #[case] default_storage_name: &str,
        one_input_one_output: WorkflowGraph,
        simple_eval: WorkflowGraph,
    ) -> miette::Result<()> {
        let workflow_graph = Arc::new(simple_eval);

        let (registry, input_sets, _dir) = test_storage_registry(
            vec![json!({"a": 1, "subworkflow": one_input_one_output})],
            vec![],
        )
        .await;
        let executor_registry = test_executor_registry(&registry);
        let orchestrator = Orchestrator::try_new(
            &registry,
            &executor_registry,
            default_storage_name,
            "memory",
        )?;

        let inputs = input_sets[0].clone();
        let (workflow_run_state, state_recv) = InMemoryWorkflowRunState::test(inputs);
        let workflow_run_state: Arc<dyn WorkflowRunState> = Arc::new(workflow_run_state);
        let context = OrchestrationContext::new(&workflow_run_state, None);
        let mut stream = orchestrator.listen()?;
        let state = Arc::clone(&workflow_run_state);

        tokio::spawn(async move {
            while let Some(event) = stream.next().await {
                match event {
                    RuntimeEvent::WorkflowRun { event, .. } => {
                        state.write(event).await.unwrap();
                    }
                }
            }
        });
        run_until_inactive(
            state_recv,
            &orchestrator,
            context,
            &workflow_graph,
            &workflow_run_state,
        )
        .await?;

        let a_input_state = workflow_run_state.read(&Location::new("N1")?).await?;

        assert_matches!(
            a_input_state,
            NodeState {
                complete_time: Some(..),
                outputs: Some(..),
                ..
            }
        );

        let subworkflow_input_state = workflow_run_state.read(&Location::new("N2")?).await?;

        assert_matches!(
            subworkflow_input_state,
            NodeState {
                complete_time: Some(..),
                outputs: Some(..),
                ..
            }
        );

        let output_state = workflow_run_state
            .read(&Location::from_node_index_iter([
                workflow_graph.output_idx()
            ]))
            .await?;

        let outputs = output_state.outputs.expect("no outputs found");

        assert_registry_contains_values(
            &registry,
            "memory", // Asset is not modified so it remains in memory.
            &outputs,
            json!({"out": 1}),
        )
        .await;

        Ok(())
    }

    #[rstest]
    #[case::one_input_one_output_3(one_input_one_output(), json!({"a": 3}), json!({"out": 3}))]
    #[case::one_input_one_output_6(one_input_one_output(), json!({"a": 6}), json!({"out": 6}))]
    #[case::two_inputs_two_outputs(two_inputs_two_outputs(), json!({"a": 1, "b": 3}), json!({"out1": 1, "out2": 3}))]
    #[case::simple_task_1(simple_task(), json!({"a": 1}), json!({"out": 4}))]
    #[case::simple_task_5(simple_task(), json!({"a": 5}), json!({"out": 8}))]
    #[case::simple_eval(simple_eval(), json!({"a": 3, "subworkflow": one_input_one_output()}), json!({"out": 3}))]
    #[case::simple_loop(simple_loop(), json!({}), json!({"out": 10}))]
    #[case::simple_map(simple_map(), json!({}), json!({"out": (0..21).map(|x| x * 2 + 6).collect::<Vec<_>>()}))]
    #[case::simple_if_else_true(simple_if_else(), json!({"pred": true}), json!({"out": 1}))]
    #[case::simple_if_else_false(simple_if_else(), json!({"pred": false}), json!({"out": 2}))]
    #[case::simple_eager_if_else_true(simple_eager_if_else(), json!({"pred": true}), json!({"out": 1}))]
    #[case::simple_eager_if_else_false(simple_eager_if_else(), json!({"pred": false}), json!({"out": 2}))]
    #[case::if_else_map(if_else_map(), json!({}), json!({"out": [1, 2, 3]}))]
    #[case::if_else_shared_branches(if_else_shared_branches(), json!({"pred": true, "shared": (1.3, 3.6)}), json!({"out": 2.0}))]
    #[case::if_else_shared_branches(if_else_shared_branches(), json!({"pred": false, "shared": (1.3, 3.6)}), json!({"out": 3.0}))]
    #[tokio::test]
    #[test_log::test]
    async fn run_workflows(
        #[case] workflow_graph: WorkflowGraph,
        #[case] inputs: serde_json::Value,
        #[case] expected_outputs: serde_json::Value,
    ) -> miette::Result<()> {
        let default_storage_name = "memory";
        let workflow_graph = Arc::new(workflow_graph);

        let (registry, input_sets, _dir) = test_storage_registry(vec![inputs], vec![]).await;
        let executor_registry = test_executor_registry(&registry);
        let orchestrator = Orchestrator::try_new(
            &registry,
            &executor_registry,
            default_storage_name,
            "memory",
        )?;

        let inputs = input_sets[0].clone();
        let (workflow_run_state, state_recv) = InMemoryWorkflowRunState::test(inputs);
        let workflow_run_state: Arc<dyn WorkflowRunState> = Arc::new(workflow_run_state);
        let context = OrchestrationContext::new(&workflow_run_state, None);
        let mut stream = orchestrator.listen()?;
        let state = Arc::clone(&workflow_run_state);

        tokio::spawn(async move {
            while let Some(event) = stream.next().await {
                match event {
                    RuntimeEvent::WorkflowRun { event, .. } => {
                        state.write(event).await.unwrap();
                    }
                }
            }
        });

        run_until_inactive(
            state_recv,
            &orchestrator,
            context,
            &workflow_graph,
            &workflow_run_state,
        )
        .await?;

        let output_state = workflow_run_state
            .read(&Location::from_node_index_iter([
                workflow_graph.output_idx()
            ]))
            .await?;

        let outputs = output_state.outputs.expect("no outputs found");

        assert_registry_contains_values(
            &registry,
            &orchestrator.default_storage_name,
            &outputs,
            expected_outputs,
        )
        .await;

        Ok(())
    }

    // Test that we can plan the first actions of a workflow and run them.
    #[rstest]
    #[case::memory("memory")]
    #[case::file("file")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn run_serialized_workflow(#[case] default_storage_name: &str) -> miette::Result<()> {
        let serialized_graph = include_str!("../tests/cli/data/sample_graph");
        let graph: LegacyWorkflowGraph =
            serde_json::from_str(serialized_graph).into_diagnostic()?;
        let workflow_graph = Arc::new(graph.to_workflow_graph().unwrap());

        let (registry, _input_sets, _dir) = test_storage_registry(vec![], vec![]).await;
        let executor_registry = test_executor_registry(&registry);
        let orchestrator = Orchestrator::try_new(
            &registry,
            &executor_registry,
            default_storage_name,
            "memory",
        )?;

        let (workflow_run_state, state_recv) = InMemoryWorkflowRunState::test(HashMap::new());
        let workflow_run_state: Arc<dyn WorkflowRunState> = Arc::new(workflow_run_state);
        let context = OrchestrationContext::new(&workflow_run_state, None);
        let mut stream = orchestrator.listen()?;
        let state = Arc::clone(&workflow_run_state);

        tokio::spawn(async move {
            while let Some(event) = stream.next().await {
                match event {
                    RuntimeEvent::WorkflowRun { event, .. } => {
                        state.write(event).await.unwrap();
                    }
                }
            }
        });

        run_until_inactive(
            state_recv,
            &orchestrator,
            context,
            &workflow_graph,
            &workflow_run_state,
        )
        .await?;

        let output_state = workflow_run_state
            .read(&Location::from_node_index_iter([
                workflow_graph.output_idx()
            ]))
            .await?;

        let outputs = output_state.outputs.expect("no outputs found");

        assert_registry_contains_values(
            &registry,
            &orchestrator.default_storage_name,
            &outputs,
            json!({"simple_eval_output": 12}),
        )
        .await;

        Ok(())
    }
}
