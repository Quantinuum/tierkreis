# Visualization

Tierkreis includes a browser-based visualizer. To inspect persisted workflows
and runs, start the runtime server with:

```sh
uv run tkr serve
```

The server listens on port 3000 by default and reads workflows and runs from
the configured persistent SQLite runtime state (`tierkreis.toml`). See the [CLI guide](cli.md)
for configuration options.

## Running the visualizer

The visualizer is browser based and can be accessed at:
[http://localhost:3000](http://localhost:3000)

To visualize a graph that is still being constructed, use the Python API:

```py
from tierkreis.builder import Graph
from tierkreis.viz import visualize_graph

graph = Graph()
visualize_graph(graph)
```

which will block the execution.
Reloading is not available through the programming interface.

Visualizing workflows and their runs through the [CLI](../tutorial/cli.md#tkr-serve):
```sh
uv run tkr serve
```
This requires a configured permanent runtime storage which can be set with `--config`.
You can create one by invoking
```python
from tierkreis.runtime import load_runtime_config

load_runtime_config(create=True)
```

## Usage

The visualizer provides plenty of information about the graphs in the system.
![visualizer overview](../_static/visualization/overview.png)

### General Functionality

The nodes in the graph can be freely moved by dragging them around the plane.
At the bottom left of the main view there are three control buttons from top to bottom:

- Centering the view
- Hiding the navigation bar
- Recalculating the graph layout
- Reset Local storage, sometimes graph changes are not updated correctly, clearing the storage and reloading resets the view
- Showing/Hiding all node ports

### Available Graphs

Available graphs are listed in the sidebar by their name.
Saved workflows without runs appear in the workflows table with a **View unrun
graph** button. This opens the workflow definition using the same graph view as
`visualize_graph`. Run-specific actions require a run and will fail for an
unrun graph.

### Node Types

The visualizer will show the different node types:
![node types](../_static/visualization/node_types.png)

- Constant nodes: squares with rounded corners and a double border.
- Input nodes: squares with rounded corners at the bottom, regular corners at the top and a double border.
- Output nodes: squares with rounded corners at the top, regular corners at the bottom and a double border.
- Conditional nodes: squares with strongly rounded corners and a regular border.
- Task nodes: Rectangles with rounded corners and a regular border.
- Map, Eval, Loop nodes: rectangles with rounded corners, a regular border and the expansion button. 

### Node Status

The node status is indicated by the border color of the nodes:

![node state example](../_static/visualization/node_states.png)

From left to right
- Yellow: Node is currently running
- White: Node has not been started yet
- Green: Node is finished
- Red: An error has occurred in the node (or one of its nested nodes)

### Ports & Values

Inputs and outputs of nodes are indicated by black circles (handles) on the node's border.
Inputs are at the top, outputs at the bottom.
Hovering a port will show the port name.
By using the control button, all ports can be shown simultaneously.
The values in a graph are only visible once the graph has run, indicated on the edges connecting a port.
Small values will be displayed, larger values are truncated with a `{}` symbol.
Hovering the symbol shows the entire value in json format.
The graph symbol indicates a value is a constant subgraph supplied as a nested graph.

Values can be downloaded as outputs from the [detail view](#detail-view).

### Nested Graphs

The higher order nodes `eval`, `map`, and `loop` can be expanded by pressing the `+` button.
This will show their nested structure.

![expanded nested graph](../_static/visualization/Expanded.png)
For `eval` nodes this will immediately be the nested graph;
For `map`/`loop` nodes this will show the individual elements/iterations which each contain their own subgraph.
For unrun graphs, this shows the statically available subgraph directly. A
subgraph supplied dynamically at runtime cannot be displayed until it is known.
To hide the graph again use the `-` button at the top right.
The other two buttons allow for resizing the bounding box and moving the node _with all its children_.

### Detail View

Detailed node information can be accessed by double-clicking a node.
By default this will show:
- Node Type
- Execution information: Start, End, Duration
- _Task nodes only_: Inputs with downloadable values
- Outputs with downloadable values
- Logs (for task nodes) or data entries
- A restart button for the node and its dependents

If an error has occurred on a node, error logs will be shown instead of node logs. 

![error logs](../_static/visualization/Debugging.png)
