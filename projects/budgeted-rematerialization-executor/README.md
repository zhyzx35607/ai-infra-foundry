# Budgeted Rematerialization Executor

This project is a small CPU training executor that trades forward computation
for saved activations. It uses NumPy and has no framework or device runtime
dependency.

## Chain representation

`remat_executor.ops` represents a model as an ordered `Chain` of `Op` values.
The input is activation node `0`; operator `i` consumes node `i` and produces
node `i + 1`. The supported operations are:

- `Op("affine", weight=W, bias=b)` applies `x @ W + b` along the final input
  dimension. `W` has shape `(input_features, output_features)` and `bias` is
  optional.
- `Op("tanh")` and `Op("relu")` apply elementwise activations.
- `Op("residual_add", skip=j)` adds the sequential input to an earlier node
  `j`. The selected node must have the same shape as the sequential input.

Each operation has a direct vector-Jacobian rule. Affine operations produce
weight and optional bias gradients; residual-add sends gradient contributions
to both of its inputs. `store_all` is the reference implementation and keeps
all forward activations for ordinary reverse-mode backpropagation.

## Scheduling and accounting

The rematerialized executor first streams a forward pass and takes owned
checkpoints for historical residual operands. During backward it recursively
splits operator intervals, recomputes the midpoint activation from the left
boundary, saves it while the right interval is processed, and releases it
before processing the left interval. When the remaining budget cannot hold a
split checkpoint, the interval is handled by replaying forward work for each
backward step. Both paths execute an explicit schedule of save, recompute,
backward, and release actions. The reported recomputation count includes
operator forwards run during backward, not the initial forward pass.

The byte budget applies to owned, retained activation checkpoints. The runtime
tracks each checkpoint's exact NumPy `nbytes`, each owner, current usage, and
peak usage. Caller-owned input node `0`, model parameters and parameter-gradient
outputs, the scalar objective, and replay temporaries are outside this saved
activation budget. The result's `fixed_scratch_bytes` reports the executor's
chain-shaped scratch envelope: one cotangent slot per activation node, one
maximum-sized cotangent work slot, and two maximum-sized activation work slots.
NumPy operator-local temporary arrays are short-lived execution scratch as
well, so this is not a cap on total process memory. A residual operand that
must remain available through replay is an owned checkpoint and is counted. If
mandatory residual checkpoints alone cannot fit, execution rejects the budget
with a clear error. Optional interval checkpoints are only saved when they
fit, so a smaller feasible budget causes more recomputation rather than an
overrun.

## Verification and benchmark

Run from this directory:

```sh
python -m compileall -q remat_executor
python -m remat_executor.verify --seed 52 --chains 100
python -m remat_executor.verify --budget-sweep --finite-difference --json
```

The verifier compares parameter gradients and one-step updates against
store-all backpropagation (relative agreement tolerance `1e-6`), checks
finite-difference gradients (declared relative tolerance `2e-5`), and asserts
that accepted runs stay within their saved-activation budgets. It reports
actual peak saved bytes, recomputed forward operator count, and elapsed time.
The budget sweep includes infeasible cases and confirms they are rejected.
