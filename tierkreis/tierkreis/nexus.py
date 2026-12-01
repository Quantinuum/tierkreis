"""Shared graph builder for submitting a Hugr package through the Nexus executor."""

from typing import NamedTuple

from tierkreis.data.models import TKR

NexusResults = list[
    list[tuple[str, int | bool | float | list[int] | list[bool] | list[float]]]
]


class SubmitAndRunOutputs(NamedTuple):
    results: TKR[NexusResults]


class submit_and_run(NamedTuple):
    project_name: TKR[str]
    job_name: TKR[str]
    hugr_package: TKR[bytes]
    n_shots: TKR[int]

    @staticmethod
    def out() -> type[SubmitAndRunOutputs]:
        return SubmitAndRunOutputs

    @property
    def namespace(self) -> str:
        return "nexus_worker"
