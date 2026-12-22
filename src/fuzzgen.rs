//! Seeded differential-fuzz program generation, divergence
//! classification, and parser fuzzing (Phase 2, worker B).
//!
//! Design rules for generated programs:
//! - Deterministic: same `(seed, index)` always yields the same source.
//!   No input, environment, time, or randomness at run time.
//! - Bounded: loops have small literal bounds, recursion depth is a
//!   small literal, divisors are non-zero literals, shifts are small,
//!   and expression magnitudes are tracked during generation so valid
//!   programs do not overflow `i64` or trap. Exit codes are normalised
//!   into `0..=200` so OS 8-bit exit truncation cannot hide a
//!   divergence.
//! - Shapes are modelled on corpus programs that released Pirbaba
//!   0.12.0 is already known to accept/reject (see `corpus/`), and
//!   deliberately avoid known spec ambiguities (REF-2 compound
//!   assignment, REF-3 index assignment / repeat literals) so a
//!   divergence points at behaviour, not at an undocumented corner.
//!   The one deliberate exception is `enum_match`, which sometimes
//!   emits the two-qualified-match shape behind open finding REF-1;
//!   those divergences are expected findings, separable by shape name.
//! - Invalid variants are single-fault mutations of otherwise valid
//!   programs (type error, use-after-move, borrow conflict, unknown
//!   name, wrong arg count, non-exhaustive match, immutable assign),
//!   so accept/reject disagreement localises the fault.

/// SplitMix64-seeded xorshift64* — tiny, deterministic, no deps.
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        // SplitMix64 finaliser so nearby seeds decorrelate; force odd
        // non-zero state for xorshift.
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Rng { state: z | 1 }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform-ish value in `0..n` (`n` must be non-zero; 0 yields 0).
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            return 0;
        }
        self.next_u64() % n
    }

    /// Value in `lo..=hi` (inclusive). `lo > hi` yields `lo`.
    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        let span = (hi - lo + 1) as u64;
        lo + self.below(span) as i64
    }

    pub fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        if items.is_empty() {
            return "";
        }
        items[self.below(items.len() as u64) as usize]
    }

    /// True with roughly `pct` percent probability.
    pub fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// Generator intends a valid program that runs to completion.
    Run,
    /// Generator intends a single-fault program both compilers reject.
    Reject,
}

impl Expect {
    pub fn as_str(self) -> &'static str {
        match self {
            Expect::Run => "run",
            Expect::Reject => "reject",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Generated {
    pub index: usize,
    pub shape: &'static str,
    pub expect: Expect,
    pub source: String,
}

/// Valid shape names, in cycle order. Slot `index % 16` picks the
/// shape: slots 0..12 valid (this list), slots 12..16 invalid, so any
/// count >= 16 covers every shape and ~25% of programs are invalid
/// variants regardless of seed.
pub const VALID_SHAPES: [&str; 12] = [
    "arith",
    "loops",
    "recursion",
    "struct_impl",
    "enum_match",
    "strings_std",
    "vec_array",
    "borrows",
    "closure_tuple_option",
    "banglish",
    "generics",
    "result_question",
];

pub const INVALID_SHAPES: [&str; 7] = [
    "invalid_type_mismatch",
    "invalid_use_after_move",
    "invalid_borrow_conflict",
    "invalid_unknown_name",
    "invalid_wrong_arg_count",
    "invalid_nonexhaustive_match",
    "invalid_immutable_assign",
];

const CYCLE: usize = 16;

pub fn generate(seed: u64, count: usize) -> Vec<Generated> {
    (0..count).map(|i| generate_one(seed, i)).collect()
}

pub fn generate_one(seed: u64, index: usize) -> Generated {
    // Per-program stream: seed mixed with index, so program i does not
    // depend on how many programs were generated before it.
    let mut rng = Rng::new(seed ^ (index as u64).wrapping_mul(0xA24B_AED4_963E_E407));
    let slot = index % CYCLE;
    let (shape, expect, body) = if slot < VALID_SHAPES.len() {
        let shape = VALID_SHAPES[slot];
        (shape, Expect::Run, gen_valid(shape, &mut rng))
    } else {
        // Rotate invalid kinds across cycles so all seven appear.
        let kind = INVALID_SHAPES[(index / CYCLE + slot) % INVALID_SHAPES.len()];
        (kind, Expect::Reject, gen_invalid(kind, &mut rng))
    };
    let source = format!(
        "// fuzz seed={seed} index={index} shape={shape} expect={}\n{body}",
        expect.as_str()
    );
    Generated {
        index,
        shape,
        expect,
        source,
    }
}

/// Append the normalising tail: `return |var| % 201;` (`var` must be
/// a mutable i64 local). Keeps exit codes inside one OS byte.
fn push_return(lines: &mut Vec<String>, var: &str) {
    lines.push(format!("  if {var} < 0 {{ {var} = 0 - {var}; }}"));
    lines.push(format!("  return {var} % 201;"));
}

fn join(lines: Vec<String>) -> String {
    let mut s = lines.join("\n");
    s.push('\n');
    s
}

/// Bounded integer expression over `a`, `b`, `c` (each |v| <= 20) and
/// small literals. Returns (source, magnitude bound); multiplication
/// is only chosen when the bound stays far from i64 overflow, and
/// division/modulo divisors are non-zero literals, so the expression
/// can never trap.
fn gen_expr(rng: &mut Rng, depth: u32) -> (String, i64) {
    if depth == 0 || rng.chance(30) {
        if rng.chance(55) {
            (rng.pick(&["a", "b", "c"]).to_string(), 20)
        } else {
            let v = rng.range(1, 30);
            (v.to_string(), v)
        }
    } else {
        let (lhs, lb) = gen_expr(rng, depth - 1);
        match rng.below(5) {
            0 => {
                let (rhs, rb) = gen_expr(rng, depth - 1);
                (format!("({lhs} + {rhs})"), lb + rb)
            }
            1 => {
                let (rhs, rb) = gen_expr(rng, depth - 1);
                (format!("({lhs} - {rhs})"), lb + rb)
            }
            2 => {
                let (rhs, rb) = gen_expr(rng, depth - 1);
                if lb.saturating_mul(rb) <= 100_000 {
                    (format!("({lhs} * {rhs})"), lb * rb)
                } else {
                    (format!("({lhs} + {rhs})"), lb + rb)
                }
            }
            3 => {
                let d = rng.range(2, 9);
                (format!("({lhs} / {d})"), lb / 2 + 1)
            }
            _ => {
                let d = rng.range(2, 17);
                (format!("({lhs} % {d})"), d)
            }
        }
    }
}

fn gen_valid(shape: &str, rng: &mut Rng) -> String {
    match shape {
        "loops" => gen_loops(rng),
        "recursion" => gen_recursion(rng),
        "struct_impl" => gen_struct_impl(rng),
        "enum_match" => gen_enum_match(rng),
        "strings_std" => gen_strings_std(rng),
        "vec_array" => gen_vec_array(rng),
        "borrows" => gen_borrows(rng),
        "closure_tuple_option" => gen_closure_tuple_option(rng),
        "banglish" => gen_banglish(rng),
        "generics" => gen_generics(rng),
        "result_question" => gen_result_question(rng),
        // "arith" and any future unknown name fall back to arithmetic,
        // which is always a valid program.
        _ => gen_arith(rng),
    }
}

fn gen_arith(rng: &mut Rng) -> String {
    let (a, b, c) = (rng.range(2, 20), rng.range(2, 20), rng.range(2, 20));
    let (expr, _) = gen_expr(rng, 3);
    let (expr2, _) = gen_expr(rng, 2);
    let shift = rng.range(1, 6);
    let mask = rng.range(3, 60);
    // Exact binary fractions only: f64 equality is then portable.
    let f1 = rng.pick(&["0.5", "1.5", "2.25", "3.75"]);
    let f2 = rng.pick(&["0.25", "0.5", "1.25", "2.5"]);
    let mut lines = vec![
        "fn main() -> i64 {".to_string(),
        format!("  let a: i64 = {a};"),
        format!("  let b: i64 = {b};"),
        format!("  let c: i64 = {c};"),
        format!("  let mut total: i64 = {expr};"),
        format!("  if a < b + c {{ total = total + {expr2}; }} else {{ total = total - 3; }}"),
        format!("  total = total + ((a & {mask}) | (b ^ c)) + (1 << {shift}) - (64 >> 2);"),
        format!("  let x: f64 = {f1};"),
        format!("  let y: f64 = {f2};"),
        "  if x + y > x { total = total + cast::<i64>((x + y) * 4.0); }".to_string(),
        "  if a == b || b != c { total = total + 5; }".to_string(),
    ];
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_loops(rng: &mut Rng) -> String {
    let outer = rng.range(3, 8);
    let inner = rng.range(3, 9);
    let skip = rng.range(2, outer);
    let stop = rng.range(2, inner);
    let t1 = rng.range(50, 90);
    let t2 = rng.range(20, 49);
    let mut lines = vec![
        "fn points(score: i64) -> i64 {".to_string(),
        format!("  if score >= {t1} {{ return 4; }}"),
        format!("  else if score >= {t2} {{ return 3; }}"),
        "  else if score >= 10 { return 2; }".to_string(),
        "  else { return 1; }".to_string(),
        "}".to_string(),
        "fn main() -> i64 {".to_string(),
        "  let mut total: i64 = 0;".to_string(),
        "  let mut i: i64 = 0;".to_string(),
        format!("  while i < {outer} {{"),
        "    i = i + 1;".to_string(),
        format!("    if i == {skip} {{ continue; }}"),
        "    let mut j: i64 = 0;".to_string(),
        format!("    while j < {inner} {{"),
        "      j = j + 1;".to_string(),
        format!("      if j > {stop} {{ break; }}"),
        "      total = total + i + j;".to_string(),
        "    }".to_string(),
        "  }".to_string(),
        format!(
            "  total = total + points({}) + points({}) + points(5);",
            t1 + 5,
            t2 + 2
        ),
    ];
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_recursion(rng: &mut Rng) -> String {
    let n = rng.range(6, 12);
    let base = rng.range(0, 3);
    let k = rng.range(2, 9);
    let mut lines = vec![
        "fn f(n: i64) -> i64 {".to_string(),
        format!("  if n < 2 {{ return n + {base}; }}"),
        "  return f(n - 1) + f(n - 2);".to_string(),
        "}".to_string(),
        "fn scale(x: i64, k: i64) -> i64 { return x * k; }".to_string(),
        "fn main() -> i64 {".to_string(),
        format!("  let mut total: i64 = f({n}) + scale({k}, 3);"),
    ];
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_struct_impl(rng: &mut Rng) -> String {
    let start = rng.range(0, 30);
    let step = rng.range(1, 9);
    let bumps = rng.range(1, 6);
    let extra = rng.range(0, 20);
    let mut lines = vec![
        "struct Counter { value: i64, step: i64 }".to_string(),
        "impl Counter {".to_string(),
        "  fn get(&self) -> i64 { return self.value; }".to_string(),
        "  fn bump(&mut self) -> i64 {".to_string(),
        "    self.value = self.value + self.step;".to_string(),
        "    return self.value;".to_string(),
        "  }".to_string(),
        "}".to_string(),
        "fn main() -> i64 {".to_string(),
        format!("  let mut c: Counter = Counter {{ value: {start}, step: {step} }};"),
        "  let mut total: i64 = 0;".to_string(),
        "  let mut i: i64 = 0;".to_string(),
        format!("  while i < {bumps} {{"),
        "    total = total + c.bump();".to_string(),
        "    i = i + 1;".to_string(),
        "  }".to_string(),
        format!("  total = total + c.get() + {extra};"),
    ];
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_enum_match(rng: &mut Rng) -> String {
    // Payload + unit variants. Half the time a second match on a
    // second enum variable with qualified patterns (the REF-1 shape);
    // otherwise a single match, which Phase 1 showed agrees.
    let payload = rng.range(5, 60);
    let first = rng.pick(&["Go", "Stop", "Wait"]);
    let first_init = if first == "Go" {
        format!("Signal::Go({payload})")
    } else {
        format!("Signal::{first}")
    };
    let two_matches = rng.chance(50);
    let wildcard = rng.chance(40);
    let mut lines = vec![
        "enum Signal { Stop, Go(i64), Wait }".to_string(),
        "fn main() -> i64 {".to_string(),
        format!("  let a: Signal = {first_init};"),
        "  let mut total: i64 = 0;".to_string(),
        "  match a {".to_string(),
        "    Signal::Go(v) => { total = total + v; }".to_string(),
        "    Signal::Stop => { total = total + 3; }".to_string(),
    ];
    if wildcard {
        lines.push("    _ => { total = total + 7; }".to_string());
    } else {
        lines.push("    Signal::Wait => { total = total + 7; }".to_string());
    }
    lines.push("  }".to_string());
    if two_matches {
        let second = rng.pick(&["Go", "Stop", "Wait"]);
        let second_init = if second == "Go" {
            format!("Signal::Go({})", rng.range(5, 60))
        } else {
            format!("Signal::{second}")
        };
        lines.push(format!("  let b: Signal = {second_init};"));
        lines.push("  match b {".to_string());
        lines.push("    Signal::Go(v) => { total = total + v; }".to_string());
        lines.push("    Signal::Stop => { total = total + 11; }".to_string());
        if wildcard {
            lines.push("    _ => { total = total + 13; }".to_string());
        } else {
            lines.push("    Signal::Wait => { total = total + 13; }".to_string());
        }
        lines.push("  }".to_string());
    }
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_strings_std(rng: &mut Rng) -> String {
    let word = rng.pick(&["pirbaba", "fuzz", "bangla", "oracle", "signal", "compiler"]);
    let n = rng.range(3, 90);
    let extra = rng.range(0, 30);
    let defer = rng.chance(40);
    let mut lines = vec!["use std;".to_string()];
    if defer {
        lines.push("fn note() -> i64 {".to_string());
        lines.push("  let w: i64 = println(\"deferred\");".to_string());
        lines.push("  return w;".to_string());
        lines.push("}".to_string());
    }
    lines.push("fn len_plus(s: &str, extra: i64) -> i64 {".to_string());
    lines.push("  return s.len() + extra;".to_string());
    lines.push("}".to_string());
    lines.push("fn main() -> i64 {".to_string());
    if defer {
        lines.push("  defer note();".to_string());
    }
    lines.push(format!("  let word: &str = \"{word}\";"));
    lines.push(format!("  let w1: i64 = println(\"fuzz-{word}\");"));
    lines.push(format!("  let w2: i64 = println_i64({n});"));
    lines.push("  let w3: i64 = print(\"end\");".to_string());
    lines.push("  let w4: i64 = println(\"\");".to_string());
    lines.push(format!(
        "  let mut total: i64 = len_plus(word, {extra}) + {n} % 7;"
    ));
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_vec_array(rng: &mut Rng) -> String {
    let pushes = rng.range(2, 6);
    let mut lines = vec![
        "use std;".to_string(),
        "fn main() -> i64 {".to_string(),
        "  let mut v: Vec<i64> = vec_new::<i64>();".to_string(),
        "  let a0: i64 = vec_init(&mut v);".to_string(),
    ];
    for i in 0..pushes {
        let v = rng.range(1, 40);
        lines.push(format!("  let p{i}: i64 = vec_push(&mut v, {v});"));
    }
    let idx = rng.range(0, pushes - 1);
    lines.push("  let mut total: i64 = 0;".to_string());
    lines.push(format!("  match vec_get(&v, {idx}) {{"));
    lines.push("    Some(x) => { total = total + x; }".to_string());
    lines.push("    None => { total = total + 1; }".to_string());
    lines.push("  }".to_string());
    lines.push(format!(
        "  if vec_len(&v) == {pushes} {{ total = total + 10; }}"
    ));
    lines.push("  let f: i64 = vec_free(&mut v);".to_string());
    // Array literal + index loop (corpus 07 shape; no index-assign,
    // no repeat literal — REF-3 ambiguity avoided).
    let arr: Vec<String> = (0..5).map(|_| rng.range(1, 30).to_string()).collect();
    lines.push(format!("  let arr: [i64; 5] = [{}];", arr.join(", ")));
    lines.push("  let mut i: i64 = 0;".to_string());
    lines.push("  while i < 5 {".to_string());
    lines.push("    total = total + arr[i];".to_string());
    lines.push("    i = i + 1;".to_string());
    lines.push("  }".to_string());
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_borrows(rng: &mut Rng) -> String {
    let start = rng.range(0, 50);
    let add = rng.range(1, 15);
    let rounds = rng.range(1, 5);
    let mut lines = vec![
        "fn bump(p: &mut i64, by: i64) -> i64 {".to_string(),
        "  *p = *p + by;".to_string(),
        "  return *p;".to_string(),
        "}".to_string(),
        "fn read(p: &i64) -> i64 { return *p; }".to_string(),
        "fn main() -> i64 {".to_string(),
        format!("  let mut x: i64 = {start};"),
        "  let mut total: i64 = 0;".to_string(),
        "  let mut i: i64 = 0;".to_string(),
        format!("  while i < {rounds} {{"),
        format!("    total = total + bump(&mut x, {add});"),
        "    total = total + read(&x);".to_string(),
        "    i = i + 1;".to_string(),
        "  }".to_string(),
        // Sequential (non-overlapping) shared then mutable borrow.
        "  let r: &i64 = &x;".to_string(),
        "  total = total + *r;".to_string(),
    ];
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_closure_tuple_option(rng: &mut Rng) -> String {
    let coeff = rng.range(2, 6);
    let base = rng.range(3, 30);
    let even = rng.range(10, 60) * 2;
    let mut lines = vec![
        "fn halve_even(n: i64) -> Option<i64> {".to_string(),
        "  if n % 2 == 1 { return None; }".to_string(),
        "  return Some(n / 2);".to_string(),
        "}".to_string(),
        "fn main() -> i64 {".to_string(),
        format!("  let scale: fn(i64) -> i64 = |x: i64| -> i64 {{ return x * {coeff}; }};"),
        "  let inc: fn(i64) -> i64 = |x: i64| -> i64 { return x + 1; };".to_string(),
        format!("  let pair: (i64, bool) = ({base}, true);"),
        "  let (n, flag) = pair;".to_string(),
        "  let mut total: i64 = inc(scale(n));".to_string(),
        "  if flag { total = total + 2; }".to_string(),
        format!("  match halve_even({even}) {{"),
        "    Some(v) => { total = total + v; }".to_string(),
        "    None => { total = total + 1; }".to_string(),
        "  }".to_string(),
        format!("  match halve_even({}) {{", even + 1),
        "    Some(v) => { total = total + v; }".to_string(),
        "    None => { total = total + 4; }".to_string(),
        "  }".to_string(),
    ];
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_banglish(rng: &mut Rng) -> String {
    // Corpus 13 shape: kaj/mul/dhoro bodlano/jotokkhon/jodi/nahole/
    // ferot/songkhya. Exercises trilingual normalisation differentially.
    let bound = rng.range(3, 9);
    let add = rng.range(2, 15);
    let threshold = rng.range(20, 120);
    join(vec![
        "kaj jog(a: songkhya, b: songkhya) -> songkhya { ferot a + b; }".to_string(),
        "kaj mul() -> songkhya {".to_string(),
        "  dhoro bodlano mot: songkhya = 0;".to_string(),
        "  dhoro bodlano i: songkhya = 1;".to_string(),
        format!("  jotokkhon i <= {bound} {{"),
        format!("    mot = mot + jog(i, {add});"),
        "    i = i + 1;".to_string(),
        "  }".to_string(),
        format!("  jodi mot >= {threshold} {{ ferot mot % 201; }} nahole {{ ferot mot; }}"),
        "}".to_string(),
    ])
}

fn gen_generics(rng: &mut Rng) -> String {
    let v = rng.range(10, 80);
    let w = rng.range(1, 50);
    let mut lines = vec![
        "fn id<T>(x: T) -> T { return x; }".to_string(),
        "fn pick_first<T>(a: T, b: T) -> T { return a; }".to_string(),
        "fn main() -> i64 {".to_string(),
        format!("  let mut total: i64 = id::<i64>({v});"),
        "  if id(true) == true { total = total + 1; }".to_string(),
        format!("  if pick_first({w}, 99) == {w} {{ total = total + 2; }}"),
        format!("  total = total + id({});", rng.range(1, 20)),
    ];
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_result_question(rng: &mut Rng) -> String {
    let a = rng.range(5, 50);
    let b = rng.range(5, 50);
    let bad = rng.range(1, 20);
    let mut lines = vec![
        "fn require_positive(n: i64) -> Result<i64, i64> {".to_string(),
        "  if n <= 0 { return Err(0 - n); }".to_string(),
        "  return Ok(n);".to_string(),
        "}".to_string(),
        "fn compute() -> Result<i64, i64> {".to_string(),
        format!("  let a: i64 = require_positive({a})?;"),
        format!("  let b: i64 = require_positive({b})?;"),
        "  return Ok(a + b);".to_string(),
        "}".to_string(),
        "fn main() -> i64 {".to_string(),
        "  let mut total: i64 = 0;".to_string(),
        "  match compute() {".to_string(),
        "    Ok(v) => { total = total + v; }".to_string(),
        "    Err(e) => { total = total + e; }".to_string(),
        "  }".to_string(),
        format!("  match require_positive(0 - {bad}) {{"),
        "    Ok(v) => { total = total + v; }".to_string(),
        format!("    Err(e) => {{ if e == {bad} {{ total = total + 2; }} }}"),
        "  }".to_string(),
    ];
    push_return(&mut lines, "total");
    lines.push("}".to_string());
    join(lines)
}

fn gen_invalid(kind: &str, rng: &mut Rng) -> String {
    let v = rng.range(2, 60);
    let lines: Vec<String> = match kind {
        "invalid_use_after_move" => vec![
            "struct Boxed { value: i64 }".to_string(),
            "fn main() -> i64 {".to_string(),
            format!("  let a: Boxed = Boxed {{ value: {v} }};"),
            "  let b: Boxed = a;".to_string(),
            "  return a.value + b.value;".to_string(),
            "}".to_string(),
        ],
        "invalid_borrow_conflict" => vec![
            "fn main() -> i64 {".to_string(),
            format!("  let mut x: i64 = {v};"),
            "  let r: &i64 = &x;".to_string(),
            "  let m: &mut i64 = &mut x;".to_string(),
            "  return *r + *m;".to_string(),
            "}".to_string(),
        ],
        "invalid_unknown_name" => vec![
            "fn main() -> i64 {".to_string(),
            format!("  let x: i64 = {v};"),
            "  return x + nosuchvar;".to_string(),
            "}".to_string(),
        ],
        "invalid_wrong_arg_count" => vec![
            "fn add(a: i64, b: i64) -> i64 { return a + b; }".to_string(),
            "fn main() -> i64 {".to_string(),
            format!("  return add({v});"),
            "}".to_string(),
        ],
        "invalid_nonexhaustive_match" => vec![
            "enum Switch { On, Off }".to_string(),
            "fn main() -> i64 {".to_string(),
            "  let s: Switch = Switch::On;".to_string(),
            "  let mut total: i64 = 0;".to_string(),
            "  match s {".to_string(),
            format!("    On => {{ total = {v}; }}"),
            "  }".to_string(),
            "  return total;".to_string(),
            "}".to_string(),
        ],
        "invalid_immutable_assign" => vec![
            "fn main() -> i64 {".to_string(),
            format!("  let x: i64 = {v};"),
            format!("  x = {};", v + 1),
            "  return x;".to_string(),
            "}".to_string(),
        ],
        // invalid_type_mismatch and fallback.
        _ => vec![
            "fn main() -> i64 {".to_string(),
            "  let x: i64 = true;".to_string(),
            format!("  return x + {v};"),
            "}".to_string(),
        ],
    };
    join(lines)
}

/// One side's outcome for one generated program, normalised so the
/// reference (in-process) and Pirbaba (subprocess) compare alike.
/// `accepted` means "compiled"; a runtime trap is accepted with
/// exit code 101, mirroring Pirbaba trap semantics.
#[derive(Debug, Clone)]
pub struct SideOutcome {
    pub accepted: bool,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: String,
    pub timed_out: bool,
    /// Reference panicked (only meaningful on the reference side).
    pub panicked: bool,
    pub note: String,
}

impl SideOutcome {
    pub fn describe(&self) -> String {
        if self.panicked {
            "PANIC".to_string()
        } else if self.timed_out {
            "timeout".to_string()
        } else if let Some(sig) = self.signal {
            format!("SIGNAL {sig}")
        } else if self.accepted {
            format!("run exit={:?}", self.exit_code)
        } else {
            "reject".to_string()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Agree,
    PirbabaBugCandidate,
    RefBug,
    SpecAmbiguity,
    Timeout,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Agree => "agree",
            Class::PirbabaBugCandidate => "pirbaba-bug-candidate",
            Class::RefBug => "ref-bug",
            Class::SpecAmbiguity => "spec-ambiguity",
            Class::Timeout => "timeout",
        }
    }

    pub fn is_divergence(self) -> bool {
        self != Class::Agree
    }
}

/// Classify one differential result. The generator's expectation is
/// the tie-breaker for accept/reject disagreement: whichever side
/// contradicts the intended validity is the bug candidate. When both
/// sides agree with each other but contradict the generator, the
/// program sits in undocumented territory (or the generator is
/// wrong) — spec-ambiguity, for human triage. A Pirbaba signal is
/// always a Pirbaba bug candidate (compilers must diagnose, not
/// crash); a reference panic is always a ref bug.
pub fn classify(expect: Expect, r: &SideOutcome, p: &SideOutcome) -> (Class, String) {
    if r.panicked || r.signal.is_some() {
        return (Class::RefBug, "reference panicked".to_string());
    }
    if r.timed_out || p.timed_out {
        let side = if p.timed_out { "pirbaba" } else { "reference" };
        return (Class::Timeout, format!("{side} timed out"));
    }
    if let Some(sig) = p.signal {
        return (
            Class::PirbabaBugCandidate,
            format!("pirbaba killed by signal {sig} (crash, not a diagnostic)"),
        );
    }
    if r.accepted && p.accepted {
        let same_exit = r.exit_code.map(|c| c & 0xff) == p.exit_code.map(|c| c & 0xff);
        if same_exit && r.stdout == p.stdout {
            if expect == Expect::Reject {
                return (
                    Class::SpecAmbiguity,
                    "both accept a generated-invalid program identically".to_string(),
                );
            }
            return (Class::Agree, String::new());
        }
        if expect == Expect::Reject {
            return (
                Class::SpecAmbiguity,
                "both accept a generated-invalid program, with different results".to_string(),
            );
        }
        let mut why = String::new();
        if !same_exit {
            why.push_str(&format!(
                "exit ref={:?} pirbaba={:?}",
                r.exit_code, p.exit_code
            ));
        }
        if r.stdout != p.stdout {
            if !why.is_empty() {
                why.push_str("; ");
            }
            why.push_str("stdout differs");
        }
        return (Class::PirbabaBugCandidate, why);
    }
    if !r.accepted && !p.accepted {
        if expect == Expect::Run {
            return (
                Class::SpecAmbiguity,
                "both reject a generated-valid program".to_string(),
            );
        }
        return (Class::Agree, String::new());
    }
    // Accept/reject disagreement: expectation decides the candidate.
    match (expect, r.accepted) {
        (Expect::Run, true) => (
            Class::PirbabaBugCandidate,
            "reference accepts generated-valid program, pirbaba rejects".to_string(),
        ),
        (Expect::Run, false) => (
            Class::RefBug,
            "reference rejects generated-valid program, pirbaba accepts".to_string(),
        ),
        (Expect::Reject, true) => (
            Class::RefBug,
            "reference accepts generated-invalid program, pirbaba rejects".to_string(),
        ),
        (Expect::Reject, false) => (
            Class::PirbabaBugCandidate,
            "pirbaba accepts generated-invalid program, reference rejects".to_string(),
        ),
    }
}

// ---------------------------------------------------------------------
// Parser fuzz: malformed inputs must yield diagnostics, never panic
// or hang. Mutations of seed programs plus token soup / random bytes.
// ---------------------------------------------------------------------

const FRAGMENTS: &[&str] = &[
    "fn",
    "main",
    "let",
    "mut",
    "struct",
    "enum",
    "match",
    "while",
    "if",
    "else",
    "return",
    "kaj",
    "mul",
    "dhoro",
    "bodlano",
    "jotokkhon",
    "ferot",
    "কাজ",
    "মূল",
    "ধরো",
    "i64",
    "bool",
    "true",
    "42",
    "৪২",
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    ";",
    ",",
    ":",
    "::",
    "->",
    "=>",
    "&mut",
    "&",
    "*",
    "+",
    "-",
    "/",
    "%",
    "==",
    "<=",
    "\"str\"",
    "\"unterminated",
    "'c'",
    "// comment\n",
    "/*",
    "*/",
    "@",
    "#",
    "\\",
    "\u{0}",
    "vec_push",
    "println",
    "Some",
    "None",
    "Ok",
    "Err",
    "_",
    "x",
    "total",
    "99999999999999999999999999",
    "1.5e999",
];

/// One mutated input. Deterministic in `(seed, index)`. `seeds` are
/// seed program sources (corpus files); with no seeds, or 1 time in
/// 8, the input is token soup / random bytes instead.
pub fn mutate(seed: u64, index: usize, seeds: &[&str]) -> Vec<u8> {
    let mut rng = Rng::new(seed ^ (index as u64).wrapping_mul(0x9FB2_1C65_1E98_DF25));
    let mut buf: Vec<u8> = if seeds.is_empty() || rng.chance(12) {
        if rng.chance(50) {
            // Token soup.
            let n = rng.range(3, 40);
            let mut s = String::new();
            for _ in 0..n {
                s.push_str(rng.pick(FRAGMENTS));
                s.push(' ');
            }
            s.into_bytes()
        } else {
            // Random bytes (often invalid UTF-8 on purpose).
            let n = rng.range(0, 512);
            (0..n).map(|_| rng.below(256) as u8).collect()
        }
    } else {
        seeds[rng.below(seeds.len() as u64) as usize]
            .as_bytes()
            .to_vec()
    };
    let ops = rng.range(1, 4);
    for _ in 0..ops {
        if buf.is_empty() {
            buf.extend_from_slice(rng.pick(FRAGMENTS).as_bytes());
            continue;
        }
        match rng.below(6) {
            0 => {
                // Flip one byte.
                let pos = rng.below(buf.len() as u64) as usize;
                buf[pos] = rng.below(256) as u8;
            }
            1 => {
                // Truncate.
                let keep = rng.below(buf.len() as u64) as usize;
                buf.truncate(keep);
            }
            2 => {
                // Insert a fragment at a random position.
                let pos = rng.below(buf.len() as u64 + 1) as usize;
                let frag = rng.pick(FRAGMENTS).as_bytes();
                for (i, b) in frag.iter().enumerate() {
                    buf.insert(pos + i, *b);
                }
            }
            3 => {
                // Delete a span.
                let start = rng.below(buf.len() as u64) as usize;
                let len = (rng.range(1, 40) as usize).min(buf.len() - start);
                buf.drain(start..start + len);
            }
            4 => {
                // Duplicate a span elsewhere (deep-nesting pressure).
                let start = rng.below(buf.len() as u64) as usize;
                let len = (rng.range(1, 60) as usize).min(buf.len() - start);
                let span: Vec<u8> = buf[start..start + len].to_vec();
                let pos = rng.below(buf.len() as u64 + 1) as usize;
                for (i, b) in span.iter().enumerate() {
                    buf.insert(pos + i, *b);
                }
            }
            _ => {
                // Replace a span with a fragment.
                let start = rng.below(buf.len() as u64) as usize;
                let len = (rng.range(1, 20) as usize).min(buf.len() - start);
                buf.drain(start..start + len);
                let frag = rng.pick(FRAGMENTS).as_bytes();
                for (i, b) in frag.iter().enumerate() {
                    buf.insert(start + i, *b);
                }
            }
        }
        if buf.len() > 8192 {
            buf.truncate(8192);
        }
    }
    buf
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseFuzzOutcome {
    /// Checked and interpreted (step/depth limited) without panic.
    Accepted,
    /// Clean diagnostic from lexer/parser/checker.
    Rejected,
    /// Reference panicked — a ref bug.
    Panicked,
}

/// Feed raw bytes through lexer/parser/checker/interpreter. Input is
/// decoded lossily: the reference pipeline takes `&str`, so invalid
/// UTF-8 becomes U+FFFD before lexing (documented limit — a future
/// byte-oriented lexer entry point should fuzz the raw bytes).
/// Never panics out of this function; a panic inside is reported.
pub fn exercise(bytes: &[u8]) -> ParseFuzzOutcome {
    let src = String::from_utf8_lossy(bytes).into_owned();
    let result = std::panic::catch_unwind(move || match crate::check_source(&src) {
        Ok(prog) => {
            // Small step limit: a mutation that deletes a loop
            // increment must trap fast, not burn the full budget.
            let _ = crate::interp::run_with_step_limit(&prog, 200_000);
            ParseFuzzOutcome::Accepted
        }
        Err(_) => ParseFuzzOutcome::Rejected,
    });
    result.unwrap_or(ParseFuzzOutcome::Panicked)
}

#[derive(Debug, Default)]
pub struct ParseFuzzSummary {
    pub accepted: usize,
    pub rejected: usize,
    pub panicked: usize,
    /// First panicking input, for repro reporting.
    pub first_panic: Option<(usize, Vec<u8>)>,
}

pub fn parse_fuzz(seed: u64, count: usize, seeds: &[&str]) -> ParseFuzzSummary {
    let mut summary = ParseFuzzSummary::default();
    for i in 0..count {
        let input = mutate(seed, i, seeds);
        match exercise(&input) {
            ParseFuzzOutcome::Accepted => summary.accepted += 1,
            ParseFuzzOutcome::Rejected => summary.rejected += 1,
            ParseFuzzOutcome::Panicked => {
                summary.panicked += 1;
                if summary.first_panic.is_none() {
                    summary.first_panic = Some((i, input));
                }
            }
        }
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_deterministic() {
        let a = generate(42, 64);
        let b = generate(42, 64);
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b.iter()) {
            assert_eq!(x.source, y.source);
            assert_eq!(x.shape, y.shape);
        }
        // Per-program independence: index i is the same generated
        // alone or inside a batch, and a different seed differs.
        assert_eq!(generate_one(42, 17).source, a[17].source);
        assert_ne!(generate_one(43, 17).source, a[17].source);
    }

    #[test]
    fn cycle_covers_all_shapes() {
        let progs = generate(7, 16 * 7);
        for shape in VALID_SHAPES.iter().chain(INVALID_SHAPES.iter()) {
            assert!(
                progs.iter().any(|p| p.shape == *shape),
                "shape {shape} never generated"
            );
        }
        let invalid = progs.iter().filter(|p| p.expect == Expect::Reject).count();
        assert_eq!(invalid, progs.len() / 4);
    }

    #[test]
    fn generated_valid_programs_run_in_reference() {
        // Every valid shape, several seeds: reference must accept,
        // run without trapping, and exit inside 0..=200. A failure
        // here is a generator or reference bug — fix the template,
        // do not weaken this test.
        for seed in [1u64, 42, 2026] {
            for prog in generate(seed, 16 * 6) {
                if prog.expect != Expect::Run {
                    continue;
                }
                let checked = crate::check_source(&prog.source).unwrap_or_else(|d| {
                    panic!(
                        "seed={seed} index={} shape={} rejected: {:?}\n{}",
                        prog.index, prog.shape, d, prog.source
                    )
                });
                let run = crate::interp::run(&checked);
                assert!(
                    run.trap.is_none(),
                    "seed={seed} index={} shape={} trapped: {:?}\n{}",
                    prog.index,
                    prog.shape,
                    run.trap,
                    prog.source
                );
                assert!(
                    (0..=200).contains(&run.exit_code),
                    "seed={seed} index={} shape={} exit={} out of range",
                    prog.index,
                    prog.shape,
                    run.exit_code
                );
            }
        }
    }

    #[test]
    fn generated_invalid_programs_rejected_by_reference() {
        for seed in [1u64, 42, 2026] {
            for prog in generate(seed, 16 * 7) {
                if prog.expect != Expect::Reject {
                    continue;
                }
                assert!(
                    crate::check_source(&prog.source).is_err(),
                    "seed={seed} index={} shape={} unexpectedly accepted\n{}",
                    prog.index,
                    prog.shape,
                    prog.source
                );
            }
        }
    }

    fn side(accepted: bool, exit: Option<i32>) -> SideOutcome {
        SideOutcome {
            accepted,
            exit_code: exit,
            signal: None,
            stdout: String::new(),
            timed_out: false,
            panicked: false,
            note: String::new(),
        }
    }

    #[test]
    fn classification_table() {
        let run42 = side(true, Some(42));
        let run3 = side(true, Some(3));
        let reject = side(false, None);
        assert_eq!(classify(Expect::Run, &run42, &run42).0, Class::Agree);
        assert_eq!(classify(Expect::Reject, &reject, &reject).0, Class::Agree);
        assert_eq!(
            classify(Expect::Run, &run42, &run3).0,
            Class::PirbabaBugCandidate
        );
        assert_eq!(
            classify(Expect::Run, &run42, &reject).0,
            Class::PirbabaBugCandidate
        );
        assert_eq!(classify(Expect::Run, &reject, &run42).0, Class::RefBug);
        assert_eq!(classify(Expect::Reject, &run42, &reject).0, Class::RefBug);
        assert_eq!(
            classify(Expect::Reject, &reject, &run42).0,
            Class::PirbabaBugCandidate
        );
        assert_eq!(
            classify(Expect::Run, &reject, &reject).0,
            Class::SpecAmbiguity
        );
        assert_eq!(
            classify(Expect::Reject, &run42, &run42).0,
            Class::SpecAmbiguity
        );
        let mut crashed = side(false, None);
        crashed.signal = Some(11);
        assert_eq!(
            classify(Expect::Run, &run42, &crashed).0,
            Class::PirbabaBugCandidate
        );
        let mut panicked = side(false, None);
        panicked.panicked = true;
        assert_eq!(classify(Expect::Run, &panicked, &run42).0, Class::RefBug);
        let mut slow = side(false, None);
        slow.timed_out = true;
        assert_eq!(classify(Expect::Run, &run42, &slow).0, Class::Timeout);
        // Stdout-only divergence.
        let mut loud = side(true, Some(42));
        loud.stdout = "hi\n".to_string();
        assert_eq!(
            classify(Expect::Run, &run42, &loud).0,
            Class::PirbabaBugCandidate
        );
    }

    const PARSER_SEEDS: &[&str] = &[
        "fn main() -> i64 { let mut total: i64 = 0; let mut i: i64 = 0;\n\
         while i < 5 { total = total + i; i = i + 1; } return total; }",
        "enum Signal { Stop, Go(i64), Wait }\n\
         fn main() -> i64 { let a: Signal = Signal::Go(30); let mut t: i64 = 0;\n\
         match a { Go(v) => { t = v; } Stop => { t = 1; } Wait => { t = 2; } }\n\
         return t; }",
        "kaj mul() -> songkhya { dhoro bodlano mot: songkhya = 0;\n\
         jotokkhon mot < 4 { mot = mot + 1; } ferot mot; }",
        "use std;\nfn main() -> i64 { let w: i64 = println(\"hi\"); return w; }",
    ];

    #[test]
    fn parser_fuzz_never_panics_fixed_seeds() {
        for seed in [1u64, 99, 20261222] {
            let summary = parse_fuzz(seed, 2000, PARSER_SEEDS);
            assert_eq!(
                summary.panicked, 0,
                "seed={seed} panicked on input {:?}",
                summary.first_panic
            );
            assert_eq!(summary.accepted + summary.rejected, 2000);
        }
        // No-seed mode: token soup + random bytes only.
        let summary = parse_fuzz(5, 1000, &[]);
        assert_eq!(summary.panicked, 0);
    }

    #[test]
    fn mutation_is_deterministic_and_bounded() {
        for i in 0..200 {
            let a = mutate(123, i, PARSER_SEEDS);
            assert_eq!(a, mutate(123, i, PARSER_SEEDS));
            assert!(a.len() <= 8192);
        }
    }
}
