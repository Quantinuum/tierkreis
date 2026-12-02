# IBMQ Worker

A Tierkreis worker that provides convenient features to compile and run circuits on IBMQ backends using `pytket`.

## Installation

```sh
pip install tkr-ibmq-worker
```

will install the `ibmq_worker` api into your virtual environment.

```sh
pip install tkr-ibmq-worker-impl
```

will install the `tkr-ibmq-worker` script into your virtual environment.

## Authentication

```{important}
Accessing backends requires authentication.
To use IBMQ services, the credentials are expected to be stored in a file `$HOME/.qiskit/qiskit-ibm.json`. For more, see the [Qiskit Documentation](https://quantum.cloud.ibm.com/docs/en/guides/cloud-setup)

```

Tasks that require authentication are marked as such in the task list below.

## Elementary tasks

The IBMQ worker exposes the following elementary tasks to the user:

- `get_backend_info` retrieves the backend info given a configuration dict. **Requires authentication**.
- `backend_pass_from_info` constructs a compilation pass using a backend info object.
- `backend_default_compilation_pass` fetches the default pass given the device name. **Requires authentication**.
- `compile` fetches and applies the default compilation pass. **Requires authentication**.
- `compile_circuit_ibmq` and `compile_circuits_ibmq` applies a predefined compilation pass to a (list of) circuits.
- `run_circuit` Runs the circuit on the backend. **Requires authentication**.

The full api is available in the {py:mod}`API Docs <ibmq_worker>`.

## Example

```python
from tierkreis.runtime import new_default

class IBMQInput(NamedTuple):
    circuit: TKR[OpaqueType["pytket._tket.circuit.Circuit"]]  # noqa: F821
    n_shots: TKR[int]
    backend: TKR[str]


def compile_run_single():
    g = Graph(
        IBMQInput, TKR[OpaqueType["pytket.backends.backendresult.BackendResult"]]
    )

    compiled_circuit = g.task(
        compile(
            circuit=g.inputs.circuit,
            device_name=g.inputs.backend,
            optimisation_level=g.const(2),
        )
    )
    res = g.task(run_circuit(compiled_circuit, g.inputs.n_shots, g.inputs.backend))
    return g.finish_with_outputs(res)

circuit = ...your circuit here...

n_shots = 30
graph = compile_run_single()
runtime = await new_default()
with runtime:
    workflow_id = await runtime.save_workflow("IBMQ run", graph)
    run_id = await runtime.start_new_run(workflow_id, {
        "circuit": circuit.to_dict(),
        "n_shots": n_shots,
        "backend": "<ibm_backend>", # e.g. ibm_torino
    })
    await runtime.wait_for(run_id)
    res = await runtime.get_outputs(run_id)
print(res)
```
