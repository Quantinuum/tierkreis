import ast
import sys
from pathlib import Path
from unittest import mock

import pytest

from tests.controller.sample_graphdata import simple_eval
from tierkreis.cli.run import _load_inputs, load_graph
from tierkreis.cli.tkr import main
from tierkreis.data.graph import GraphData
from tierkreis.data.types import PType
from tierkreis.exceptions import TierkreisError
from tierkreis.runtime import create_default_config

simple_eval_graph = simple_eval()

graph_params = [
    ("tests.controller.sample_graphdata:simple_eval", simple_eval_graph),
    ("tierkreis/tests/controller/sample_graphdata.py:simple_eval", simple_eval_graph),
]


@pytest.mark.parametrize(
    ("inputs", "graph"),
    graph_params,
    ids=["load_module", "load_file"],
)
def test_load_graph(inputs: str, graph: GraphData) -> None:
    assert load_graph(inputs) == graph


def test_load_graph_invalid() -> None:
    with pytest.raises(FileNotFoundError):
        load_graph("sample_graphdata.py:simple_eval")
    with pytest.raises(ModuleNotFoundError):
        load_graph("sample_graphdata:simple_eval")
    with pytest.raises(TierkreisError):
        load_graph("invalid_arg")
    with pytest.raises(ModuleNotFoundError):
        load_graph("at_least_a:colon")


input_params = [
    (
        ["tierkreis/tests/cli/data/data.json"],
        {
            "a_string": b'"string"',
            "a_value": b"5",
        },
    ),
    (
        [
            "input1:tierkreis/tests/cli/data/input1",
            "input2:tierkreis/tests/cli/data/input2",
        ],
        {"input1": b"test\n", "input2": {"a": 5, "b": "string"}},
    ),
]


@pytest.mark.parametrize(
    ("inputs", "result"),
    input_params,
    ids=["json_input", "binary_input"],
)
def test_load_inputs(inputs: list[str], result: dict[str, PType]) -> None:
    assert _load_inputs(inputs) == result


def test_load_inputs_invalid() -> None:
    with pytest.raises(FileNotFoundError):
        _load_inputs(["data.json"])
    with pytest.raises(FileNotFoundError):
        _load_inputs(["at_least_a:colon"])
    with pytest.raises(TierkreisError):
        _load_inputs(["wrong_format"])


default_args = [
    "tkr",
    "run",
    "-v",
    "-o",
    "--name",
    "test_name",
]

cli_params = [
    (
        [*default_args, "-f", "tierkreis/tests/cli/data/sample_graph", "-i", "None"],
        {"simple_eval_output": 12},
    ),
    (
        [
            *default_args,
            "-g",
            "tests.controller.sample_graphdata:factorial",
            "-i",
            "n:tierkreis/tests/cli/data/n",
            "factorial:tierkreis/tests/cli/data/factorial",
        ],
        {"factorial_output": 120},
    ),
]


@pytest.mark.parametrize(
    ("args", "result"),
    cli_params,
    ids=["simple_eval_cli", "factorial_cli"],
)
def test_end_to_end(
    args: list[str],
    result: dict[str, int],
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    profile_root = Path(__file__).parent.parent / "fixtures" / "resource_profiles"
    monkeypatch.setenv("TKR_ENV", "runtime_e2e")
    monkeypatch.setenv("TKR_RESOURCE_PATH", str(profile_root))
    config_path = create_default_config(tmp_path / "tierkreis.toml")
    with mock.patch.object(sys, "argv", [*args, "--config", str(config_path)]):
        main()
    assert ast.literal_eval(capsys.readouterr().out) == result
