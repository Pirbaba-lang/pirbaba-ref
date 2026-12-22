# Corpus probes (not in the differential compare set)

Shapes whose expected behaviour is justified by `LANGUAGE.md` but
which may diverge on released Pirbaba 0.12.0 (the spec tree also
describes 0.13-dev work), or where the reference model is known to
differ from the product. The `compare` subcommand only reads
`corpus/`, so nothing here affects CI differential counts. Each
file's header states the expectation and why it is a probe; move a
probe into `corpus/` only after its behaviour is measured against a
released Pirbaba.

| File | Shape | Expected (LANGUAGE.md) |
|---|---|---|
| `probe_select_cancel_drop.prr` | select2 ready-vs-yield, cancel_task sentinel, drop-cancel | run exit=42 stdout="task\n" |
| `probe_yield_interleave.prr` | two spawned tasks yielding | exit=42; product stdout order expected a1 b1 a2 b2, reference prints a1 b1 b2 a2 (scheduling limit) |
| `probe_sleep_yield_values.prr` | yield_task()=0, sleep_task(ms)=ms | run exit=42 |
| `probe_module_cycle_main.prr` (+ `probe_cycle_a/b.prr`) | import cycle | run exit=42 (cycle-safe splice) |
| `probe_module_collision_main.prr` (+ helper) | spliced name collision | reference rejects (duplicate); product shadows, may run |
| `probe_block_on_in_async.prr` | block_on inside async fn | reference rejects; spec does not state this explicitly |
| `probe_dyn_supertrait.prr` | &dyn Sub -> &dyn Super coercion | run exit=42 |
# Corpus probes (uncertain std semantics)

Shapes whose semantics are **not** settled by `LANGUAGE.md` /
`std/README.md`. They are deliberately outside `corpus/` so the CI
differential run against released Pirbaba stays meaningful: run a
probe through released Pirbaba by hand, record the answer in
`docs/STD_FIDELITY.md`, then promote it into `corpus/` with an
`// expect:` line. The reference behaviour stated in each file is the
current stub choice, not oracle truth.
