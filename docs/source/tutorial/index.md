# Beginners' Tutorial

Start here to create and run a local Tierkreis project, then build your own
workflow and add worker tasks. The first run needs no quantum hardware,
service credentials, or HPC cluster.

```{toctree}
:hidden:
:maxdepth: 1
../examples/first_graph.ipynb
../examples/pytket_graph.ipynb
../examples/guppy_graph.ipynb
../examples/storage_and_executors.ipynb
../examples/hamiltonian.ipynb
whatnext.md
```

## 1. Create a project

Install [uv](https://docs.astral.sh/uv/) and use Python 3.12 or newer. In an
empty directory, run:

```bash
uv init
uv add tierkreis
uv run tkr init project
```

This creates a sample graph and worker, input file, and a `tierkreis.toml`
configuration. The generated worker is added to the project automatically.
See the [CLI guide](cli.md) for the available project options
and the [runtime configuration reference](../executors/index.md) for storage
and executor settings.

## 2. Run the sample workflow

From the project directory, run:

```bash
uv run tkr run -o
> value: 1
```

The sample reads `{"value": 1}` from `workflow_inputs.json`, passes it to the
generated worker task, and prints `1`. Try changing the input value and running
the command again.

The main files to explore are:

| File | Purpose |
| --- | --- |
| `tkr/graphs/main.py` | Builds the workflow from its inputs, tasks, and outputs. |
| `tkr/workers/example_worker/tkr_example_worker_impl/impl.py` | Implements the sample worker task. |
| `tkr/workers/example_worker/api/api.py` | Generated task definitions used when building the graph. |
| `workflow_inputs.json` | Supplies inputs to `tkr run`. |
| `tierkreis.toml` | Configures runtime state, asset storage, and executors. |

If the run fails, check that you are in the project directory and that
`uv run tkr init project` completed successfully. Use `uv run tkr run -o -v`
for more diagnostics, then see [logging and errors](logging_and_errors.md).

## 3. Build your first graph

Follow [Lesson 1: a first workflow](../examples/first_graph.ipynb) to build
and run a graph using built-in tasks. The page can be read in the
documentation; to run the notebook locally, download it or use the
[repository examples](tutorials.md), and select a
Jupyter kernel with Tierkreis installed.

## 4. Add worker tasks

A worker's **API package** provides task definitions for constructing graphs;
its **implementation package** supplies the executable tasks used at runtime.
For example, `tkr-aer-worker` provides the API, while
`tkr-aer-worker-impl` installs the implementation and depends on the API.
The generated example worker already has both.

Continue with these lessons:

1. [Write a pytket worker](../examples/pytket_graph.ipynb): requires pytket,
   pytket-qiskit, and sympy; its setup instructions describe installing them.
   The [Guppy lesson](../examples/guppy_graph.ipynb) extends that worker and
   also requires guppylang and hugr.
2. [Use prepackaged workers](../examples/storage_and_executors.ipynb): builds
   on the pytket worker and runs a local Aer simulation. Install the worker
   implementations first:

   ```bash
   uv add tkr-pytket-worker-impl tkr-aer-worker-impl
   ```

3. [Put it together](../examples/hamiltonian.ipynb): combines the preceding
   worker and simulator examples.

For worker authoring and regenerating task definitions after changing a
worker interface, see the [worker guide](../worker/index.md).

## Where next?

See [advanced examples and prerequisites](tutorials.md), [core concepts](core_concepts.md),
or [what next](whatnext.md) for graph, worker, and executor guides.


## Details: The default project

The `tkr init project` command creates a directory structure like this:
```
project_root/
├── tkr/
│   ├── graphs/
│   │   └── main.py
│   └── workers/
│       └── example_worker/
│             ├── api/
│             │   ├── api.py (stubs for the worker)
│             │   ├── pyproject.toml
│             │   └── README.md
│             ├── tkr_example_worker_impl/
│             │   ├── __init__.py
│             │   ├── impl.py (task definitions)
│             │   └── main.py
│             ├── __init__.py
│             ├── pyproject.toml
│             ├── README.md
│             └── uv.lock
├── .gitignore
├── .python-version
├── main.py
├── pyproject.toml
├── README.md
├── uv.lock
└── workflow_inputs.json
```

After the tutorial you should be able to understand the structure behind this.
```{note}
The default layout contains graphs and workers in the same directory structure.
This is not a strict requirement; projects can be only graphs importing workers
or workers distributed separatetly.
```
