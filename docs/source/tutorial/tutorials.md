# Advanced Examples

Once you have completed the beginners' tutorial, you can look at advanced topics.

```{toctree}
:hidden:
:maxdepth: 1
../examples/types_and_defaults.ipynb
../examples/parallelism.ipynb
../examples/polling_and_dir.ipynb
../examples/errors_and_debugging.ipynb
../examples/restart.ipynb
../examples/signing_graph.ipynb
../examples/hpc.ipynb
../examples/scipy.ipynb
../examples/qsci.ipynb
```

## Building the examples

In the given examples you will be developing code involving Tierkreis workers.
Whenever you see an import containing `*_worker` this means one of the workers will be invoked (except for the `builtin`s).
```{important}
To run the examples you will need to have the worker code available too.
The simplest way to set this up is to clone the entire repository before running any of the examples.
```

```bash
git clone https://github.com/Quantinuum/tierkreis.git
```

To set up the environment we use uv:

```bash
cd tierkreis && uv sync --all-extras
```

Note that some third-party packages (e.g. qulacs), installed automatically by `uv sync --all-extras`, have other dependencies that you'll need to have installed on your system first: CMake and Boost (>=1.71).
When running the notebooks select the kernel corresponding to the uv environment.

## Choose an example

The table gives a quick overview of each example and any additional requirements:

| Example | What it demonstrates | Additional requirements |
| --- | --- | --- |
| [Types and defaults](../examples/types_and_defaults.ipynb) | Build typed graphs with multiple inputs and outputs, optional values, and default inputs. | Valid IBM Quantum credentials and an IBM simulator for the circuit run. |
| [Parallelism](../examples/parallelism.ipynb) | Run independent circuit-simulation jobs in parallel with `map` and select a simulator with `ifelse`. | Aer and Qulacs simulator workers. |
| [Nexus submission and polling](../examples/polling_and_dir.ipynb) | Run a pre-built circuit graph on Nexus and poll for its result, with configurable checkpoint storage. | Nexus access, authentication, and a suitable backend configuration. |
| [Errors and debugging](../examples/errors_and_debugging.ipynb) | Inspect worker failures, pause execution at breakpoints, and resume or restart failed work. |  |
| [Restarting nodes](../examples/restart.ipynb) | Restart selected failed nodes and their dependents in a new workflow attempt. |  |
| [Non-Python workers](../examples/signing_graph.ipynb) | Adapt a shell script to the worker protocol and run it with the subprocess executor. | The repository's example workers. |
| [HPC](../examples/hpc.ipynb) | Configure Tierkreis to run graph tasks on an HPC scheduler with shared storage. | Access to a configured HPC scheduler and shared storage; see the [HPC guide](../executors/hpc.md). |
| [SciPy serializers](../examples/scipy.ipynb) | Compare custom binary and JSON serializers for NumPy arrays. |  |
| [QSCI](../examples/qsci.ipynb) | Express a quantum-selected configuration interaction workflow as parallelizable graph tasks. | The repository's QSCI example worker and its scientific dependencies, including PySCF. |
