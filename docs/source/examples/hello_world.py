from hello_world_worker import greet
from tierkreis.builder import Graph
from tierkreis.data.models import TKR
from tierkreis.data.types import Workflow


def hello_wf() -> Workflow[TKR[str], TKR[str]]:
    graph = Graph(inputs_type=TKR[str], outputs_type=TKR[str])
    hello = graph.const("Hello ")
    output = graph.task(greet(greeting=hello, subject=graph.inputs))
    wf = graph.finish_with_outputs(output)
    return wf
