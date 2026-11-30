from pathlib import Path

import pytest
from guppylang.decorator import guppy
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


@pytest.mark.asyncio
# @pytest.mark.skipif(
#     os.getenv("TKR_RUN_NEXUS_INTEGRATION") != "1",
#     reason="Set TKR_RUN_NEXUS_INTEGRATION=1 to run against Nexus",
# )
async def test_guppy_nexus_integration() -> None:
    hugr_package = build_ghz_state.compile().to_bytes()
    graph = nexus_submit_and_run()
    inputs = {
        "project_name": "tkr_test_project",
        "job_name": "tkr_test_hugr",
        "hugr_package": hugr_package,
        "n_shots": 10,
    }
    config_path = Path(__file__).resolve().parents[3] / "tierkreis.toml"
    runtime = await new_from_config(load_runtime_config(config_path))
    with runtime:
        workflow_id = await runtime.save_workflow("guppy_nexus_graph", graph)
        run_id = await runtime.start_new_run(workflow_id, inputs)
        await runtime.wait_for(run_id, timeout=30)
        results = await runtime.get_outputs(run_id)

    assert isinstance(results, list)
    assert len(results) == 10
