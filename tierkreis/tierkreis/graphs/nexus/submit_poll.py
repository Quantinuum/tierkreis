"""Prebuilt graph for submitting a Hugr package through the Nexus executor."""

from typing import NamedTuple

from tierkreis.builder import Graph
from tierkreis.data.models import TKR
from tierkreis.data.types import Workflow
from tierkreis.nexus import NexusResults, submit_and_run


class JobInputs(NamedTuple):
    """Inputs for one Hugr job submitted to Nexus."""

    project_name: TKR[str]
    job_name: TKR[str]
    hugr_package: TKR[bytes]
    n_shots: TKR[int]


def nexus_submit_and_run() -> Workflow[JobInputs, TKR[NexusResults]]:
    """Build a graph that submits one Hugr package and returns its QSys results."""
    graph = Graph(JobInputs, TKR[NexusResults])
    outputs = graph.task(
        submit_and_run(
            project_name=graph.inputs.project_name,
            job_name=graph.inputs.job_name,
            hugr_package=graph.inputs.hugr_package,
            n_shots=graph.inputs.n_shots,
        ),
        executor="nexus",
    )
    return graph.finish_with_outputs(outputs.results)
