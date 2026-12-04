# Core concepts in Tierkreis

Tierkreis represents a computation as a workflow graph. Tasks are nodes and
edges carry their inputs and outputs. Data dependencies determine when a task
is ready, so independent tasks can run concurrently on CPUs, GPUs, QPUs, or
remote services.

## Terminology Overview

There are multiple terms referring to workflow execution:

| Term | Description | Identifiers | References |
| --- | --- | --- | --- |
| Graph | An abstract computation composed of nodes (operations) and edges (values). | — | |
| Workflow | A runnable graph with specified inputs and outputs. | `workflow_id` (UUID) | |
| Workflow run | A workflow with associated input values. Changing the inputs creates a new run. | `workflow_id`, `workflow_run_id` (UUIDs) | | 
| Workflow run attempt | A single execution of a workflow run. Restarting or rerunning with the same inputs creates a new attempt. | `workflow_id`, `workflow_run_id` (UUIDs), `attempt` (unsigned integer) | |
| Runtime | The central process managing workflows | `tierkreis.toml` |  | 
| Worker | Independent libraries of shared functionalities (tasks). | `name` (str) | [Docs](../worker/index.md)|
| Executor | A specified execution environment for a task.  | `name` (str) | [Docs](../executors/index.md#executors) |
| Assets | The binary representation of a value. | `asset_key` (UUID) |  |

## Workflows and values

The Python graph builder catches incompatible edges before execution. Values
must also be serializable because executors and asset storage may live in
different processes or systems. See [complex types](../worker/complex_types.md)
for the supported serialization model.

Eval, Loop, Map, and IfElse nodes compose graphs into larger workflows. Nested
subgraphs and their inputs are loaded lazily: the runtime materializes them
when the containing node becomes runnable. In particular, an IfElse node does
not load or schedule its unselected branch.

## Runtime

The Rust runtime owns orchestration and persistent workflow state. A workflow
definition is saved once, and each execution is identified by a run UUID and
attempt number.

```python
from tierkreis.runtime import new_default

runtime = await new_default()  # create the runtime
with runtime:
    workflow_id = await runtime.save_workflow(
        "example", workflow
    )  # register a workflow
    run_id = await runtime.start_new_run(
        workflow_id, inputs
    )  # create a new run, by default on attempt 0
    await runtime.wait_for(run_id)  # wait for the run to complete
    outputs = await runtime.get_outputs(run_id)  # read its outputs
```

`new_default()` uses the built-in runtime configuration;
`new_in_memory()` is useful for builtin-only tests, while `new_sqlite_memory()`
keeps SQL state without writing a database file.
Use `load_runtime_config()` and `new_from_config()` to
load the discovered configuration or an explicitly selected file.
If you want to create a new config you can add `create=True`

```python
from tierkreis.runtime import new_from_config, load_runtime_config

runtime = await new_from_config(load_runtime_config("tierkreis.toml", create=False))
```


`get_outputs()` decodes JSON-compatible results into Python values. For binary
formats, `get_raw_outputs()` returns a dictionary mapping output names to their
serialized bytes so that the owning library can deserialize them.

## State and assets

Tierkreis has two types of storage: runtime state and assets.
The runtime state records workflows, runs, attempts, nodes, and asset keys. 
The asset storage holds the actual data referenced by asset keys.
Data includes the serialized graph, its inputs and task outputs. 

The default configuration uses persistent SQLite state and file-backed assets.
In-memory state and asset storage are also available.

Persistent runtimes recover active work after the process is restarted. A user
can also create a new attempt with `restart_task`; completed data outside the
invalidated dependency chain is retained.

## Workers and executors

A worker implements atomic tasks. Installed workers expose commands named
`tkr-<worker-name>-worker`, which the subprocess executor discovers and
launches. Executors translate a runnable task into local, remote, or scheduled
work and transfer its inputs and outputs through asset storage.

The runtime supports in-memory and subprocess execution, Nexus and QRMI, and
PBS, PJSUB, and Slurm schedulers. Named executors, asset stores, resource
profiles, and worker commands are selected in `tierkreis.toml` and through
graph execution metadata rather than by passing Python executor objects to a
run function.
