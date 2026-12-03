# Nexus worker

A Tierkreis worker that interacts with the Quantinuum Nexus API.

The Nexus worker largely wraps the functionality from [the qnexus library](https://pypi.org/project/qnexus/).
In addition to the elementary tasks exposed, there are also prepackaged graphs to make using the Nexus worker more convenient.

## Installation

```sh
pip install tkr-nexus-worker
```

will install an executable Python script `tkr_nexus_worker` into your virtual environment.

## Authentication

The worker uses the default mechanism provided by the `qnexus` Python package.

```bash
uv run python -c "from qnexus.client.auth import login; login()"
```

will put a token in the appropriate filesystem location for subsequent operations to use.

## Configuration

Some tasks require a Nexus executor, add the following to `tierkreis.toml`
```toml
[executors.nexus]
type = "Nexus"
output_storage_name = "file"

[executors.nexus.client_config]
tls_mode = "Default"
host = "nexus.quantinuum.com"
```

## Elementary tasks

The Nexus worker exposes the following elementary tasks to the user.
The full api is available in the {py:mod}`API Docs <nexus_worker>`.

### Subprocess executor
These run through polling based `qnexus` calls:

- `upload_circuit`. A wrapper around `qnexus.upload`, which is intended to be parallelized using a Tierkreis `map`.
- `start_execute_job`. A wrapper around `qnexus.jobs.start_execute_job` that takes a `BackendConfig` to specify what hardware the circuits should be run on.
- `is_running`. A wrapper around `qnexus.jobs.status` that will fail if an unsuccessful terminal state is received, return `False` if the job is successfully completed and return `True` otherwise.
- `upload_hugr`. Similar to `upload_circuit` using the Hugr representation instead.
- `cost`. A wrapper around `qnexus.cost` estimating the cost of running a provided Hugr for number of shots.

### Nexus executor
- `submit_and_run`. Asynchronously waits for the job to be finished. **Requires** a configured nexus executor.



## Prepackaged graphs

The Tierkreis Python package includes prebuilt graphs that submit one Hugr package using the Rust `NexusExecutor`. 
The executor listens for Nexus job status updates and retrieves the QSys results.
The graph accepts a single `hugr_package`, `project_name`, `job_name`, and `n_shots`,
and return raw QSys result records rather than pytket `BackendResult` objects.
`hugr_package` must be the serialized bytes from `Package.to_bytes()`.

The prebuilt graph is
`tierkreis.graphs.nexus.submit_poll.nexus_submit_and_run`. It can be embedded
with `Graph.eval` or run standalone.

Configure a `Nexus` executor named `nexus` in the runtime configuration (see above) and
select a registered asset store for its outputs. The prebuilt graph routes its
submission task to this executor.

```python
from guppylang import guppy
from guppylang.std.builtins import array, result
from guppylang.std.quantum import collect_measurements, cx, h, measure_array, qubit
from tierkreis.graphs.nexus.submit_poll import nexus_submit_and_run
from tierkreis.runtime import load_runtime_config, new_from_config


@guppy
def build_ghz_state() -> None:
    q = array(qubit() for _ in range(3))  # type: ignore
    h(q[0])
    for i in range(2):
        cx(q[i], q[i + 1])
    result("c", collect_measurements(measure_array(q)))


hugr_package = build_ghz_state.compile().to_bytes()
graph = nexus_submit_and_run()
runtime = await new_from_config(load_runtime_config())
with runtime:
    workflow_id = await runtime.save_workflow("Nexus submission", graph)
    run_id = await runtime.start_new_run(
        workflow_id,
        {
            "project_name": "2025-tkr-test",
            "job_name": "job-1",
            "hugr_package": hugr_package,
            "n_shots": 30,
        },
    )
    await runtime.wait_for(run_id)
    res = await runtime.get_outputs(run_id)
print(res)
```

