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

Counts: 36 programs — 26 accept+run, 8 reject, 2 segfault-contrast.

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
| `segfault_cl30_macro.prr` | contrast CL30: macro body with let + use std; reference must not crash (clean accept exit=7 or clean reject); Pirbaba 0.12.0 may segfault | contrast |
| `segfault_cl48_outparam.prr` | contrast CL48: &mut out-parameter *p = v; reference must not crash (expected clean run exit=42); Pirbaba 0.12.0 may segfault | contrast |
