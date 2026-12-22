# Differential-test corpus

Fresh small Pirbaba programs for differential testing the Rust reference
compiler (oracle) against released Pirbaba 0.12.0. Each program is
self-contained; `main`/`mul`/`মূল` returns an i64 exit code, and std
programs additionally print. The first line of every `.prr` file states
its expectation: `// expect: run exit=N` (plus `stdout="..."` when it
prints), `// expect: reject` (compile error expected from both
compilers), or `// expect: contrast` (segfault-contrast case: the
reference must not crash — clean accept or clean reject — while
released Pirbaba 0.12.0 may segfault).

Counts: 65 programs — 48 accept+run, 15 reject, 2 segfault-contrast.
(`module_helper.prr` is a splice fixture, not a case; `compare`
skips `*_helper.prr`.) Uncertain semantics live in
`../corpus-probes/` instead.

| File | Category | Expectation |
|---|---|---|
| `01_arithmetic.prr` | accept+run core: arithmetic, precedence, compound assign | run exit=40 |
| `02_while_loop.prr` | accept+run core: while loop | run exit=210 |
| `03_recursion.prr` | accept+run core: recursion | run exit=120 |
| `04_if_else_chain.prr` | accept+run core: if / else-if / else | run exit=41 |
| `05_bool_logic.prr` | accept+run core: bool logic, short-circuit && / || | run exit=42 |
| `06_strings_print.prr` | accept+run std: println / print strings | run exit=6 stdout="corpus strings\nno-newline end\n" |
| `07_arrays.prr` | accept+run core: arrays, index, mutate, repeat literal | run exit=67 |
| `08_structs_methods.prr` | accept+run core: struct + inherent impl methods (&self / &mut self) | run exit=42 |
| `09_enums_match.prr` | accept+run core: enum payload + exhaustive match | run exit=42 |
| `10_option_question.prr` | accept+run core: Option + ? propagation | run exit=42 |
| `11_result_question.prr` | accept+run core: Result + ? propagation, Err path | run exit=42 |
| `12_generics_basic.prr` | accept+run core: generic fn, turbofish + inference | run exit=42 |
| `13_banglish_program.prr` | accept+run core: Banglish program (kaj/mul/dhoro/jotokkhon/jodi/ferot) | run exit=42 |
| `14_bangla_program.prr` | accept+run core: Bangla program (কাজ/মূল/ধরো/যতক্ষণ/যদি/ফেরত, Bangla digits) | run exit=42 |
| `15_mixed_language.prr` | accept+run core: mixed English/Banglish/Bangla keywords in one file | run exit=42 |
| `16_f64_arithmetic.prr` | accept+run core: f64 arithmetic, compare, cast::<i64> | run exit=42 |
| `17_bitwise_shifts.prr` | accept+run core: bitwise & \| ^ and shifts << >> | run exit=42 |
| `18_defer_order.prr` | accept+run std: defer runs on return, after body prints | run exit=18 stdout="main body\ndeferred\n" |
| `19_closures_basic.prr` | accept+run core: closure literals as fn(i64) -> i64 values | run exit=42 |
| `20_references_borrow.prr` | accept+run core: & / &mut references, deref assign/read | run exit=42 |
| `21_str_len.prr` | accept+run core: &str parameter, .len() | run exit=42 |
| `22_tuples.prr` | accept+run core: tuple literal + destructuring let | run exit=42 |
| `23_match_wildcard.prr` | accept+run core: match wildcard _ arm | run exit=42 |
| `24_nested_loops.prr` | accept+run core: nested while, break, continue | run exit=42 |
| `25_vec_std.prr` | accept+run std: Vec<i64> push/get/len/free | run exit=42 |
| `26_print_i64_std.prr` | accept+run std: println_i64 / print_i64 | run exit=26 stdout="123\n7 done\n" |
| `27_reject_type_mismatch.prr` | reject: type mismatch (bool into i64) | reject |
| `28_reject_immutable_assign.prr` | reject: assignment to immutable binding | reject |
| `29_reject_use_after_move.prr` | reject: use-after-move of struct | reject |
| `30_reject_borrow_conflict.prr` | reject: &mut borrow while shared borrow still live | reject |
| `31_reject_unknown_name.prr` | reject: unknown name | reject |
| `32_reject_wrong_arg_count.prr` | reject: wrong argument count | reject |
| `33_reject_nonexhaustive_match.prr` | reject: non-exhaustive match | reject |
| `34_reject_reserved_binding.prr` | reject: reserved word (let) as binding name | reject |
| `37_match_wildcard_single.prr` | accept+run core: single qualified-pattern match + wildcard | run exit=42 |
| `38_match_two_no_wildcard.prr` | accept+run core: two qualified-pattern matches, no wildcard | run exit=42 |
| `39_vec_depth.prr` | accept+run std: Vec set/at/pop/clear, OOB set/pop | run exit=42 |
| `40_map_box.prr` | accept+run std: Map put/get/contains/remove/len (i64 + bool keys), Box init/get/set | run exit=42 |
| `41_string_depth.prr` | accept+run std: String push_byte/push_char/byte/char_count/char_at/eq/pop_byte/clear | run exit=42 |
| `42_math_std.prr` | accept+run std: math sqrt/pow/abs/floor/ceil/pi/e/fact, NaN domain | run exit=42 |
| `43_env_overlay.prr` | accept+run std: env set/get/has/remove/count delta (overlay) | run exit=42 |
| `44_banglish_std.prr` | accept+run std: Banglish std spellings (vektor/manchitro/gonit) | run exit=42 |
| `45_file_roundtrip.prr` | accept+run std: file write/exists/read/remove, Err on missing | run exit=42 |
| `46_unicode_std.prr` | accept+run std: unicode classify/case/utf8_len/version, str lower/upper | run exit=42 |
| `ref1_same_var_twice.prr` | REF-1 probe: same enum var matched twice, qualified patterns | run exit=42 |
| `ref1_two_types.prr` | REF-1 probe: two enum types, one qualified match each | run exit=42 |
| `ref1_match_expr.prr` | REF-1 probe: match as value expression twice, qualified patterns | run exit=42 |
| `ref1_second_in_fn.prr` | REF-1 probe: second qualified match inside helper fn | run exit=42 |
| `segfault_cl30_macro.prr` | contrast CL30: macro body with let + use std; reference must not crash (clean accept exit=7 or clean reject); Pirbaba 0.12.0 may segfault | contrast |
| `segfault_cl48_outparam.prr` | contrast CL48: &mut out-parameter *p = v; reference must not crash (expected clean run exit=42); Pirbaba 0.12.0 may segfault | contrast |
| `54_async_block_on.prr` | accept+run async: async fn, await ready_task, Future + spawn_task/Task, block_on | run exit=42 |
| `55_async_lazy_spawn.prr` | accept+run async: spawned task body runs only when driven (stdout order) | run exit=42 stdout="main\ntask\n" |
| `56_dyn_dispatch.prr` | accept+run dyn: &dyn Shape coercion + dispatch, &mut dyn grow | run exit=42 |
| `57_module_splice.prr` | accept+run modules: sibling splice (`module_helper.prr` fixture, skipped by compare) | run exit=42 |
| `58_async_banglish.prr` | accept+run async Banglish: ekshathe/opekkha/prostut/chaliye_dao/dol_chalu, Bhabishyat/KajDol | run exit=42 |
| `59_dyn_banglish.prr` | accept+run dyn Banglish: &choloman Akar, &bodlano choloman | run exit=42 |
| `60_reject_await_outside_async.prr` | reject: await in a sync fn | reject |
| `61_reject_dyn_no_impl.prr` | reject: &dyn coercion without a trait impl | reject |
| `62_reject_bare_dyn.prr` | reject: bare `dyn Shape` type | reject |
| `63_reject_missing_module.prr` | reject: use of a missing module | reject |
| `64_reject_async_non_scalar.prr` | reject: async fn with a reference parameter | reject |
| `65_reject_borrow_across_await.prr` | reject: borrow live across await, used afterwards | reject |
| `66_reject_dyn_mut_method_on_shared.prr` | reject: &mut self method through &dyn | reject |
| `67_module_alias.prr` | accept+run modules: `use module_helper as h;` + `use module_helper::helper_add as jog;` | run exit=42 |
| `68_async_bangla.prr` | accept+run async Bangla: একসাথে/অপেক্ষা/প্রস্তুত/চালিয়ে_দাও/দল_চালু, ভবিষ্যৎ/কাজদল | run exit=42 |

Cases 54–68 (Phase 2 A1) are grounded in `LANGUAGE.md` sections 6,
the `&dyn Trait` rules, and 8a, plus the shipped
`async_{en,banglish,bn}.prr` / `dyn_{en,banglish,bn}.prr` examples.
Select/cancel/drop-cancel, sleep/yield values, yield interleaving
order, module cycles/collisions, and supertrait dyn coercion live in
`../corpus-probes/` until measured against released Pirbaba, because
those shapes may postdate 0.12.0 or the reference scheduling model is
known to differ. See `../docs/ASYNC_DYN_MODULES.md`.
