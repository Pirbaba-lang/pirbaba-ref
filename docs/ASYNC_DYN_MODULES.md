# Async, dyn, and module splicing — reference model (Phase 2, worker A1)

What the reference implements, and where it honestly differs from
the product. Spec source: `LANGUAGE.md` sections 6 (modules), the
`&dyn Trait` rules, and 8a (async/await). Shipped examples
`async_{en,banglish,bn}.prr` and `dyn_{en,banglish,bn}.prr` are the
grounding for corpus cases 39–44 and 53.

## Async

- `async fn` (all spellings): at most 6 scalar parameters, scalar
  (or unit) return, not generic/method/trait/unsafe/inline, no
  `async main`, body required. Calling it is lazy: arguments are
  copied into a `Future<T>` value; the body runs only when driven.
- `await expr` (async fns only, not in closures or `defer`)
  consumes `Future<T>`/`Task<T>` and yields `T`. A borrow held by a
  variable still mentioned later is live across `await` and
  rejected; borrow liveness is statement-granularity last-use, so a
  borrow whose holder is never mentioned again is released before
  the await (NLL-shaped, no CFG joins).
- `block_on` (sync only — rejected inside async fns; the spec does
  not state this explicitly, see
  `corpus-probes/probe_block_on_in_async.prr`), `spawn_task`,
  `ready_task`, `sleep_task`, `yield_task`, `cancel_task`,
  `select2/3/4`, `forget`, all trilingual. `Future`/`Task` are
  non-Copy; they cannot be fields, payloads, generic arguments, or
  behind references.
- Scheduling model (deterministic, documented divergence):
  `spawn_task` enqueues FIFO; spawned tasks run only at drive
  points (`block_on`, `await` on a task, `await yield_task()` /
  `sleep_task(..)`, select rounds), each depth-first to completion
  or its next drive point. The product is a stackless ready-queue
  round-robin, so exact interleaving at yield points can differ:
  `corpus-probes/probe_yield_interleave.prr` prints a1 b1 b2 a2 in
  the reference where round-robin gives a1 b1 a2 b2. Values and
  laziness/ordering at drive points match; stdout order across
  yielding tasks is the known gap.
- `sleep_task` is virtual time: it drains ready tasks, never
  blocks, returns its milliseconds. Timer ordering between
  multiple sleeps is modelled only inside select (shortest first).
- Cancellation: `cancel_task` returns 1/0, never consumes; a
  cancelled task is never polled again and `await`/`block_on` on
  it yields the all-ones sentinel (`-1`, `true` for bool, NaN bits
  for f64). Deep cancellation follows the currently awaited child
  task and select arms. Dropping a `Task`/select-future let-local
  (scope exit, shadowing, overwrite assignment) cancels it unless
  moved out or `forget`-detached. A task cancelled while running
  (from another task at a drive point) unwinds at its next
  suspension point; `defer`s on that path still run, which the
  product leaves unspecified. Parameters/temporaries holding a
  Future/Task do not drop-cancel.
- Select: arms polled in order, earliest Ready wins, losers
  deep-cancelled. Advance order when nothing is ready: yield arms
  wake, one ready spawned task runs, an async-call/nested-select
  arm is driven eagerly (limit: an arm that would suspend in the
  product runs to completion and can win over a later arm the
  product would wake first), then the shortest sleep expires.
- A task that can never be woken traps (exit 101) instead of
  hanging. A trap inside a spawned task propagates to the driver.

## Dyn

- `&dyn Trait` / `&mut dyn Trait` only; bare `dyn`, dyn fields,
  payloads, and generic arguments are rejected. Object safety is
  enforced through supertraits: no associated types, generic
  methods, associated functions, or by-value `self` methods.
- Coercion from `&T`/`&mut T` at let/assignment/argument/return
  with a conformance check (`T` must implement the trait, directly
  or via a subtrait impl); `&mut dyn` requires `&mut T`;
  `&dyn Sub` coerces to `&dyn Super`. Impl completeness and the
  supertrait-impl requirement are checked.
- Dispatch is by (trait, concrete type) vtable lookup through
  supertraits with trait-default fallback, so an inherent method
  with the same name does not shadow the trait method through dyn.
  `&mut self` methods require a `&mut dyn` receiver; field access
  on a dyn value is rejected.
- Limits: dyn inside fn-pointer types is rejected; a dyn value
  behind another reference (`&&dyn`) checks permissively.

## Modules

- Splice imports with dedup by canonical path and cycle cutting
  (each file once; a cycle is not an error). Nested imports resolve
  relative to the importing file; search order is importing dir,
  importing dir/std, cwd/std, importing dir/../std, then
  `vendor/<name>/src/lib.prr`. Depth <= 16, files <= 256, module
  <= 1 MiB. Missing module is a located error.
- `use std;` / `use std::...;` resolve to the reference stub std
  surface, never the product std tree.
- `use helper as h;` binds a namespace alias (`h::name`, bare `h`
  is an error; duplicate/reserved/colliding aliases are errors).
  `use helper::item as x;` / `use item as x;` rename by AST
  rewriting after the splice; the rewrite is scope-blind and also
  rewrites original-name references, so both spellings are
  accepted where the product's textual substitution may accept
  only the alias.
- Name collisions across spliced files are diagnosed as duplicate
  declarations. The product resolves collisions by shadowing
  order; the reference is deliberately stricter so collisions
  surface for classification
  (`corpus-probes/probe_module_collision_main.prr`).
- Checker diagnostics after splicing carry the spliced file's line
  numbers but not per-item file origins; parse and missing-module
  errors name the module file. Macro definitions captured while
  splicing are visible regardless of use order.
- `check_source` (text without a file) diagnoses non-std imports;
  `check_file` / the CLI splice relative to the entry file.
  Corpus splice fixtures are named `*_helper.prr` and skipped by
  `compare`.
