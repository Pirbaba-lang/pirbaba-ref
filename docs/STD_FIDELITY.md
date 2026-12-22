# Std fidelity table (Phase 2, worker A2)

How faithfully `pirbaba-ref` models the Pirbaba std surface, per
function. Source of truth for signatures/semantics: `LANGUAGE.md`
and `std/README.md` in the Pirbaba tree (documented behaviour only).
The machine-readable copy is `src/stdmodel.rs`; checker and
interpreter share it, so they cannot disagree about arity, return
shape, or fidelity class. Bangla/Banglish spellings canonicalise to
the English name (1:1:1) for every modelled function with documented
mirrors.

Classes:

- **real** — semantics modelled faithfully for the documented subset.
- **stub** — deterministic approximation with a stated limit. A stub
  may diverge from released Pirbaba only in the stated way; corpus
  cases avoid asserting the uncertain part, and `corpus-probes/`
  carries the distinguishing program.
- **diagnostic** — recognised std name the reference does not model.
  The checker rejects it with an explicit `not modelled` diagnostic
  and the interpreter traps if reached unchecked. Never a silent
  wrong answer, never a panic.

Not in documented std, therefore **not invented** here (checker
rejects them as unknown, like Pirbaba): `Vec` insert/remove/contains/
sort/join, `String` split/trim/replace/starts_with, a `Set` type,
math `min`/`max`. Collections are `Vec<T>` and `Map<K, V>` (scalar
keys i64/bool; struct values via the `_ref` move API).

## io / builtins

| Function | Class | Notes |
|---|---|---|
| print/println, print_i64/println_i64 | real | returns bytes written |
| eprint/eprintln, eprint_i64/eprintln_i64 | stub | captured into the same stdout buffer; stderr split not modelled |
| print_f64/println_f64 | stub | fixed 6 decimals, scientific outside 0.0001..1e12; NaN/inf spelling and scientific digits are probe items |
| parse_f64 | stub | naive decimal; rejects inf/nan/hex spellings; exact grammar/rounding unprobed |
| print_bool/println_bool, parse_i64, str_len, string_push | stub | Phase 1 legacy names, no documented std counterpart; kept running, not oracle truth |
| panic, cast, wrapping_*, checked_*, char_code/of/from_code, f64_bits/bits_f64, tzcnt, popcnt | real | char_of traps on invalid codepoint; wrapping shifts mask count to 6 bits |
| f32_bits | real | value held as f64, rounded to f32 first |
| bits_f32 | stub | result widened back to f64 (no distinct f32 value yet) |
| forget | stub | drop suppression is a no-op (drops not executed) |
| argc/arg | stub | deterministic argc = 0, arg = "" (host argv never read) |

## Vec / String / Map / Box / Cell

| Function | Class | Notes |
|---|---|---|
| vec_new/init/len/get/at/set/pop/clear/free | real | get/pop return Option; at traps OOB; set returns bool |
| vec_push, vec_push_ref | stub | i64 result undocumented (examples never assert it); returns 0, probe filed |
| vec_slice/vec_slice_mut | stub | shared element cells, length snapshot; pushes after slicing not visible |
| vec_get_ref/set_ref/pop_ref | real | move semantics: source/slot zeroed (modelled as i64 0) |
| string_new/init/len/as_str/slice/push_str/push_byte/push_char/byte/byte_at/eq_str/clear/free/pop_byte | real | String is bytes; invalid UTF-8 preserved; byte_at traps OOB |
| string_char_count/char_at, str_char_count/char_at | real | invalid byte = one U+FFFD, advancing one byte (documented) |
| string_utf8_valid/str_utf8_valid | real | strict UTF-8 check over bytes |
| print_string/println_string | real | returns bytes written (+1 for newline) |
| string_truncate | stub | truncates; i64 result undocumented, returns 0, probe filed |
| string_append_range | diagnostic | only the (dst, src, ...) head is documented; probe filed |
| map_new/init/len/get/contains/put/remove/clear/free | real | overwrite replaces; remove returns was-present; bool/i64 keys never collide |
| map_put_ref/map_get_ref | real | put_ref zeroes source; get_ref consumes/removes the entry |
| box_new/init/get/set/free | real | i64 only; get on empty = None. box_set on empty returns false (stub detail, probe filed) |
| cell_new/get/set | real | set returns 0 (i64 result undocumented) |
| pin_mut/pin_get_mut/pin_as_ref/pin_box_new/pin_box_get, phantom_* | stub | identity model; Unpin/variance checking not modelled |

## math

Domain errors return NaN, never trap (module contract). No min/max
exist in documented std.

| Function | Class | Notes |
|---|---|---|
| math_nan/pi/e/abs/floor/ceil/sqrt | real | sqrt(negative) = NaN; floor/ceil exact for corpus magnitudes |
| math_exp/ln/log10/pow/sin/cos/tan/atan/asin/acos | stub | Rust libm vs Pirbaba series approximations: last-ULP differences possible; ln/log10 of x <= 0 forced to NaN per contract |
| math_fact | stub | exact for non-negative integers <= 170; NaN elsewhere (domain unprobed) |

`math_nan` has no documented Bangla/Banglish mirror; none invented.

## env / file

Environment is a **deterministic test environment**: empty base plus
the process-local overlay maintained by env_set/env_remove. Host
environ is never read, so reference runs are reproducible and cannot
leak host values. Consequence: absolute env_count/env_vars/home_dir
results differ from a real Pirbaba process by design; corpus asserts
only overlay deltas.

| Function | Class | Notes |
|---|---|---|
| env_set/env_remove/env_overlay_state | real | name validation (non-empty, no `=`/NUL); remove returns was-present; overlay state 0/1/2 as documented |
| env_get/env_has/env_count/home_dir | stub | overlay only (empty base); env_get replaces out on hit, leaves it on miss (miss behaviour unprobed) |
| env_vars | stub | appends sorted NAME=value overlay entries, Ok = count appended; order/append-vs-replace/Ok unprobed |
| env_generation | stub | bumps on successful set/remove; starts at 0 (initial value unprobed) |
| temp_dir | stub | TMPDIR from overlay, else `/tmp` |
| is_terminal/stdin/stdout/stderr_is_terminal, terminal_width/height | stub | always false / 0 (captured output is not a tty) |
| env_get_ptr/env_has_ptr/env_overlay_state_ptr | diagnostic | raw-pointer name form not modelled |
| file_write/file_exists/file_remove | real | real filesystem; Ok = bytes written, Err = negative errno |
| file_read | stub | real filesystem, Ok = bytes read, Err = negative errno; appends to out (append-vs-replace undocumented, probe filed) |
| file_write_bytes | diagnostic | raw pointer/length form not modelled |

## unicode

| Function | Class | Notes |
|---|---|---|
| unicode_version, unicode_utf8_len | real | `"15.0.0"`; invalid codepoint length 0 |
| unicode_is_alpha/digit/alnum/space/upper/lower/mark/word | stub | Rust char data + Nd/mark range approximations vs documented Unicode 15.0.0 tables; Bangla letters/digits/marks covered |
| unicode_to_lower/to_upper, string_/str_lowercase/uppercase | stub | simple 1:1 mapping, multi-char folds unchanged (documented); dst cleared first; table version may differ in corners |

## Diagnostic families (recognised, not modelled)

Any call whose name carries one of these prefixes (and is not
shadowed by a user definition) rejects in the checker with
`std function ... is not modelled in pirbaba-ref Phase 2
(diagnostic stub, see docs/STD_FIDELITY.md)` and traps identically
in the interpreter: `tcp_ udp_ dns_ tls_ ipv4_ ipv6_ ws_ websocket_
http_ https_` (+ Bangla mirrors), `json_ jeson_ জেসন_`, `sqlite_
এসকিউলাইট_`, `regex_ regeks_ রেজেক্স_`, `thread_ atomic_ mutex_
channel_`, `process_ child_ prokriya_ shontan_ প্রক্রিয়া_ সন্তান_
সুতা_ suta_`, `dir_ path_ args_ arg_ signal_ memchr_ file_info
file_reader_ file_map_ stat_`, `std_alloc std_free std_extend`,
`dl_ sha ed25519_ crypto_`, `iter_ range_iter vec_iter`, and the
raw-pointer/unsafe builtins (`syscall* load8/store8 load64/store64
str_ptr memcpy atomic_* fn_addr/fn_code/fn_env call_ptr* cpu_pause
fence runtime_cell clone_thread ref_addr memchr_simd simd_memchr
drop_in_place type_words`).

JSON, regex, HTTP, SQLite, net/TLS and threads are therefore
explicit diagnostics in Phase 2, not silent stubs: modelling any of
them honestly (leftmost-longest regex spans, naive-float JSON,
verified TLS, SQLite file format) is its own phase. Prefix matching
can only over-recognise a typo into the same diagnostic rejection;
it can never produce a wrong run. Internal `*_i_*` std helpers are
not public surface and stay unknown names.
