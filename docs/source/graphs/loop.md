---
file_format: mystnb
kernelspec:
  name: python3
mystnb:
  execution_timeout: 300
---

# Loop: Iterating graphs

One way to perform iteration in Tierkreis is to use `Graph.loop`.
The first argument to `Graph.loop` is a graph that constitutes the loop body.
The second is the initial input to the loop.

## Graphs

### Bounded iteration

As an example to introduce the concepts, we create a bounded iteration that has additional inputs to configure the iteration.
The signature of the loop body is:

```{code-cell} ipython3
from typing import NamedTuple
from tierkreis.builder import Graph
from tierkreis.models import TKR

class LoopBodyInput(NamedTuple):
    i: TKR[int]
    value: TKR[int]
    step: TKR[int]
    bound: TKR[int]

class LoopBodyOutput(NamedTuple):
    i: TKR[int]
    value: TKR[int]
    should_continue: TKR[bool]

loop_body = Graph(LoopBodyInput, LoopBodyOutput)
```

The loop body input type consists of all the variables that we want the loop body to have access to.
This includes variables that the loop does not modify, like `step` and `bound`.
The loop body output type consists of the variables that the loop modifies
(in this case the counter `i` and the `value`)
plus a special boolean output called `should_continue` that tells the loop when to finish.

In our example the loop body increments the counter `i`,
adds `step` to the `value`
and checks if `i` has met the bound.

```{code-cell} ipython
from tierkreis.builtins import iadd, igt, rand_int

i = loop_body.task(iadd(loop_body.const(1), loop_body.inputs.i))
value = loop_body.task(iadd(loop_body.inputs.step, loop_body.inputs.value))
pred = loop_body.task(igt(loop_body.inputs.bound, i))
body1 = loop_body.finish_with_outputs(LoopBodyOutput(i=i, value=value, should_continue=pred))
```

The main graph constructs the initial values for the loop and uses `Graph.loop` to run the loop.

```{code-cell} ipython3
from tierkreis.models import EmptyModel

f = Graph(EmptyModel, TKR[int])
init = LoopBodyInput(f.const(0), f.const(0), f.const(2), f.const(10))
loop_output = f.loop(body1, init)
f.finish_with_outputs(loop_output.value)
```

### Tracking Outputs

We can also track intermediate values in a loop.
This is useful for tracking the intermediate values for validation or visualization.
For example, we could track the loss of a training loop.
We simply provide an additional name to the loop.

```{code-cell} ipython3
from tierkreis.models import EmptyModel

f = Graph(EmptyModel, TKR[int])
init = LoopBodyInput(f.const(0), f.const(0), f.const(2), f.const(10))
loop_output = f.loop(body1, init, "my_loop")
workflow = f.finish_with_outputs(loop_output.value)
```

We can refer to this name after execution.

### Repeat until success

In addition to bounded iteration, the `Graph.loop` method can also define a 'repeat until success' loop.
First we need to create the graph that constitutes the body of the loop.
As a toy example, we choose a random number between 0 and 10 inclusive and continue if it is less than 10.
```{info}
This behavior is consistent with `random.randint(0, 10)` and equivalent to `np.rand_int(0, 11)`.
```


```{code-cell} ipython3
from typing import NamedTuple

from tierkreis.builder import Graph
from tierkreis.builtins import iadd, igt, rand_int
from tierkreis.models import TKR


class LoopBodyInput(NamedTuple):
    i: TKR[int]


class LoopBodyOutput(NamedTuple):
    i: TKR[int]
    should_continue: TKR[bool]


body = Graph(LoopBodyInput, LoopBodyOutput)
i = body.task(iadd(body.const(1), body.inputs.i))
a = body.task(rand_int(body.const(0), body.const(10)))
pred = body.task(igt(body.const(10), a))
body = body.finish_with_outputs(LoopBodyOutput(i=i, should_continue=pred))
```

The main graph runs the loop and tells us the iteration on which we found success.

```{code-cell} ipython3
from tierkreis.models import EmptyModel

g = Graph(EmptyModel, TKR[int])
loop_output = g.loop(body, LoopBodyInput(g.const(0)))
rus_workflow = g.finish_with_outputs(loop_output.i)
```

## Execution

Since we still only use built-in functions, we execute the graph in the same way as before.

```{code-cell} ipython3
from tierkreis.runtime import new_in_memory

runtime = await new_in_memory()
with runtime:
    workflow_id = await runtime.save_workflow("Named loop", workflow)
    run_id = await runtime.start_new_run(workflow_id, {})
    await runtime.wait_for(run_id)
    print(await runtime.get_outputs(run_id))
    print(await runtime.get_loop_iterations(run_id, 0, "my_loop"))

    workflow_id = await runtime.save_workflow("Russian multiplication", rus_workflow)
    run_id = await runtime.start_new_run(workflow_id, {})
    await runtime.wait_for(run_id)
    print(await runtime.get_outputs(run_id))
```
