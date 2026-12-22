# Pirbaba specification notes for the Rust reference compiler

Status: working notes, 2026-12-22. This document summarises the Pirbaba
language **as implemented**, for use by `pirbaba-ref`, a Rust reference
compiler whose role is oracle and verifier: differential comparison
against the released Pirbaba compiler, contrast on known segfault-class
cases, and independent verification of borrow certificates. The
assembly-written, self-hosting compiler in `~/workspace/pirba` remains
the product. Nothing here changes the language, and nothing here is a
second normative specification.

## 0. Sources, versions, and how to read this document

Primary source: `~/workspace/pirba/LANGUAGE.md` (1875 lines, read in
full for these notes), skimmed against `~/workspace/pirba/examples/*.prr`
(27 files: array, async, dyn, fib, generic, std, struct, target, thread,
each in English, Banglish, and Bangla) and `~/workspace/pirba/std/README.md`.

Version facts that govern everything below:

- `LANGUAGE.md` is a **freeze draft, not ratified**. Its own header says
  it becomes normative only when the project owner ratifies it, and that
  where it and the test suite disagree, the test suite is the evidence
  and the document is the bug. The 1.0 gate verdict is NOT_READY.
- `LANGUAGE.md` describes **v0.13.0-dev** (the working tree `VERSION`
  file also reads `0.13.0-dev`). The **released** compiler is **0.12.0**.
  A feature described in `LANGUAGE.md` is therefore not automatically a
  feature of the released compiler the reference will be diffed against.
  Section 13 lists the known 0.13-dev-only items; the uncomfortable
  truth is that most individual features in the document carry no
  version tag at all (see ambiguity A2).
- There are **two product compilers** (stage0 assembly seed, stage1
  self-hosted) and the document claims most behaviour for both, 1:1:1.
  The reference is a third implementation; a three-way disagreement is
  a finding to report, not something to silently resolve in favour of
  any one side.
- Design charter, non-negotiable: English = Bangla script = Banglish
  **1:1:1** for every keyword, type, builtin, diagnostic, and CLI
  command; fast as C; memory-safe as Rust (ownership/borrow, no null,
  bounds-checked, explicit `unsafe`); compile time fast as Go;
  assembly bootstrap seed, self-hosting endgame. The reference compiler
  is exempt from the speed bars (it is an oracle, not the product) but
  not from the trilingual surface: it must accept all three spellings
  everywhere the product does, and its diagnostics should follow the
  same trilingual shape (section 11).

Markers used below:

- **[Phase 1]** — in the proposed reference core subset (section 12).
- **[Later]** — real language surface, deliberately not in Phase 1.
- **[0.13-dev]** — described in `LANGUAGE.md` but known or suspected to
  postdate the 0.12.0 release; verify against the released binary
  before treating as oracle truth.
- **[Ambiguous]** — the document does not settle it; collected again in
  section 14.

## 1. Source text

- Files use extension `.prr`, UTF-8. **[Phase 1]** Identifiers may be
  ASCII (`A-Za-z0-9_`) or Bangla; the rule as written is that **any
  codepoint >= 128 is an identifier character**. That is broader than
  "Bangla letters": combining marks, other scripts, and symbols above
  ASCII all lex as identifier characters. **[Ambiguous]** Whether an
  identifier may *start* with a digit-like or combining codepoint, and
  whether any Unicode normalisation is applied before comparison, is
  not stated. The examples use ordinary Bangla words as identifiers
  (for example a parameter named with Bangla letters in `fib_bn.prr`).
- Integer literals are decimal digits, ASCII (`42`), Bangla, or mixed.
  No hex/octal/binary literal form is documented for the language
  itself (hex appears only inside SQL text in std SQLite), and no
  digit-separator form is documented. **[Ambiguous]** whether `0x..`
  or `1_000` lex as literals, identifiers, or errors is undocumented;
  the reference should reject cleanly and record the product behaviour
  as a differential case rather than guess.
- Integer literal range is **position-dependent**: `0 ..= i64::MAX`
  generally, extended to `u64::MAX` in a `u64`/`usize`-typed position
  (let/assignment/argument/return/field/element with that expected
  type). Out of range for its position is a compile error in all three
  languages. `i64::MIN` is written `0 - 9223372036854775807 - 1`.
  **[Phase 1]** This means literal checking needs the expected type;
  a purely syntactic range check is wrong in both directions.
- String literals `"..."`, escapes `\n \t \r \0 \\ \" \' \e` (ESC,
  byte 27), `\xHH` (one byte), `\u{...}` (UTF-8 encoded scalar).
  Unknown/invalid escapes are a compile error. Type is `&str`, a fat
  pointer (ptr+len); `.len()` is the byte length. String literals are
  NUL-terminated in the emitted image, which is what makes
  `cast::<*const u8>(str_ptr(s))` usable as a C string. **[Ambiguous]**
  `\xHH` can produce bytes that are not valid UTF-8 inside a `&str`;
  the document does not state a validity invariant for `&str`, and std
  has an explicit `str_utf8_valid` check, implying invalid `&str`
  values exist. The reference must treat `&str` as bytes, not as Rust
  `str`, internally.
- Char literals `'a'`, with the same escape set; one Unicode scalar
  value; multi-scalar, surrogate, and out-of-range literals reject.
- Comments: `//` line and `/* ... */` block. **[Ambiguous]** Block
  comment nesting is not stated. Doc comments `//!` and `///` exist
  for the `doc` tool; they are comments to the compiler proper.
- Every keyword has three spellings, freely mixable in one file. The
  examples confirm the same program in three spellings, and mixing is
  explicitly allowed, so the lexer maps all three spellings to one
  token kind. **[Phase 1]**

### 1.1 Trilingual keyword table

Reproduced from `LANGUAGE.md` section 1, regrouped only for layout.
This table is the contract; where later sections use spellings not in
this table, that is flagged in section 14.

| English | Banglish | Bangla | English | Banglish | Bangla |
|---|---|---|---|---|---|
| fn | kaj | কাজ | struct | kathamo | কাঠামো |
| let | dhoro | ধরো | enum | talika | তালিকা |
| return | ferot | ফেরত | match | milao | মেলাও |
| if | jodi | যদি | trait | gun | গুণ |
| else | nahole | নাহলে | impl | bastobayon | বাস্তবায়ন |
| while | jotokkhon | যতক্ষণ | for | jonno | জন্য |
| true | sotto | সত্য | self | ami | আমি |
| false | mittha | মিথ্যা | Self | nije | নিজে |
| mut | bodlano | বদলানো | unsafe | onirapod | অনিরাপদ |
| main | mul | মূল | defer | sheshe_koro | শেষে_করো |
| i64 | songkhya | সংখ্যা | mod | module | মডিউল |
| f64 | doshomik64 | দশমিক৬৪ | use | byabohar | ব্যবহার |
| bool | bul | বুল | type | prokar | প্রকার |
| priv | gopon | গোপন | inline | shorashori | সরাসরি |
| const | sthir | স্থির | dyn | choloman | চলমান |
| str | lekha | লেখা | decl | ghoshona | ঘোষণা |
| Option | bikolpo | বিকল্প | len | doirgho | দৈর্ঘ্য |
| Some | kichu | কিছু | break | thamo | থামো |
| None | nei | নেই | async | ekshathe | একসাথে |
| Result | folafol | ফলাফল | await | opekkha | অপেক্ষা |
| Ok | thik | ঠিক | Future | Bhabishyat | ভবিষ্যৎ |
| Err | bhul | ভুল | Task | KajDol | কাজদল |
| block_on | chaliye_dao | চালিয়ে_দাও | spawn_task | dol_chalu | দল_চালু |
| ready_task | prostut | প্রস্তুত | sleep_task | ghumo | ঘুমো |
| yield_task | chharo | ছাড়ো | continue | choluk | চলুক |
| cancel_task | kaj_batil | কাজ_বাতিল | select2 | bachai2 | বাছাই২ |
| select3 | bachai3 | বাছাই৩ | select4 | bachai4 | বাছাই৪ |
| pub | prokashyo | প্রকাশ্য | macro | makro | ম্যাক্রো |
| macro_rules | makro_niom | ম্যাক্রো_নিয়ম | derive | udbhuto | উদ্ভূত |
| Clone | Klon | ক্লোন | PartialEq | AngshikSoman | আংশিকসমান |
| Debug | Dibag | ডিবাগ | cfg | shorto | শর্ত |
| as | hisebe | হিসেবে | allow | anumoti | অনুমতি |
| not | na | না | all | shob | সব |
| any | jekono | যেকোনো | target_os | lokkho_os | লক্ষ্য_ওএস |
| target_arch | lokkho_sthapotto | লক্ষ্য_স্থাপত্য | target_family | lokkho_poribar | লক্ষ্য_পরিবার |
| debug_assertions | truti_jachai | ত্রুটি_যাচাই | test | porikkha | পরীক্ষা |
| feature | baisishtya | বৈশিষ্ট্য | panic | panik | প্যানিক |
| catch_unwind | panik_dhoro | প্যানিক_ধরো | move | sorano | সরানো |

Notes on the table itself:

- Sized scalar types have their own triples, given in section 2 of
  `LANGUAGE.md` rather than the table: `i8/i16/i32` =
  `songkhya8/16/32` = `সংখ্যা৮/১৬/৩২`; `u8/u16/u32/u64` =
  `osongkhya8/16/32/64` = `অসংখ্যা৮/১৬/৩২/৬৪`; `usize` =
  `akarsongkhya` = `আকারসংখ্যা`; `isize` = `chinhoakarsongkhya` =
  `চিহ্নআকারসংখ্যা`; `f32` = `doshomik32` = `দশমিক৩২`; `char` =
  `akkhor` = `অক্ষর`. SIMD types `i64x4`/`f64x2` likewise.
- Several load-bearing words are **missing from the table** and only
  appear inline later: `static` (`sthayi`/`স্থায়ী`), `extern`
  (`bahir`/`বাহির`), `where` (`jekhane`/`যেখানে`), `Drop`
  (`FeleDao`/`ফেলেদাও`) and its method `drop` (`fele_dao`/`ফেলে_দাও`),
  `Send`/`Sync`/`Unpin` (`pathano`/`miliye`/`pin_khola`,
  `পাঠানো`/`মিলিয়ে`/`পিন_খোলা`), `forget` (`bhule_jao`/`ভুলে_যাও`),
  `cast` (`rupantor`/`রূপান্তর`), `wide` (subset targets), and every
  unsafe builtin and std name. **[Ambiguous]** The reference lexer
  needs one authoritative spelling list; today it must be assembled
  from the whole document plus std source, and completeness cannot be
  verified from `LANGUAGE.md` alone.
- `main`/`mul`/`মূল` is in the table, but it behaves as a reserved
  entry-point name, not a general keyword; `priv main` is an error.

### 1.2 Reserved vs contextual words

This is one of the subtlest parts of the surface and a prime
differential-testing target, because it changed across releases
(v0.11.0 briefly made every keyword/builtin name a binding-name error;
that was reverted, R23/R24).

**Hard-reserved**: using one as a variable, parameter, field, function,
or type name is a located trilingual compile error naming the word.
Includes `let`, `return`, `if`/`else`/`while`/`match`/`struct`/`impl`/
`for`/`unsafe`/`const`/`static`/`pub`/`priv`/`async`/`break`/
`continue`/`true`/`false` (all spellings), the scalar type names
(`i64`/`bool`/`f64`/`f32`/`char` and spellings),
`Option`/`Result`/`Future`/`Task`, `Self`/`self`, `len` as a field
name, and the async/panic builtins (`block_on`, `spawn_task`,
`panic`, `catch_unwind`, `select2/3/4` and spellings).

**Contextual**: keyword meaning only where the grammar expects it,
ordinary identifiers elsewhere, in all three spellings: `fn`, `enum`,
`trait`, `type`, `extern`, `inline`, `dyn`, `await`, `macro`, `str`,
and the constructors `Some`/`None`/`Ok`/`Err`. Consequences that the
reference parser must reproduce exactly:

- `let talika: i64 = 42;`, `fn gun(x: i64) -> i64 { ... }`, a field
  named `lekha`, and a parameter named `bhul` all compile.
- Shadowing: a local or user function with a contextual name wins in
  expression position. `let mut await: i64 = 40; await = await + 2;`
  is arithmetic, not an await. `Err(1)` calls the user's `Err` if one
  is defined, else builds the `Result`.
- Patterns are unaffected: `match r { Err(e) => ... }` and
  `let Some(v) = o else { ... }` still match constructors.
  `let bhul: i64 = 42;` / `let bhul = 42;` bind a variable because a
  constructor pattern needs `(`. But `let None = o else { ... }` is
  the None pattern, so a variable named `None`/`nei`/`নেই` needs a
  type annotation.
- A macro definition is item position only (brace depth 0); `macro`
  as a function/variable name elsewhere is legal.
- Builtin names are shadowable the same way: a local, user function,
  or generic template named e.g. `arg`/`jukti`/`যুক্তি`, `argc`,
  `load64` wins at call sites; with no such definition the builtin is
  used.
- Identifiers merely *containing* a keyword fragment
  (`st4pa_fn_code`, `kaj_code_x`) are always plain identifiers.

**[Ambiguous]** Section 4 of `LANGUAGE.md` restates this area
differently: it says reserved words include builtins such as
`arg`/`jukti`/`যুক্তি` and `thik`/`Ok` as binding/parameter/field
names, that `len` and `self` are "field-only reserved", and that soft
words (`na`, `out`, `decl`, `priv`, sized type names) remain usable as
bindings "where they already worked". That does not cleanly agree
with the R23 account above (where `Ok` is contextual and builtins are
shadowable, and `priv` is hard-reserved). Which statement the released
0.12.0 compiler follows, per word and per position, is undocumented
and must be probed. The reference should encode reservedness as a
per-word, per-position table that can be corrected from differential
results, not as a lexer-level keyword set. **[Phase 1]** for the
core words; the full table is **[Later]** refinement.

## 2. Types

### 2.1 Scalars

- `i64` is the default integer; `bool`; `f64` (IEEE-754 binary64,
  distinct, no implicit conversion); `&str` (fat ptr+len). **[Phase 1]**
- `f64` literals are `digits.digits[exp]` or `digits exp`, ASCII/Bangla/
  mixed digits, converted at compile time, **not correctly rounded
  beyond ~19 significant digits**. `+ - * /` and unary `-` never trap
  (`1.0/0.0 = +inf`, `0.0/0.0 = NaN`); NaN-unordered comparisons;
  `-0.0 == 0.0`; no `%`, no mixed i64/f64 arithmetic, no f64
  condition. **[Ambiguous]** The exact float-literal grammar (leading
  or trailing dot, exponent sign, suffixes) and the exact rounding
  algorithm are undocumented; bit-exact differential comparison of
  float literals needs probing, and the reference should not assume
  Rust's correctly-rounded parser matches.
- Sized integers `i8 i16 i32 u8 u16 u32 u64 usize isize` are distinct
  types: arithmetic/comparison is same-kind only, mixed kinds reject.
  A fitting integer literal coerces at let/argument/return/field/
  element position; an out-of-range literal or a non-literal `i64`
  expression rejects (use `cast::<i8>(v)`). Overflow behaviour is
  split, deliberately:
  - narrow kinds (`i8/i16/i32/u8/u16/u32`) and `isize`: arithmetic
    traps on overflow/underflow (exit 101);
  - `u64`/`usize`: `+`, `-`, `*`, unary `-` **wrap** modulo 2^64
    (R30, for SWAR/hash idioms); division/modulo by zero still traps;
    comparisons are unsigned.
  - Casts between integer kinds wrap/truncate to target width;
    widening sign-extends signed and zero-extends unsigned sources.
  - `usize`/`isize` are 64-bit.
- `f32` is IEEE-754 binary32, distinct from `f64`, same operator
  rules; a float literal in f32 position rounds to binary32.
  `cast::<f32>`/`cast::<f64>` convert round-to-nearest; int/float
  casts saturate, NaN to 0; float-to-bool is `!= 0` with NaN true.
  `f64_bits`/`bits_f64` and f32 equivalents are identity bitcasts.
- `char` is one Unicode scalar value; comparisons only, no char
  arithmetic. `char_code`, `char_of` (traps on invalid codepoint),
  `char_from_code -> Option<char>`; cast to `char` validates.
- `cast::<T>(x)` converts among i64/bool/f64/f32/sized ints/char and,
  in unsafe contexts, raw pointers (section 5). `type_words::<T>()`
  gives the size of a type in words; std's ref API depends on it.
- SIMD `i64x4` and `f64x2`: constructors, lane access `.0`..`.3`,
  lane assignment, `+ - *` (f64x2 also `/`), real SSE codegen in the
  product. No comparisons, shuffle, or horizontal ops. **[Later]**
  for the reference (parse and reject, or scalar-emulate; semantics
  are simple enough to emulate if a corpus case needs it). The unsafe
  byte-scan intrinsic `memchr_simd` and safe `tzcnt`/`popcnt`
  builtins sit in the same area.

### 2.2 Composite and reference types

- Tuples `(i64, bool)`, unit `()`, 1-tuple `(i64,)`; literals, lane
  access `t.0`/`t.1` (Bangla digits too), destructuring
  `let (a, b) = t;`. Up to 8 elements; tuple values move like structs
  (not Copy); may be parameters, returns, fields, payloads. Tuple
  elements cannot be references (`(i64, &i64)` rejects).
- Arrays `[T; N]`, `1 <= N <= 64` for the original i64 form, now also
  scalar element types (`[u8; 3]`, `[char; N]`, `[f32; N]`,
  `[bool; N]`, `[f64; N]`). Bounds-checked: constant out-of-bounds is
  a compile error, runtime out-of-bounds traps (exit 101). Literals
  `[a, b, c]` and repeat `[0; N]`. **[Phase 1]** for `[i64; N]` and
  `[bool; N]` at least. **[Ambiguous]** Whether the 64 cap still
  applies to every element type, and the interaction with const
  generics (lengths 1..256, section 9.3), is not reconciled in the
  document.
- Slices `&[T]` / `&mut [T]` are ptr+len fat values: `&arr` /
  `&mut arr` from an array, `vec_slice(&v)` / `vec_slice_mut(&mut v)`
  from a `Vec<T>`, `string_slice(&s)` for an owned `String` to `&str`
  view (no copy; must not outlive the owner or span a reallocating
  mutation). `.len()`, bounds-checked indexing, element assignment
  through `&mut [T]` only, `&mut [T]` coerces to `&[T]`, slice
  parameters/returns with borrow/dangling checks. Bare `[T]` without
  `&` rejects. No subslice syntax.
- References `&T`, `&mut T`. The document's core statement says
  T = i64, bool, struct, with `&str` param/return; later text adds
  `&f64`, `&mut f64`, `&[T; N]`, references in struct fields, enum/
  Option/Result payloads, and generic arguments
  (`struct Ref<'a> { r: &'a i64 }`). Limits: no `&i8`/`&char`/`&f32`
  references yet (raw pointers to them work). **[Ambiguous]** The
  full set of referenceable types is assembled from scattered
  statements; the reference needs a probed matrix.
- Raw pointers `*mut T` / `*const T`; bare `*T` is an error. Pointee:
  i64/bool/f64/struct/enum/Option/Result/type-param/projection/raw
  pointer (nested `*mut *mut i64` works); no array/`&str`/reference/
  dyn/fn/Future/Task/Self pointee. Raw pointers are Copy, one word,
  no borrow/move/dangling tracking; storable in fields, payloads,
  generic arguments; comparable in safe code (same type, unsigned);
  `*mut T` coerces to `*const T`. Deref, arithmetic, and casts
  require unsafe (section 5). **[Later]** beyond parsing, except
  that Phase 1 must reject deref in safe code correctly if it accepts
  the type at all.
- Structs: named fields, literals `P { x: 42 }` (missing/duplicate/
  unknown field is a compile error), field access/assignment, nested
  composites (`o.inner.x`), nested field borrows (`&o.inner.name`).
  At most 32 fields per struct and 32 variants per enum (CL26).
  A `priv` field is accessible only from the file that defines the
  struct (file granularity, not module-tree privacy; inline/generic/
  closure/trait-default bodies keep their defining file's origin).
  Struct return by value of any size (internal sret ABI, not C ABI;
  `main` may not return a struct; fallthrough zero-fills).
  **Composite parameters are `&Struct`/`&mut Struct`; there are no
  struct by-value parameters.** That asymmetry is load-bearing for
  signatures in std and user code.
- Enums: variants with optional single payload; `match` is
  exhaustive (duplicate/unknown/wrong variant is a compile error),
  wildcard `_`. **[Phase 1]**
- `Option<T>` / `Result<T, E>` are built in, with `?` early return
  and return-type checking. Constructors are contextual words
  (section 1.2).
- Generics: `fn id<T>(x: T) -> T`, generic struct/enum
  (`Pair<T, U>`, `Maybe<T>`), monomorphised; inference from arguments
  and struct literals; turbofish `id::<i64>(42)` in all spellings.
  Generic parameter in practice i64/bool or composite via reference.
  Generic type inference still excludes the sized scalars/tuple/slice
  (`fn id<T>(x: T)` will not instantiate at `u8`/tuple/slice) even
  though the auto traits classify them. **[Phase 1]** for simple
  generic functions/structs over i64/bool/composite-by-reference;
  the exact inference algorithm is **[Ambiguous]** (no unification
  rules, no stated order of inference vs expected type, and generic
  constructors such as `vec_new::<T>()` explicitly do *not* infer
  from the `let` annotation).
- Traits: required + default methods, `impl Trait for T` and inherent
  `impl T`, `&self`/`&mut self`/by-value `self` (primitive only),
  associated functions `Type::assoc()`, generic bounds
  `fn f<T: Shape>(s: &T)` (up to 2 bounds). Conformance is checked:
  missing/extra/duplicate method, signature mismatch, duplicate impl,
  unknown trait/method, unsatisfied bound are compile errors.
  Extensions: generic methods, associated types
  (`type Item;` / `type Item = i64;`, `Self::Item`, projections,
  bound equality `S: Shape<Item = i64>`), supertraits
  (`trait Shape: Named`, `+` for several; subtrait impl requires the
  supertrait impl), enum impls, generic impls
  (`impl<T> Maybe<T>`). Limits: no by-value `self` for struct/enum,
  impl+method generic params <= 2 combined, <= 4 supertraits and
  <= 4 associated types per trait, supertrait declared before
  subtrait, receiver must be a bare variable (with a later exception
  for struct temporaries, section 9.3). Inherent methods may
  **overload by parameter types** (CL12): resolution at the call site
  by argument types, exact match wins, `&mut T` also matches `&T`,
  integer literal matches sized scalar, each weaker than exact;
  ambiguity and no-match are located errors, never silent first-pick.
  Trait methods and free functions do not overload; generic methods
  cannot join an overload set. **[Later]** for associated types,
  supertraits, generic methods, and overloading; **[Phase 1]** for
  plain traits/impls/methods if the corpus needs them, else early
  Later. The examples (`dyn_en.prr`) exercise plain traits.
- `&dyn Trait` / `&mut dyn Trait`: fat pointer (data + vtable),
  coercion from `&T`/`&mut T` at let/assignment/argument/return with
  conformance check. Object-safety enforced (no associated or
  by-value-`self` methods, no generic methods or associated types in
  the trait or any supertrait, through dyn). No bare `dyn`, no dyn
  fields/payloads/`Option<dyn>`/generic argument. **[Later]**, but
  note `dyn_*.prr` is a shipped example, so it is core surface even
  if Phase 1 defers it.
- Function values `fn(P..) -> R`: 0-3 scalar-or-reference params
  (including `&str` and `&Struct`, CL13), scalar-or-reference return;
  stored in struct fields, passed as method parameters, called
  directly. Closure literals `|x: i64| -> i64 { ... }` and move
  closures `move |...| -> T { ... }` capturing by copy, shared
  borrow, `&mut` borrow, or move (section 8.2). Named functions as
  values. `Future<T>`/`Task<T>` (T scalar) from `async fn`.
  Fn/Future/Task are non-Copy fat values; no payloads/fields/generic
  arguments/references to them (fn values in struct fields are the
  stated exception). **[Later]** closures/async; fn values are the
  smallest piece.
- Type aliases: top-level `type Name = Target;`, optionally `pub`;
  target is any type text and may use aliases (chains); usable
  wherever the target is (type position, struct literal, `impl`,
  `Name::assoc()`, generic argument, enum constructor). Plain alias
  is file-scoped; `pub` alias is visible in every file spliced after
  it, target resolving in the defining file; use before definition in
  the same segment is allowed. Duplicate aliases, shadowing another
  item kind in the same segment, self/cyclic aliases, and generic
  aliases (`type Pair<T> = ..`) are rejected. Known limit: an alias
  shadowing a fn from an earlier segment may not be detected.
  **[Later]**.
- Layout: **[Ambiguous]** Struct field order/padding, enum tag
  values, bool representation, fat-pointer word order, and drop-flag
  placement are internal ABI details described only in fragments
  (sret pointer in `%r10`, tag in `%rdx` for wide tagged returns,
  argument words in registers then stack). The reference must not
  assume a layout; where differential tests compare behaviour only,
  layout is free. Where borrow certificates or prebuilt libraries
  expose layout, it must be probed, not inferred.

## 3. Expressions and statements

- Operators: arithmetic `+ - * / %`; comparisons
  `== != < <= > >=`; unary `!` (bool), `-`, `*`, `&`, `&mut`;
  short-circuit `&&` `||` (bool operands only, non-bool operand is a
  located error; RHS evaluates only when LHS does not decide; no
  keyword spellings; **[0.13-dev]** per the `LANGUAGE.md` header,
  which lists `&&`/`||` among the 0.13-dev changes — verify on
  0.12.0 before relying on it); bitwise `& | ^` and shifts `<< >>`
  with Rust-like precedence
  `||` < `&&` < comparison < `|` < `^` < `&` < shift < add < mul;
  bitwise result type is the LHS type, RHS same type or a fitting
  literal; shift amount negative or >= width traps exit 101;
  left-shift overflow bits discarded; signed `>>` arithmetic,
  unsigned `>>` logical; narrow results truncate; bool `& | ^` are
  non-short-circuit; float/char/pointer/SIMD bitwise rejected.
  **[Phase 1]** arithmetic/comparison/logic; bitwise/shift are cheap
  to include and heavily used by std. **[Ambiguous]** Full precedence
  and associativity beyond the bitwise chain (unary vs postfix vs
  `?` vs cast vs turbofish vs field/index/call), and whether
  comparisons chain or reject, are not given as a grammar. There is
  no formal grammar anywhere in `LANGUAGE.md`; the reference parser
  is necessarily a reconstruction, and precedence corners are
  differential-test material.
- Calls: at most 12 argument words on x86-64 (CL14; words 1-6 in
  registers, 7-12 on the stack; `&str`/slice/dyn/fn values take
  2 words and may straddle the boundary). A declaration over the
  limit is a located error naming the limit. Narrower caps: async
  functions <= 6 scalar params, extern imports <= 8 argument words,
  extern exports <= 6, const fns <= 6 params, subset-target calls
  <= 8 (ARM64/Wasm) or <= 6 (Windows/macOS). The reference should
  enforce the same caps so that "accepted by reference, rejected by
  product" does not occur on size alone. **[Phase 1]** the 12-word
  cap. **[Ambiguous]** Whether the cap counts words of the declared
  signature or of each call, for overloaded/generic instances, is
  implied but not stated.
- Method calls on simple-variable receivers (see temporary-receiver
  exception, section 9.3), field/index access, `?`, `cast::<T>(x)`,
  `type_words::<T>()`, recursion. **[Ambiguous]** Evaluation order of
  arguments, operands, struct-literal fields, and index vs base is
  nowhere specified. With side-effecting calls and trapping
  arithmetic, order is observable; the reference must pick the
  product's order where probed and flag unprobed cases.
- Statements: `let [mut] x: T = expr;` (annotation optional in
  practice; inference rules **[Ambiguous]**), assignment, compound
  assignment (implied by const-fn and closure-capture text; the full
  operator set is not enumerated), `if`/`else` including `else if`
  chains and else + single statement, `while`, `break`/`continue`
  (innermost loop; outside a loop is an error), `return expr;`,
  `match`, `defer call;`, expression statements, `unsafe { }`.
  **[Phase 1]**.
  - Bare assignment to a scalar mutable reference parameter writes
    through (CL27): `fn f(out: &mut i64) { out = 42; }`, also
    bool/f64; `*out = 42` unchanged; rebinding the reference itself
    needs a mutable binding; compound `out += 1` is **not**
    supported. This is exactly the shape of the CL48 segfault class
    (section 10), so Phase 1 must handle it correctly even though it
    is a corner.
  - `defer` is block-scope LIFO, running on fallthrough, `return`,
    `?`, `break`, `continue`, and explicit `panic` unwinding; not on
    arithmetic/bounds trap. Defer arguments evaluate **at cleanup
    time** with current frame values, and a defer referencing a name
    shadowed later in the same block reads the shadow slot if panic
    fires before the shadow declaration executes. Both are
    observable quirks the reference must reproduce or explicitly
    classify as divergences.
  - `for` is in the keyword table but no `for` statement semantics
    are documented in the body; iteration is via `while` and std
    iterators. **[Ambiguous]** whether `for` parses at all in
    0.12.0/0.13-dev outside `for<'a>` HRTB syntax.
- `match`: exhaustive, wildcard `_`, payload bindings, guards and
  or-patterns **[0.13-dev?]** (slice C, section 9.3: guarded arms do
  not count toward exhaustiveness; alternatives must bind the same
  name with the same payload type). Let-else
  `let Some(v) = o else { return 1; };` likewise slice C; the else
  block must diverge with a top-level `return`/`break`/`continue`
  and the binding is not in scope there. **[Phase 1]** plain match;
  guards/or-patterns/let-else **[Later]** pending version check.
- `?`: early return with return-type checking; slice C adds payload
  type differing from the function return payload (error type must
  still match), composite payloads, and bare conditions `if o? { }`.
- `main` returns `i64`; its value is the process exit code (or the
  exported `main` result on Wasm). Slice C adds `Option<i64>` and
  `Result<i64, E>` mains. Other main return types and main parameters
  are rejected. **[Phase 1]** i64 main.
- Forward references (CL4): within one file segment, top-level items
  may be used before definition — functions (including mutual
  recursion, unsafe/async/inline/priv and lifetime-generic fns, trait
  default methods calling a later fn) and struct/enum/trait types
  (including a struct field of a later type, `impl` before the
  trait/struct it names). Order is otherwise preserved for
  macro/const/static registration and for `impl` vs method callers:
  an `impl` must still precede a caller of its methods. Limits: a
  generic fn is still define-before-use (`decl` cannot spell it);
  macro-generated items register at their expansion point; a trait
  default body calling a fn whose signature mentions a segment type
  may still need ordering. `decl` forward declarations keep working.
  Shadowing is allowed, newest binding wins. **[Phase 1]** two-pass
  item collection per segment, with the stated exceptions; the
  exceptions are exactly where a naive two-pass reference would
  diverge by accepting too much.

## 4. Safety model (safe code)

Checked in both product compilers; diagnostics trilingual with
`error at path:line:col` (original module file, not spliced source)
plus snippet and caret plus `EN:`/`BN:`/`Banglish:` lines.
Generated-code positions with no segment fall back to expanded
`line:col`; macro-expansion positions point at the preprocessed text.

- **Type checking**: let/return/argument/condition/arithmetic/field/
  variant/payload/generic instantiation. **[Phase 1]**
- **`mut` enforcement**: assignment to immutable binding/field,
  `&mut` of immutable, `&mut self` method on immutable receiver are
  errors. **[Phase 1]**
- **Borrow checking**: shared XOR mutable; call-argument borrows
  release after the call; last-use (NLL-style) release — mutation
  after the borrow's last use compiles, live-borrow conflicts reject.
  Borrow/move state is CFG-joined: `if`/`else` and `match` arms
  snapshot/restore/join (moved/mut/field-mask OR, shared max, holder
  targets union up to 4); `while` joins entry/body/`break` states and
  rejects a loop-carried move not revived by body/`continue` end.
  Block-scoped holders release at block exit. A borrow of a
  block-local assigned to an outer holder is an error (scope-depth
  check, field and call-return borrows included). Earlier bare holder
  call arguments are pinned: a later `&mut` argument cannot release
  them. Disjoint top-level field borrows (`&p.x` + `&mut p.y`)
  accept; nested-field granularity is top-level only. **[Phase 1]**
  for the core discipline (shared XOR mut, NLL release, move,
  dangling-local rejection); the exact join/cap behaviour is
  **[Later]** refinement and a known divergence risk (below).
- **Move semantics**: struct/enum/Option/Result/`&mut` are non-Copy
  (bare-variable let/assign/return, match scrutinee, struct-literal
  field init, constructor payload move); use-after-move is an error,
  reassignment revives. i64/bool/`&T`/`&str` are Copy. Partial moves:
  moving a non-Copy field out marks that top-level field moved —
  reusing it or the whole owner is an error, other fields stay
  usable, field assignment revives it; droppable-field partial move
  stays rejected. Call arguments: bare Future/fn/Task arguments move;
  a bare `&mut` holder passed to a `&mut`-returning function
  transfers (holder moved, result borrows the same target), to other
  functions it is a reborrow and stays usable after. **[Phase 1]**
  core; partial-move masking is top-level-field only (parenthesised/
  call-arg/array-element field moves are unmarked), which the
  reference must reproduce or classify.
- **Drop**: compiler-known trait `Drop`/`FeleDao`/`ফেলেদাও`, method
  `drop`/`fele_dao`/`ফেলে_দাও`, signature exactly
  `fn drop(&mut self) -> i64`, safe only, no trait declaration
  (redeclaring is an error). `impl Drop for T` for a struct
  (concrete, generic instantiation, or generic template name with no
  args = all instantiations share one drop fn; std Vec/Map use the
  template form). Droppable struct locals drop at scope exit —
  fallthrough, `return`, `?`, `break`, `continue` — LIFO interleaved
  with `defer` by registration order; own drop first, then fields in
  declaration order. Overwrite assignment drops the old value.
  Moved-from locals do not drop; match payload bindings drop at arm
  end. Explicit `x.drop()` is an error;
  `forget(x)` suppresses drop (use-after-forget is use-after-move).
  Limits: no drop for temporaries, array/enum/Option/Result locals
  containing droppable values (match binding still drops), closure
  captures, Future/Task (but see async drop-cancel, section 8.2);
  conditional move drops exactly once via a runtime drop flag
  (parameters/temporaries keep compile-time moved behaviour and can
  still leak); arithmetic/bounds traps do not unwind drops, explicit
  `panic` does; Vec/Map drop drops remaining droppable elements
  exactly once, then frees. The std ref API is move semantics:
  `vec_push_ref`/`map_put_ref` take `&mut T` and zero the source;
  `vec_get_ref`/`vec_pop_ref` move out zeroing the slot and dropping
  the destination's old value; `map_get_ref` consumes the entry;
  clear/free/remove/set/overwrite drop owned elements once.
  `drop_in_place::<T>(ptr)` is the unsafe intrinsic. Thread drop
  detaches; Channel drop closes but does not free the buffer.
  **[Later]** for full drop; **[Phase 1]** should at least parse
  `impl Drop`, forbid explicit `.drop()`, and model move-out
  suppression, because std types are droppable and any program using
  `use std;` depends on it. Whether Phase 1 *executes* drops depends
  on whether Phase 1 interprets (section 12).
- **Lifetimes, variance, auto traits, Pin, drop check**: references
  may be stored in struct fields, payloads, and generic arguments
  (`struct Ref<'a> { r: &'a i64 }`, `enum E<'a>`, `struct W<'a, T>`);
  functions take up to two lifetimes with inline bounds
  (`fn pick<'a: 'b, 'b>(...)`) or a trailing where clause; mixed
  `fn f<'a, T>` / `fn f<T, 'a>` and `&'a self` receivers work.
  Elision: a `&self`/`&mut self` receiver plus other reference
  parameters and an elided reference return ties the return to
  `self`; otherwise an elided return needs exactly one reference
  parameter. Outlives bounds are solved transitively
  (Polonius-style, **not full Polonius**; the abstract rules are
  exhaustively finite-model-checked by trilingual test cases, but
  neither compiler implementation is machine-checked). Variance is
  checked on let/assign of a bare holder into a lifetime-annotated
  destination: `&T`/`PhantomData<T>` covariant,
  `&mut T`/`Cell<T>` invariant, `PhantomFn<T>` contravariant,
  composed through generic fields. `Send`/`Sync`/`Unpin` are
  compiler-derived auto traits (redeclaring is an error), derived
  recursively from fields: raw pointers are neither Send nor Sync,
  `Cell<T>` is Send but never Sync, `&T` is Send/Sync iff `T: Sync`,
  `&mut T` iff `T: Send`, Atomic/Mutex/Channel are Send+Sync.
  `std/safety.prr` adds `Pin<P>`, `PhantomData`, `PhantomFn`,
  `PhantomPinned` (makes owner !Unpin), `Cell<T>` (one-word T).
  Moving out of a Pin is an error; `pin_get_mut` requires
  `T: Unpin`; `Pin<Box>` pins the i64 Box only. Drop check: storing
  a borrow of a deeper-scope local into an outer owner, or of a
  later-declared local into a droppable owner, is an error. Limits:
  at most two lifetimes per fn/decl, one tracked lifetime per
  variable, call-site and return-statement lifetime variance
  unchecked, drop check does not apply inside inline/generic bodies,
  mutating a referent while a `Pin<&mut T>` of it is live is not
  tracked. **[Later]** almost entirely; **[Phase 1]** needs only
  elision for the one-reference-parameter and `&self` cases plus
  dangling-local rejection, and must reject (not silently accept)
  lifetime-annotated code it does not check. Silent acceptance is
  the worst oracle failure mode: it converts a product rejection
  into a false "product bug" report.
- **Bounds**: array/slice indexing checked; `vec_at` traps out of
  bounds. Constant out-of-bounds is a compile error. **[Phase 1]**
- **Arithmetic traps, never wraps silently**, with the one deliberate
  `u64`/`usize` wrapping exception (section 2.1). Signed and narrow
  unsigned: `+ - *` overflow, negation of i64 min, division/modulo by
  zero, and `INT_MIN / -1` exit 101 at runtime (constant cases may
  trap identically). Unary `-` on narrow unsigned is a type error.
  Provably-safe checks may be elided by interval analysis; semantics
  unchanged. Guard warning: a guard that computes the overflowing
  value first traps before the guard can run; pre-check with std
  `checked_add`/`checked_sub`/`checked_mul -> Option<i64>`. Wrapping
  intent uses safe builtins `wrapping_add`/`wrapping_sub`/
  `wrapping_mul`/`wrapping_neg`/`wrapping_shl`/`wrapping_shr` on i64
  bit patterns, never trapping (shift counts masked to 6 bits,
  `wrapping_shr` arithmetic). The exit-101 trap prints a trilingual
  diagnostic naming overflow / division by zero / bounds failure.
  **[Phase 1]** trap semantics and exit code; exact trap message
  text is **[Ambiguous]** and should be compared loosely.
  **[Ambiguous]** Division/modulo rounding for negative operands is
  not stated (presumably truncation toward zero, as in Rust/C, but
  the document never says so).
- No null; absence is `Option`. No garbage collector.

Honest limits of the safety proof, as stated in `LANGUAGE.md` and
`SOUNDNESS.md`, which the reference must not over-claim past: state
joins are CFG-shaped, loan liveness is a structured CFG may-analysis,
holder targets cap at 4 (overflow leaks borrow counts
conservatively), there is a conservative textual fallback for
structural surprise / later same-name shadows / inline expansion /
defer re-parse, loop-carried check is literal (move-then-`break`
without revive rejects even if the break is unconditional), dangling/
drop check does not apply inside inline/generic bodies, and pinning
covers earlier holder args only. Std owner fields are `priv`, so safe
code cannot forge Vec/Map/Box/String/Thread/Mutex/Channel/Tcp*/
UdpSocket/TlsClient by writing fields; the remaining forge bridge is
`thread_wrap(ctl)`, and unsafe code can forge anything by design.
"Memory-safe as Rust" is the measured target, not yet a proof. For
the reference this means: **borrow-checker acceptance in corner
cases is implementation-defined behaviour of two specific compilers,
not a spec**. Differential divergences there need classification
(product bug vs reference bug vs documented conservative rejection),
not automatic verdicts.

### 4.1 Borrow certificates

`--borrow-cert` (Banglish `--dhar-shakkhor`, Bangla `--ধার-স্বাক্ষর`)
anywhere in argv makes either product compiler write
`<output>.borrow-cert` after a successful compile: extracted
loan/contains/outlives/invalidate/live/join facts with counts and a
digest. Flag absent: no sidecar, output unchanged.

`tools/borrow_cert_check.prr` (compiled by either compiler; exit 42 =
valid, 1 = invalid with reason on stderr, 2 = usage/IO error)
independently re-checks the Polonius model rules over those facts and
shares no code with either compiler's borrow checker. From its header
(read for these notes): it verifies header/compiler lines, sequence
uniqueness and contiguity (0- or 1-based per category), end-line
counts, and a digest (`d=5381; d=(d*31+byte)%2147483647` over all
bytes before the end line); every loan has contains(holder,loan) and
outlives(holder,target) facts; outlives transitive closure with
contains propagating along it; the error rule (no live loan conflicts
with its invalidation); and join results equal to the LUB of both
arms. Unknown lines and truncated certs are invalid. Encodings: loan
kind 0=shared 1=mut; invalidate action 0=write 1=borrow-shared
2=borrow-mut; field -1 = whole place, >=0 = that field (disjoint
fields never conflict). Conflict matrix: write conflicts any live
loan on the target; borrow-shared conflicts a live mut loan;
borrow-mut conflicts any live loan; only when fields overlap. Caps
(larger cert = invalid "cert too large"): file 4 MiB, 8192
loans/invalidations/joins, 32768 contains/outlives, 65536 live
facts, 1024 origins.

Reference role: a Rust re-implementation of this checker is a clean,
self-contained verifier deliverable and a good Phase 1 candidate
(section 12), because its input format is fully described by the
checker source. **[Ambiguous]** The certificate format itself is not
specified in `LANGUAGE.md` beyond the fact categories; the checker
source is the de facto format spec, and the two must be versioned
together. The reference checker should accept exactly what
`borrow_cert_check.prr` accepts, including its caps and its
0-or-1-based sequence tolerance, and differential tests should feed
both checkers the same valid, mutated, and truncated certs.

## 5. Unsafe

`unsafe fn` and `unsafe { }` (all spellings) gate the raw builtins;
calling an unsafe function or builtin from safe context is a compile
error. Builtins (all trilingual): `syscall`, `syscall6`, `load8`,
`store8`, `load64`, `store64`, `load64_byte`, `store64_byte`, `arg`,
`argc`, `str_ptr`, `memcpy`, `trap`, `atomic_load/store/add/cas/swap`,
`fn_addr`, `call_ptr`, `call_ptr2`, `call_ptr3` (and `call_ptr4..8`
in the dl area), `fn_code`/`fn_env` (the two words of a fat fn
value), `cpu_pause`, `fence`, `runtime_cell`, `clone_thread`,
`ref_addr`, plus `memchr_simd` and `drop_in_place::<T>`.

**Index semantics (R25, load-bearing):** `load64(base, i)` /
`store64(base, i, v)` take a **word index**: the address touched is
`base + i * 8`. Passing a byte offset silently writes 8x past the
intended slot. `load8`/`store8` take a byte index. Byte-offset
64-bit variants are `load64_byte`/`store64_byte`. The atomic
builtins also take word indices.

Raw-pointer dereference read/write (`*p`, `*p = v`, `p.field`,
`p.field = v`), pointer arithmetic (`p + n`, `p - n` scaled by
pointee size, overflow traps; `p - q` is the element difference),
and every cast involving a raw pointer require an unsafe context;
write through `*const` is a compile error. Null is
`cast::<*mut T>(0)` in unsafe. Limits: deref is `*ident` only
(`*(p + 1)` needs a temp), no method call or `&p` borrow on a raw
pointer, no `impl Trait for *mut T`, mixed `*const`/`*mut` compare
or subtract rejects, bool pointee is a full word, and
`cast::<*mut T>(&mut x)` does not release `x`'s borrow flag.
Null/dangling dereference segfaults (no check, Rust parity).

Unsafe code can violate every guarantee in section 4; the product
compiler itself is `unsafe fn` internally, and std is built on these
builtins. **[Phase 1]** The reference should parse unsafe contexts,
enforce the safe/unsafe call boundary, and know the builtin names and
arities so it can type-check std-shaped code; it should **not**
execute raw-memory builtins in Phase 1 (an interpreter that models
abstract allocations, like the product's own `miri` subset, is the
safe way to execute any of this later). **[Ambiguous]** No single
table gives every builtin's signature and three spellings; signatures
must be extracted from std/compiler source and probed. The exact
semantics of `syscall`/`syscall6` argument passing, `runtime_cell`
numbering (cells 0-3 are allocator-owned; other cells are used by
runtime features), and `clone_thread` are implementation contracts,
not language spec.

## 6. Modules

`mod name;` / `use name;` / `use std::vec;` (all spellings): **splice
imports**, deduplicated, cycle-safe, nested imports resolve relative
to the importing file; search order is input dir, input/std, cwd/std,
input/../std. Spliced names are global. Missing module is a
trilingual compile error. Renaming: `use helper as h;` binds
namespace alias `h` (`h::name`); `use helper::item as x;` renames
`item` to `x`; `use item as x;` renames an already-spliced name.
Duplicate or keyword aliases are errors. Substitution is textual
with guards: not after `.`, not in field-name position (`ident:`),
and declaring a local/item with an alias name is an error. A bare
namespace alias is an error.

Consequences for the reference: there is no module namespace in the
type system; a program is one spliced item stream with per-segment
file origin (which matters for `priv` fields/items and diagnostics).
Name collisions across spliced files resolve by shadowing order
(newest binding wins), not by qualification, except through the
textual `as` alias mechanism. **[Phase 1]** splice with dedup/cycle
handling, segment origins, and `use std;` resolution to the product
std tree (read-only) so corpus programs check against the real std
surface. **[Ambiguous]** Dedup identity (path canonicalisation;
subset targets dedup by dev+inode), search-order ties when several
candidates exist, and the exact textual-substitution guards are only
partly specified. `pub use` / `pub mod` are rejected (no re-export);
cfg cannot gate `use`/`mod` because splice happens first.

## 7. Core std surface (`use std;`)

Written in Pirbaba; every public name 1:1:1. `std/README.md` is the
surface summary; `LANGUAGE.md` section 7 expands several areas.
Neither gives complete signatures: **[Ambiguous]** exact std
signatures, and which std revision matches released 0.12.0 vs the
0.13-dev tree, must come from the std source at the relevant
revision. The reference should treat std as ordinary Pirbaba source
to be parsed/checked (that is the dogfood point), not as a set of
magic builtins, except where std relies on compiler forms
(`thread_spawn`, inline markers, Drop template impls).

Module summary (from `std/README.md`; all names trilingual):

| Module | Surface |
|---|---|
| alloc | `std_alloc`/`std_free`/`std_extend`; free-list + chunk allocator over brk (below) |
| io | `print`/`println`/`print_i64`/`println_i64`/`eprint`/`eprintln`, `print_f64`/`println_f64` (fixed 6 decimals, scientific outside 0.0001..1e12, NaN/inf; not shortest round-trip), `parse_f64 -> Option<f64>` |
| vec | `Vec<T>`; init/push/get/at/set/len/pop/clear/free + ref API (move semantics, section 4); `vec_at` traps OOB |
| string | `String` (bytes); init/push_str/push_byte/len/as_str/byte/eq_str/clear/free, UTF-8 char_count/char_at/push_char, print helpers |
| unicode | codepoint classification (L*, Nd, White_Space, Lu, Ll, M*), simple 1:1 case mapping, `unicode_version() = "15.0.0"`, string case conversion; full-codespace tables generated from Unicode 15.0.0 |
| map | `Map<K, V>` open-addressing hash, scalar keys (i64/bool); struct values via ref API |
| box | `Box` holding i64 only |
| file / fs | file write/read/exists/remove returning `Result`; stat/lstat info, dir listing (getdents64), chunked reader, mmap file, argv access, signal helpers, SIMD `memchr_*` |
| regex | byte-oriented Thompson NFA/Pike VM, leftmost-longest and leftmost-first find, classes/anchors/alternation/groups/`(?:)`/`(?i)`/`{m,n}`/`\d\w\s\b` ASCII-only; no capture-group API; worst O(n^2) span search |
| net | blocking TCP/IPv4, UDP, DNS A/AAAA over UDP, native verified TLS 1.3 + TLS 1.2 client (below) |
| websocket | blocking RFC 6455 client, `ws://` and `wss://`, masked frames, fragment reassembly, auto-pong, reconnect with backoff |
| thread | `Thread`/`Atomic`/`Mutex`/`Channel` (section 8.1) |
| json | flat arena DOM, node index (-1 invalid), kinds 0-6, depth cap 128, node cap 1,000,000, naive float parse, 15-digit stringify, no builder |
| http | HTTP/1.1 client, request/response structs, Content-Length + chunked, HTTPS via verified TLS, proxy support; no redirects/cookies/compression/timeouts |
| dl | **opt-in, not in `use std;`**: dlopen/dlsym/dlclose/dlerror + unsafe `dl_call0..8`; requires dynamically linked PIE via `--link -lc` |
| safety | `Pin<P>`, `PhantomData<T>`, `PhantomFn<T>`, `PhantomPinned`, `Cell<T>`, `checked_add/sub/mul` |
| env | env get/set/remove/has/count/vars with process-local overlay over `/proc/self/environ`, home/temp dir, terminal detection/size |
| process | fork/execve/wait4, never a shell; capture, stdin feed, spawn/child kill/wait; PATH search on merged env |
| sqlite | native SQLite file-format engine in Pirbaba; CREATE/DROP/INSERT/SELECT/UPDATE/DELETE/transactions subset; whole-db in memory, atomic rewrite, no journal/WAL/locking |
| math | present in the tree (`std/math.prr`); not summarised in `std/README.md` — **[Ambiguous]** surface |
| crypto / ed25519 | opt-in, not in `use std;`: SHA-256/384/512, Ed25519 sign/verify; internal `crypto.prr`/`x509.prr`/`tls.prr` also serve TLS and registry HTTPS |
| iterator | `Iterator` trait + adapters; eager free functions vs lazy method chain (section 9.3) |

Allocator contract (matters because std behaviour and the CL45 bug
class depend on it): 16-byte header per block; `std_free` validates
magic (double-free/foreign pointer returns -1); exact-size free bins
for common rounded sizes plus free-list reuse **with zeroing** for
other sizes; small blocks bump inside a 256 KiB brk chunk; large
blocks (>= 64 KiB) direct brk so `std_extend` can grow in place;
large top blocks shrink brk on free; vec/string/map grow frees the
old buffer. Limits: no splitting/coalescing, header 16 B/block,
chunk retains up to 256 KiB, runtime cells 0-3 allocator-owned.
Owner fields are `priv`; construction is via `vec_new::<T>()`,
`map_new::<K, V>()`, `string_new()`, `box_new()`, `atomic_new()`,
`mutex_new()`, `channel_new()`, `thread_empty()`,
`tcp_listener_new()`, `tcp_stream_new()`, `udp_socket_new()`,
`ipv4_new(a,b,c,d)`, `tls_client_new()` (generic constructors need
turbofish; return-type inference from the `let` annotation does not
exist). Std owners implement Drop, so explicit `*_free` is optional;
`forget` suppresses drop. `thread_wrap(ctl)` wraps a raw thread
handle and is the one remaining forge bridge.

TLS summary, because it is the largest std subsystem: verified
TLS 1.3 (AES-128/256-GCM, ChaCha20-Poly1305; x25519/secp256r1/
secp384r1/x448; HelloRetryRequest; PSK resumption, early data never
sent; client certificates; OCSP stapling) and TLS 1.2 (six ECDHE
AEAD suites, EMS required, downgrade sentinel rejected); IPv6 + DNS
AAAA; X.509 chain/hostname/IP-SAN/validity verification against
system bundle or explicit CA; RSA-PSS and ECDSA CertificateVerify.
No revocation fetching, no CT/policy/Ed25519 certificates.
Private-key paths use source-level fixed-iteration/arithmetic-select
hardening, explicitly not a machine-checked side-channel proof.
Unsupported servers fail closed, never plaintext. `tls_probe` is an
unauthenticated wire helper; never send secrets through it.

**[Phase 1]** std is **not** reimplemented in Rust. The reference
parses/checks std source as Pirbaba (or, for corpus programs that
`use std;`, checks against extracted std signatures) and defers
executing std. Reimplementing allocator/net/TLS/SQLite semantics in
the oracle would create a second product, which is explicitly not
the role. **[Later]** an interpreter may stub a small io/vec/string
subset for corpus execution; that stub set must be named and its
divergences from real std recorded.

## 8. Threads, async, closures

### 8.1 Threads

`thread_spawn(worker, arg)` is a compiler form with a derived
Send/Sync check: worker must be a safe fn defined before use whose
single parameter is a scalar (i64/bool/f64) or `&T` where `T: Sync`
(so `&Atomic`, `&Mutex`, `&Channel`, `&i64`, `&String` read-only,
and Sync bundle structs accept; `&Cell<T>`, structs holding raw
pointers or Cells, `&mut T`, raw-pointer parameters, closures/fn
values, unsafe workers, and struct/Vec/String by value reject;
`&Vec<T>` also rejects). It returns i64 from the worker; spawn
returns a control handle wrapped by `thread_wrap` into `Thread`.
`thread_spawn_sized(worker, arg, stack_bytes)` clamps stack size to
64 KiB..64 MiB, page-rounded. **[0.13-dev]** Every thread stack sits
above a PROT_NONE guard page (default 1 MiB): overflow traps with
SIGSEGV instead of corrupting the control block or hanging (CL44;
no diagnostic handler yet). On released 0.12.0 that guard does not
exist (section 10). `thread_local_get`/`thread_local_set` give 8
zero-initialised per-thread i64 slots. `std/thread.prr`: join/detach/
yield/sleep_ms (clone+futex, 1 MiB stack), Atomic (seq-cst intent on
x86-64), futex Mutex (owner-checked; non-owner unlock and owner
relock return false), bounded MPMC i64 Channel (blocks full/empty,
close wakes both, drains then `None`). Allocator is spinlock-guarded.
Limits: detach leaks, no scoped threads, no generic channel payload
(i64 only), no closure workers.

Sharing pattern: bundle shared state into one Sync struct and pass
`&bundle`, or pass a scalar index and let each worker build its own
state. Honest limit, stated in the document: **no scoped threads, so
the `&T` argument is not lifetime-checked against join/detach** — the
caller must join every worker before the shared value is freed,
moved, or mutated, and detach with a live `&T` argument is a
use-after-free the compiler will not catch. An i64 argument can also
carry a forged pointer by convention. Safe Pirbaba therefore has a
documented soundness hole at the thread boundary; the reference
should reproduce the check as documented and not claim more.
**[Later]** for execution; **[Phase 1]** parse/check the spawn form
and its Send/Sync rejection set if thread examples are in the corpus.

### 8.2 Async/await and closures

`async fn name(scalar params) -> scalar { body }` (<= 6 scalar
params): calling it is lazy, returns `Future<T>` with arguments
copied to a heap state env; the body does not run until polled.
`await expr` (async fns only) and `block_on(expr)` (sync) consume a
`Future<T>`/`Task<T>` and yield `T`. `spawn_task(future) -> Task<T>`
enqueues on the local executor (not a thread); it runs when driven by
`block_on` or an awaiting task, and may never run if never driven.
`ready_task(v)`, `sleep_task(ms) -> Future<i64>`,
`yield_task() -> Future<i64>` (0, wakes itself, suspends once).

Cancellation/select: `cancel_task(task) -> i64` cancels without
consuming (1 if newly cancelled, 0 if already completed/cancelled);
a cancelled task is never polled again, timers disarm, waiters wake.
Cancellation is **deep**: it propagates to the spawned child the
cancelled task was awaiting, through nested futures and every arm of
an awaited select, recursively; select losers are deep-cancelled.
`block_on`/`await` on a cancelled task yields the sentinel `-1`
(for bool/f64 tasks the same all-ones word, i.e. `true`/NaN bits —
a typed hole the document acknowledges). `select2/3/4` consume 2/3/4
futures/tasks of the same `T`, poll arms in order, first Ready wins
(earliest arm wins ties), losers deep-cancelled before the winner's
value returns. Dropping a `Future<T>`/`Task<T>` let local cancels it
deeply (scope exit, return, break/continue, `?`, overwrite, panic
unwinding) if not moved out; `forget(task)` detaches instead.
Limits: deep cancellation follows only the currently-awaited child/
select arms (a spawned task held in a local but not awaited is not
reached by cancelling its parent, and a cancelled parent's locals do
not drop); temporaries/parameters/struct fields holding a Future/Task
do not drop-cancel; select is 2/3/4-way only, no timeout combinator;
env/task memory is arena (never freed, 8512 bytes per async future);
a task that can never be woken traps 101 in `block_on`; async fns
are scalar-only, not generic/method/trait/unsafe/inline; a live
borrow across `await` is a compile error. No user-visible poll/waker
API. **[Later]** in full. The executor is deterministic
(single driving thread, ready queue + timer list), which makes a
future interpreter feasible, but scheduling order details beyond
"poll arms in order, earliest wins ties" are **[Ambiguous]**.

Closure capture: a closure literal captures each enclosing local its
body names (<= 32 captures, <= 4 borrow targets); mode is chosen from
body use. Read-only Copy scalars snapshot by copy. Read-only
composites are shared captures (closure holds a shared borrow;
mutating the source while live is a borrow error). A capture the body
mutates (assignment/compound assignment to the capture or a
field/index chain, or an `&mut name` use) is an `&mut` capture:
source must be `mut`, exclusive borrow, mutations written back on
every exit. Capturing `&T`/`&dyn`/slice copies the reference and
holds a shared borrow of its target; capturing `&mut T`/`&mut dyn`/
`&mut [T]` moves the holder in. A move closure takes ownership of
every capture and may escape by return; fn/Future/Task values capture
only in move closures. Returning/assigning outward a closure that
captures a local by reference is a dangling-borrow error. Limits:
mutation through a method call (`v.push(x)` style) is **not**
detected as `&mut` capture; passing a by-reference-capturing closure
as a call argument keeps its borrows registered for the rest of the
function; env is arena memory (never freed) and a captured droppable
is not dropped when the closure dies; capture of type parameters,
`Self`/projection references, and other unrenderable types is an
error. **[Later]**; capture-mode inference from body use is exactly
the kind of whole-body analysis an oracle must match carefully or
defer explicitly.

## 9. Macros, attributes, cfg, const, panic, FFI, targets, CLI

### 9.1 Macros and derive

Macros are a checked textual preprocessor in both compilers, running
after module splice, segment by segment (file-origin ids preserved).
Definitions from an imported file are usable after its `use`.

- Definition: `macro name { ($a, $b) => { body }; ($a) => { body } }`
  or `macro_rules! name { ($x:expr) => { body } }` (fragment
  specifiers accepted and **ignored**). Invocation `name!(args)`
  selects an arm by argument count (<= 4 params/args), substitutes
  `$param` verbatim, rescans the expansion (nesting depth <= 32).
- Hygiene **[0.13-dev]** (listed in the `LANGUAGE.md` header):
  macro-introduced locals are gensym-renamed (`__hyg<n>_<name>`) —
  `let`/`mut` bindings including tuple/struct/variant patterns and
  let-else, match-arm pattern bindings, closure parameters.
  Renaming is scope-aware (a `let` binding activates after its
  terminating `;`, so its RHS still reads the caller name; shadowing
  and sibling scopes get distinct gensyms; nested expansions rename
  independently). Argument text is never renamed, so `$param` stays
  caller-scoped. Field names, path segments, macro invocation names,
  strings, and comments are not renamed. Limits: item/fn names, fn
  parameters, and generic parameters introduced by a macro are not
  renamed; capitalised/Bangla bare pattern names are treated as unit
  variants; caps are 384 bindings and a 96 KiB body per expansion.
  Define before use; unknown macro, wrong arity, duplicate
  definition, or a definition inside a function is an error.
  Statement macros rely on the invocation site's `;`.
- Attributes: `#[...]` before a top-level item only; stacked
  attributes merge. Known: `derive(...)`, `cfg(...)`, `inline`
  (same as the `inline` prefix, fn only), `allow(ident, ...)`
  (validated, no-op). Unknown attributes are errors. `inline` bodies
  that are ineligible fall back to a normal call; generic std
  functions cannot carry the inline marker. **[Ambiguous]** Inline
  eligibility rules are not specified; inline expansion also affects
  borrow checking (textual fallback, drop check skipped inside
  inline bodies), so it is semantically visible, not just an
  optimisation hint.
- Derive: `#[derive(Clone, PartialEq, Debug)]` on a non-generic
  struct generates a real inherent impl with all three method
  spellings (`clone`/`klon`/`ক্লোন`, `eq`/`soman`/`সমান`,
  `debug`/`dibag`/`ডিবাগ`). Clone is fieldwise copy (nested struct
  fields via their own `.clone()`, which must also derive Clone);
  PartialEq is fieldwise `!=` (`&str` bytewise, nested via `.eq()`);
  Debug prints `Name { field: value, ... }` to stdout and returns
  i64 0 (f64 prints 6 fractional digits). Derivable field types:
  i64/bool/f64/`&str`/raw pointer/registered struct (enum fields
  Clone only). Derive on an enum, a generic struct, or with an
  unknown name is an error. **[Later]**, but derive is mechanical
  enough to implement when corpus code needs it; note Debug's exact
  output format is only sketched, so byte-exact comparison needs
  probing.
- cfg: `#[cfg(cond)]` includes/excludes the whole following item;
  `cfg!(cond)` is a bool expression anywhere, including const
  context. Conditions: `key`, `key = "value"`, `not(...)`,
  `all(...)`, `any(...)`. Keys: `target_os` (linux/windows/macos),
  `target_arch` (x86_64/arm64/wasm32), `target_family`
  (unix/windows), `debug_assertions`, `test`, `feature = "..."`
  (last three always false in this slice). Unknown key/value is an
  error. cfg cannot gate `use`/`mod`. The stage1 target-subset
  backend does not preprocess yet.
- Visibility: `pub` before fn/struct/enum/trait/impl/const/macro/
  inline/async/unsafe/decl and struct fields is an explicit public
  marker (default visibility is already public; `pub use`/`pub mod`
  rejected). `priv` before fn/struct/enum/const/macro makes the item
  file-private (other files get unknown-name). `priv main`,
  `pub priv`, and misplaced `pub`/`priv` are errors.
- Const items: `const NAME: i64|bool = expr;` (type optional),
  evaluated at compile time, substituted as a literal after its
  definition; const names are reserved after definition (shadowing
  with a local is an error) and substitution is not block-scoped.
  Const fn: `const fn f(params) -> i64|bool`, <= 6 i64/bool params,
  body interpreted at compile time and also emitted as a plain
  runtime fn. Const expressions: literals, `true`/`false`, earlier
  consts, const-fn calls (recursion depth <= 128), `cfg!(...)`,
  unary `-`/`!`/`+`, binary arithmetic/comparison/logic/bitwise/
  shift with short-circuit `&&`/`||`. Non-const names/calls, type
  mismatch, overflow, division by zero, bad shifts, duplicate names
  are compile errors. **[Phase 1]** const items and const evaluation
  of scalar expressions are cheap and std uses consts heavily;
  const fn **[Later]** unless needed.
- Mutable globals: `static mut NAME: i64|bool = const-expr;`,
  top-level only, at most 64, const initializer only. Access outside
  `unsafe` is an error; the name cannot be shadowed; no `&NAME`,
  field/method access, or non-scalar statics; thread sharing is racy
  like Rust `static mut`. Not supported in the target subset, Miri
  subset, or prebuilt packages. **[Later]**.

Macro interaction with the known-bug list: CL30 is a macro-related
compiler segfault on 0.12.0 (section 10). Any Phase 1 macro support
must be written so that class of input produces a clean accept or
reject, never a crash; if macros are deferred, the reference must
still lex/skip macro definitions and invocations far enough to
report "unsupported" rather than crash or misparse.

### 9.2 Panic unwind and FFI

Panic: `panic(value)` / `panic!(value)` (payload i64, `panic()`
payload 0) prints a trilingual message to stderr (even when caught),
then unwinds: every live `defer` and Drop cleanup on the current
thread runs LIFO across frames, interleaved by registration order,
down to the nearest enclosing `catch_unwind` on the same thread.
`catch_unwind(f)` takes a `fn() -> i64` value and returns
`Result<i64, i64>`. With no enclosing catch, all same-thread cleanup
runs and the process exits 101. A second panic during unwinding with
no newer inner catch aborts immediately with exit 101, skipping
remaining cleanup; a panic inside cleanup caught by an inner
`catch_unwind` inside the deferred/drop function is allowed.
Programs that never name panic/catch_unwind pay no
cleanup-registration cost. `panic!(...)` is the builtin, not a macro
invocation; `panic`/`catch_unwind` are reserved names. Limits:
arithmetic/bounds traps and `trap()` do not unwind and are not
catchable; panic is an i64-typed expression, not a never type
(bool/struct contexts reject it); uncaught panic in a worker thread
exits the whole process 101; panic across an async suspension/task
boundary is unsupported. **[Later]**; **[Phase 1]** parse and
type-check the forms, reject execution.

FFI: `extern "C" { fn name(p: T, ...) -> T; }` or single-form
`extern "C" fn name(...) -> T;` (all spellings; only `"C"` accepted).
Imports are unsafe to call. Export:
`[pub] extern "C" fn name(...) -> T { body }` is callable from C
under its raw name. Names must be ASCII C identifiers and not a
Pirbaba keyword in any language. Types: scalars including narrow
ints/char/f32, `*const T`, `*mut T`, `&T`/`&mut T` to scalar or
struct, `&str` (crosses as ptr+len, C struct by value). Imports
<= 8 params and <= 8 argument words; exports <= 6 argument words.
Rejected: struct/enum/Option/Result/dyn/fn/Future/array/tuple/slice
by value, generic parameters, `Self`, varargs, any other ABI.
SysV AMD64 thunks; narrow ints/bool extended to 64 bits at the
boundary. Linking routes through `cc` only for extern-C executable
links, manifest `link`, and non-`.o` `--link` inputs; `--obj` and
`--link *.o` use the own ET_REL emitter + linker. Limits: no
bindgen, header generation scans one file only, no FFI in target
subsets, trap/panic in an exported function exits the process.
Dynamic loading is the opt-in `use dl;` module (section 7).
**[Later]** entirely for the reference, except parsing `extern`
blocks so that std/dl-shaped files do not crash the front end.

### 9.3 Slice C additions (version unclear)

`LANGUAGE.md` ends with an unnumbered "slice C" section. It is not
dated, not in the header's 0.13-dev change list, and it contradicts
earlier sections in places. Treat every item as **[0.13-dev] until
probed on 0.12.0**, and note the contradictions as ambiguities:

- Pattern guards and or-patterns (section 3). Contradicts nothing
  directly, but exhaustiveness rules change.
- Let-else (section 3).
- `?` payload widening and bare conditions (section 3).
- `main` returning `Option<i64>` / `Result<i64, E>` — contradicts
  section 3's "`main` returns i64" and section 2's "`main` may not
  return a struct" framing.
- Const generics: `fn sum<const N: i64>(a: &[i64; N]) -> i64`,
  `struct Buf<const N: i64> { data: [i64; N] }`, turbofish
  `sum::<3>(&a)`, inference from `&[T; len]` and struct-literal array
  fields; lengths 1..256; array element types i64/bool/type-param
  (not f64); array fields used by index, not as whole values.
  Interacts with the array-length cap (64) and generic-alias
  rejection in ways the document does not reconcile.
- GATs: `type Item<'a>;` / `type Out<T>;`, matching impl bindings,
  projections, trait methods with lifetime parameters and `&'a self`
  receivers; one GAT parameter (lifetime xor type), no
  bounds/defaults. **Directly contradicts** section 2's "no GATs".
- HRTB: `for<'a> fn(&'a i64) -> i64` parameter types and
  `T: for<'a> Trait` bounds; lifetimes erased after declaration
  checking; at most two lifetimes in scope.
- Std iterator chain, lazy form: generic `Iterator` with associated
  `Item`, lazy `MapIter`/`FilterIter`, `RangeIter`, `VecIter`,
  `VecIterOf<T>`; method chaining on variables and temporaries
  (`iter.map(f).filter(p).fold(init, g)`, `.count()`, `.collect()`);
  map/filter lazy and snapshot-copy the receiver; terminals advance
  the receiver; free `iter_map`/`iter_filter` stay eager. Limits:
  one-word scalar items in lazy adapters (struct/enum/fn/reference/
  f64/f32 items unsupported, `Vec<f64>` bits not preserved); after a
  map/filter adapter a further `map` is same-type only and `fold`
  takes an i64 accumulator; iterators snapshot the Vec buffer (do
  not mutate/free while iterating). Generic fn types `fn(T) -> U`
  and projection fn types `fn(I::Item) -> U` in signatures; struct
  temporary receivers materialise a hidden copy (`&mut self`
  mutations hit the copy and are not written back); enum/scalar/
  reference temporary receivers unsupported. `std/README.md`
  describes the older eager i64 iterator chain, so README and slice
  C disagree on laziness and generality — a concrete instance of
  documentation version skew inside the tree.

### 9.4 Targets and CLI (context, not reference scope)

Primary target is x86-64 Linux: single binary emits a static ELF
directly (own assembler + ELF writer); `.s` output emits asm text;
stage0 seed emits asm only. ARM64/Wasm/Windows/macOS are a **subset
language** (fn/let/mut/return/if/else/while/break/continue, i64/bool,
arithmetic/comparison/logic/bitwise/shift, calls/recursion, plus
subset strings/buffers/externs/intrinsics): no struct/enum/string/
std/unsafe/borrow checking in the subset, different argument caps,
and verification is structural/host-stub only — none of it is a run
on Windows, macOS, or ARM hardware. The reference compiler targets
the full x86-64 language semantics; the subset backends are out of
scope, but corpus files written for the subset (for example
`examples/target_*.prr`) are also valid full-language programs and
make good Phase 1 cases.

CLI (all commands trilingual): `build|run|test|check`, `fmt`,
`version`, `help`, legacy `pirbaba input.prr [output]`, plus
stage1-only `lint`, `doc`, `miri`, `header`, package commands
(`add`/`fetch`/`publish`/`update`/`yank`/`unyank`/`owners`/`search`/
`info`/`keygen`/`inspect`/`extract`), incremental whole-program
build cache, per-function DWARF5 debug info, and a package registry
(local directory, plain HTTP, or HTTPS via native TLS; Ed25519/HMAC
signing; prebuilt `.prlib` reusable libraries per target). None of
this is reference scope except: the `--borrow-cert` flag (section
4.1), exit-code conventions (section 11), and the fact that
`use <name>;` can resolve to `vendor/<name>/src/lib.prr`, which
module resolution may need to mirror for corpus programs.

## 10. Known segfault-class bugs on released 0.12.0

These are the reported defect classes the reference exists in part to
contrast against. The reference must never reproduce the crash: on
each class it must produce a clean accept (with correct semantics)
or a clean trilingual reject, and the differential harness should
classify "product segfaults, reference answers" as a product bug
with the reference output as the expected behaviour. Status notes
distinguish released 0.12.0 from the 0.13-dev tree described by
`LANGUAGE.md`; where the documents read for these notes do not
settle the 0.13-dev status, that is said plainly.

| ID | Class | Released 0.12.0 | 0.13-dev tree |
|---|---|---|---|
| CL30 | Macro definition/invocation combined with a `let` binding and `use std;` segfaults the compiler (exit 139) instead of compiling or rejecting cleanly. | Segfault. | Not settled by `LANGUAGE.md`/`std/README.md` as read; macro hygiene is listed as a 0.13-dev change, which touches this area but does not by itself prove CL30 fixed. Probe before claiming. |
| CL44 | Thread stack has no guard page: stack overflow in a worker corrupts the control block or hangs instead of trapping cleanly. | No guard. | Fixed per `LANGUAGE.md` section 8: PROT_NONE guard page under every thread stack (default 1 MiB), overflow traps with SIGSEGV; no diagnostic handler yet, so the trap is a bare SIGSEGV, not a trilingual message. |
| CL48 | Out-parameter dereference segfault: writing through a `&mut` out-parameter (the CL27 bare-assignment / `*out = v` shape, section 3) segfaults. Reported during pirbaba-clap Step 14 work as a candidate problem for the creator chat. | Segfault. | Not settled by the documents read; treat as open until probed on a 0.13 build. Phase 1 must handle out-param writes correctly (section 12). |
| CL45 | `boraddo` (Banglish name of the std allocator entry, `std_alloc`) zero contract: allocator reuse is documented as zeroing (section 7), but on 0.12.0 at least one allocation path returned non-zeroed memory, so code relying on zeroed fresh allocation read stale bytes. This is a silent-corruption class rather than a direct segfault, grouped here because stale-pointer/zero assumptions are how it surfaces. | Zero contract violated on some path. | Zero-on-every-path is among the 0.13-dev fix batches; `LANGUAGE.md` section 7 states reuse-with-zeroing as the contract. The exact 0.12.0 failing path is not documented in the sources read; a differential case needs the original repro. |

General rule behind the table: `LANGUAGE.md` section 10 states the
compiler must never crash, hang, or trap on any input — exit 0 or 1
only — enforced by the fuzz gate. Every row above is a violation of
that stated invariant on the released compiler. The reference
compiler adopts the same invariant for itself, with no exceptions:
any input, however malformed, yields exit 0 (accepted) or exit 1
(rejected with diagnostic), never a panic, abort, or hang. In Rust
terms that means no `unwrap`/`expect`/indexing on input-derived
values in the front end, recursion bounded by the documented nesting
cap (section 11), and allocation sizes derived from input checked
against the documented caps.

## 11. Diagnostics, exit codes, and implementation limits

- Compile errors exit 1 and print, in order: `error at line:col`
  (codepoint column; with `path:` prefix for module files), then
  `EN:`, `BN:`, `Banglish:` messages, with source snippet and caret.
  Error classes: syntax, type, mut, borrow, unknown name, bounds,
  unsafe, use-of-moved, trait/impl/method, thread Send/Sync,
  nesting-too-deep, literal-out-of-range, macro, attribute/cfg,
  const, visibility/use, derive, FFI, preprocessor-output-too-large,
  lifetime, Send/Sync bound, Pin, drop-check. **[Ambiguous]** Exact
  message texts are not specified; differential comparison should
  compare accept/reject, error class, and position, not byte-exact
  prose, unless a case is specifically about diagnostics.
- Runtime traps exit 101 (overflow, division by zero, bounds,
  uncaught panic, deadlocked `block_on`, `trap()` builtin), with a
  trilingual trap diagnostic where the document says one is printed.
  `test` passes on exit 0 or 42; borrow-cert checker exits 42 valid /
  1 invalid / 2 usage-IO. Corpus programs conventionally return 42
  from `main` on success (all shipped examples do).
- Implementation limits are normative for the freeze draft;
  exceeding one is a clean compile error, never a crash:
  parse nesting depth <= 256; integer literal <= i64 max (section 1
  position rule); array length <= 64 (but see const generics);
  functions <= 16384 counting generic instances, externs, and
  synthesised closure/async fns (**[0.13-dev]** cap per header);
  expanded source <= 4 MiB; module depth <= 16; spliced segments
  <= 8192; distinct module files <= 256; main input <= 3 MiB; each
  spliced module <= 1 MiB; preprocessor output <= 4 MiB; macros
  <= 256 (arms <= 1024, params/args <= 4, expansion depth <= 32,
  hygiene caps 384 bindings / 96 KiB body per expansion); consts
  <= 512; const fns <= 256 (params <= 6, call depth <= 128);
  renames <= 512; registered structs <= 512; derive fields <= 64;
  struct fields <= 32; enum variants <= 32; tuple elements <= 8;
  closure captures <= 32 (borrow targets <= 4); static mut <= 64;
  argument-word caps per section 3. The reference should enforce
  the same caps at the same points so limit behaviour diffs cleanly.
- Conformance, product side: `tests/run.sh` (positive exit-42 cases
  in all three languages, reject cases with trilingual diagnostics
  in both compilers, runtime-trap cases, bootstrap stage2 == stage3
  byte-identical), `tests/fuzz.sh` (adversarial inputs; oracle exit
  0/1), `tests/conformance.sh` (full suite + deep fuzz + release
  surface). The reference corpus should mirror this shape: positive
  cases in all three spellings, reject cases, trap cases, and the
  section 10 segfault classes as regression cases.


## 12. Phase 1 reference core subset vs not-yet-covered

Phase 1 is a **checker/oracle core**, not a code generator. Its job
is to answer, for a corpus program: accept or reject (with error
class and position), and, for the borrow-certificate path, valid or
invalid — independently of the product compilers, in all three
spellings, without ever crashing. Execution, if included at all in
Phase 1, is a bounded interpreter over the same subset with abstract
values (no raw memory), sufficient to check `main` return values and
trap behaviour on scalar/struct/enum programs. Code generation to
ELF/asm, matching product output bytes, is explicitly not a goal at
any phase: the assembly self-host stays the product.

### 12.1 In Phase 1

1. **Lexer**: UTF-8 source, `.prr`; trilingual keyword mapping
   (section 1.1 plus sized-type triples); ASCII/Bangla/mixed decimal
   integer literals; float and char literals lexed (semantics per
   section 2.1); string literals with the documented escapes;
   `//` and `/* */` comments; identifiers per the >=128 rule.
   Reserved-vs-contextual handling as a per-word, per-position table
   (section 1.2), not a lexer keyword set.
2. **Parser**: items (fn, struct, enum, trait, impl, const, type
   alias recognised), statements and expressions of section 3,
   patterns for plain `match`, turbofish, `?`, cast, field/index/
   call/method-call, references and raw-pointer types in type
   position, `unsafe` fn/block, `defer`, attributes recognised
   (`derive`/`cfg`/`inline`/`allow`) even where their semantics are
   deferred. Nesting cap 256 enforced as a clean error.
3. **Module splice**: `mod`/`use` with dedup, cycle safety, search
   order, segment file origins, `use std;` resolving to the product
   std tree read-only, `as` renames in their documented forms.
   Forward references within a segment (CL4) with the documented
   exceptions (generic fn define-before-use, impl before method
   callers, macro/const/static registration order).
4. **Type checker**: i64/bool/f64/f32/char/sized ints, `&str`,
   arrays, tuples, slices, references, structs (incl. `priv` field
   file check), enums, `Option`/`Result`, simple generics
   (monomorphisation-equivalent checking over i64/bool/composite-by-
   reference), plain traits/impls/methods with conformance checks,
   `&dyn Trait` recognised and object-safety checked if dyn examples
   are in the corpus, fn-value types recognised. Literal coercion
   rules (sized-int fitting, u64/usize range extension, float
   literal in f32 position), `mut` enforcement, argument-word cap,
   struct/enum size caps, main signature check.
5. **Borrow/move checker (core discipline)**: shared XOR mutable,
   NLL-style last-use release, call-argument borrow release and
   holder pinning, block-scope holder release, dangling-local and
   scope-depth rejection, move/use-after-move/revive, partial-move
   top-level field masking, `&mut` holder transfer vs reborrow,
   disjoint top-level field borrows, elided reference returns
   (one-parameter and `&self` cases), out-param writes through
   `&mut` parameters (CL27 shape, CL48 regression). CFG joins for
   if/match/while in the documented shape. Where the product's
   exact algorithm is undocumented (holder-target cap 4, textual
   fallback), Phase 1 implements the documented rules and records
   divergences for classification instead of mimicking caps blindly.
6. **Const evaluation**: const items, scalar const expressions,
   `cfg!` in const context, overflow/div-zero/bad-shift rejection.
7. **Macro handling, minimal and crash-proof**: macro definitions
   and invocations parsed; either simple textual expansion with
   arity selection (no hygiene) or an explicit "unsupported in
   reference Phase 1" reject — but never a crash, and specifically
   never the CL30 shape (macro + `let` + `use std;`) crashing.
   The choice must be visible in differential output so a reference
   limitation is not reported as a product bug.
8. **Borrow-certificate checker**: Rust re-implementation of
   `tools/borrow_cert_check.prr` semantics (section 4.1), same
   accept/reject set, same caps, exit-code convention mirrored in
   the harness.
9. **Diagnostics**: `error at path:line:col`, snippet + caret,
   `EN:`/`BN:`/`Banglish:` lines, error classes of section 11.
   Exit 0 accept / 1 reject on every input, no panics.
10. **Differential harness contract** (documented here, built
    elsewhere): corpus cases in all three spellings; compare
    accept/reject, error class, position; trap/exit-code comparison
    where execution is available; section 10 classes as named
    regression cases; every divergence classified as product bug,
    reference bug, documented conservative rejection, or
    undocumented behaviour needing a ruling.

### 12.2 Not yet covered (Later, in rough dependency order)

- Full drop execution and drop-flag semantics; `impl Drop` checking
  beyond recognition; Vec/Map element-drop accounting.
- Lifetimes beyond elision: explicit lifetime parameters, outlives
  solving, variance, drop check, Pin, auto traits as bounds
  (Send/Sync derivation needed when thread spawn checking lands).
- Associated types, supertraits, generic methods, method
  overloading (CL12), enum/generic impls beyond the plain form,
  GATs, HRTB, const generics.
- Closures with capture-mode inference; fn values beyond recognition;
  async/await, futures/tasks, cancellation/select, executor model.
- Threads: spawn checking in full, thread locals, execution.
- Macros with hygiene, derive code generation, const fn, static mut,
  type-alias full semantics.
- Panic unwinding execution; FFI import/export checking beyond
  parsing; raw-pointer deref/arithmetic execution; unsafe builtin
  execution (abstract-allocation interpreter at most).
- Std execution or reimplementation (allocator, net, TLS, HTTP,
  WebSocket, JSON, SQLite, regex, unicode tables, env/process).
  Std is checked as source, not reimplemented.
- Slice C surface (guards/or-patterns, let-else, `?` widening,
  Option/Result main, const generics, GATs, HRTB, lazy iterators)
  until its version status against 0.12.0 is probed.
- Target-subset backends (ARM64/Wasm/Windows/macOS), CLI/package/
  registry/cache/lint/doc/miri tooling, debug info, prebuilt
  libraries. Out of scope for the reference as such.
- Byte-exact diagnostic prose and trap message text.

Anything in 12.2 that Phase 1 encounters in a corpus program must
produce an explicit unsupported-feature reject naming the feature,
never a silent accept and never a crash. That rule is what keeps
differential results interpretable while coverage grows.

## 13. Where the spec describes 0.13-dev beyond released 0.12.0

Known or strongly indicated 0.13-dev-only items, from the
`LANGUAGE.md` header change list, dated fix batches, and section 10:

- Header list: movq literal-to-slot store fix; R1-R22 ripgrep dogfood
  fixes including std env/process/unicode/dl; `&&`/`||` short-circuit
  operators; 16384-function cap; P9 large-frame miscompile fix;
  registry sparse index/search/info and install UX; macro hygiene;
  iterator chaining; std JSON + HTTP + WebSocket; speed slice.
  Several of these (env/process/unicode/dl, JSON/HTTP/WebSocket)
  mean the **std surface in section 7 is partly 0.13-dev**: a corpus
  program using `env_get`, `process_run`, unicode classification,
  `use dl;`, JSON, HTTP, or WebSocket may simply not exist on
  released 0.12.0. Verify per module before diffing.
- CL41-CL47 fix batch (including CL44 thread-stack guard page and
  CL45 `boraddo` zero-on-every-path) merged in 0.13-dev, unreleased.
  CL42 (`process_exit` via exit_group) and CL43 (vendor-tree
  refresh) are in the same batch.
- Slice C (section 9.3) in full: undated, contradicts earlier
  sections, presumed 0.13-dev or later until probed.
- Anything tagged with a problem ID above the 0.12.0 cut (CL ids in
  the high 30s and 40s, R23/R24 reserved-word rework, R25 load64
  index semantics, R30 u64 wrapping) needs a per-item version check;
  the document rarely states which release each fix landed in.
  R23/R24 in particular change which programs compile at all.

Practical consequence: the differential baseline must be pinned.
"Reference vs `LANGUAGE.md`" and "reference vs released 0.12.0
binary" are different comparisons, and a divergence of the second
kind may be a documented 0.13-dev change rather than a bug in either
implementation. Every corpus result should record which product
version produced it.

## 14. Ambiguities and undocumented areas (consolidated)

Each item below is a place where `LANGUAGE.md` (plus examples and
`std/README.md`) does not settle behaviour the reference must decide.
They are ordered roughly by how early Phase 1 will hit them.

- **A1. No formal grammar.** Precedence/associativity are given only
  for the bitwise chain; statement/expression boundaries, semicolon
  rules, match-arm separators, struct-literal-in-condition parsing,
  and pattern grammar are reconstructive. Every parser corner is a
  differential case, not a spec lookup.
- **A2. No per-feature version tags.** The document describes
  0.13-dev as a whole; individual features (most CL/R fixes, slice C,
  half of std) carry no release marker. See section 13.
- **A3. Internal contradictions.** Reserved vs contextual words
  (section 1 vs section 4, section 1.2 above); GATs ("no GATs" vs
  slice C GATs); `main` return type (i64 vs Option/Result); array
  length cap 64 vs const-generic lengths 1..256; iterator laziness
  (`std/README.md` eager i64 vs slice C lazy generic); referenceable
  types (core statement vs scattered additions). The document's own
  rule — test suite wins — means these need probing, not reading.
- **A4. Spelling inventory incomplete.** Load-bearing words
  (`static`, `extern`, `where`, `Drop`, `Send`/`Sync`/`Unpin`,
  `forget`, `cast`, every unsafe builtin and std name) are absent
  from the section 1 table; completeness of the trilingual surface
  cannot be verified from the document alone.
- **A5. Lexical corners.** Identifier start/continue rules beyond
  ">= 128", Unicode normalisation, block-comment nesting, hex and
  digit-separator literals, exact float-literal grammar and
  rounding (not correctly rounded beyond ~19 digits; algorithm
  unstated), invalid UTF-8 in source and in `&str` via `\xHH`,
  surrogate handling in `\u{...}` for strings (char literals state
  rejection; strings do not).
- **A6. Inference and coercion.** `let` without annotation, generic
  inference order and failure modes, overload resolution details
  beyond the stated ranking, the full coercion list and where each
  coercion applies, expected-type propagation into literals/
  constructors/closures (known to fail in overloaded calls and
  generic constructors). No unification rules are given.
- **A7. Evaluation order and observable quirks.** Argument/operand/
  field evaluation order unspecified; defer argument evaluation at
  cleanup time and shadow-slot reading are documented quirks whose
  full extent (drop interleaving, panic paths) is only sketched;
  division/modulo rounding for negatives unstated; trap message
  texts unstated.
- **A8. Borrow checker exactness.** The documented discipline is
  clear; the exact acceptance boundary is not (holder-target cap 4,
  textual fallback triggers, inline/generic-body exemptions, pinning
  order limits, partial-move masking gaps, literal loop-carried
  check). Acceptance in corners is implementation-defined; see
  section 4.
- **A9. Layout and ABI.** Struct/enum/fat-pointer layout, tag
  values, bool representation, drop-flag placement, sret details
  beyond the fragments given. Behavioural diffing does not need
  layout; certificate/prebuilt work might.
- **A10. Std signatures and revision skew.** `std/README.md` and
  `LANGUAGE.md` summarise; neither is a signature list, `std/math.prr`
  is unsummarised, and the tree's std is 0.13-dev while the released
  compiler's std is 0.12.0. Exact signatures must be extracted from
  source at a pinned revision.
- **A11. Unsafe builtin contracts.** No single signature/spelling
  table; `syscall` conventions, `runtime_cell` numbering beyond
  allocator cells 0-3, `clone_thread`, and atomic memory ordering
  ("seq-cst intent") are implementation contracts.
- **A12. Async/thread scheduling and soundness holes.** Executor
  order beyond select-arm polling, timer granularity, cancellation
  sentinel typing, unscoped thread `&T` use-after-free, i64 forged
  pointers. Documented as limits, but the reference must decide
  whether to reproduce, reject, or flag each.
- **A13. Macro/derive/inline exactness.** Fragment specifiers
  ignored (so macro "types" mean nothing), hygiene caps and
  non-renamed categories, derive Debug output format, inline
  eligibility and its borrow-check visibility. CL30's 0.13-dev
  status is in this bucket.
- **A14. Module splice identity.** Dedup canonicalisation,
  search-order ties, textual alias-substitution guards, vendor
  resolution, and `priv` file-origin through macro/inline expansion
  are partly specified at best.
- **A15. Certificate format.** Specified only by the checker source;
  no versioning statement tying cert format, checker, and compiler
  releases together.
- **A16. Known-bug repros.** CL30/CL48/CL45 are described by class,
  not by minimal repro program, in the sources read. Differential
  regression cases need the original repros from the dogfood chats
  (pirbaba-clap for CL48, pirbaba-ripgrep/clap problem lists for the
  CL series) before they can be pinned as corpus entries.

## 15. Summary for the reference implementer

Pirbaba as documented is a large, Rust-shaped, trilingual systems
language: ownership/borrow/move/drop, generics, traits, dyn, closures,
async, threads, macros, FFI, and a std that reaches from allocator to
TLS 1.3 and a native SQLite engine — described by a freeze draft that
is honest about its limits, ahead of the released compiler, and
occasionally in disagreement with itself. The reference compiler's
value is independence: a clean-room checker for a named core subset,
a borrow-certificate verifier, and a differential oracle that never
crashes where the product has (CL30, CL44, CL48, CL45). Phase 1
(section 12.1) is deliberately the smallest subset that makes those
three roles real; everything else is named, deferred, and rejected
explicitly rather than silently accepted. Where this document and a
pinned product binary disagree, record the divergence and classify
it; do not quietly bend the reference to match, and do not report a
reference limitation as a product bug.

## Phase 2 evidence addendum (2026-12-22, CI 50981002025)

Measured against released Pirbaba 0.12.0, corpus 65 programs:
56 agree / 7 diverge / 2 contrast; fuzz 300/300 agree.

- Async (block_on/spawn/lazy order), dyn dispatch, module splice
  and alias, Map/Box, math, env overlay, file roundtrip, and
  Banglish/Bangla spellings all agree with 0.12.0 as modelled.
- String-depth and unicode std surfaces documented in the current
  tree are rejected by 0.12.0 (REF-5/REF-6): the documented std
  surface is ahead of the released compiler; treat LANGUAGE.md
  std lists as 0.13-dev-inclusive until the creator rules.
- Match-as-value-expression and enum-typed parameters are
  reference-accepted, 0.12-rejected (REF-7 ambiguity).
- REF-1 (second qualified-pattern enum match) reproduces across
  two enum types; same-variable-twice is a move reject on both.
- Borrow-certificate grammar/digest were recovered from the
  product checker header (de facto spec); the real 0.12.0 cert
  for corpus/20 verifies under that grammar (loans 0).
