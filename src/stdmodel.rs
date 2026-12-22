//! Phase 2 std surface model: one shared table for checker + interpreter.
//!
//! Signatures and semantics are taken from `LANGUAGE.md` and
//! `std/README.md` in the Pirbaba tree (documented behaviour only; no
//! Pirbaba source is reproduced here). Every modelled name carries a
//! fidelity class, mirrored in `docs/STD_FIDELITY.md`:
//!
//! - `Real`: semantics modelled faithfully for the documented subset.
//! - `Stub`: deterministic approximation with a stated limit (never a
//!   silent wrong answer where the limit is observable in-corpus).
//! - `Diagnostic`: recognised std name the reference does not model;
//!   the checker rejects it with an explicit diagnostic and the
//!   interpreter traps if reached unchecked. Never silently mis-run.
//!
//! Trilingual 1:1:1: Bangla/Banglish spellings canonicalise to the
//! English name via [`canonical_std`], so checker and interpreter only
//! ever see one spelling. A user-defined function with the same name
//! shadows the std model (checked by callers before consulting here).

/// Fidelity class of a modelled std function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fidelity {
    Real,
    Stub,
    Diagnostic,
}

/// Return-type shape the checker needs. Element types of generic
/// containers are erased (Phase 1 generics model), so `OptionAny`
/// stands for `Option<T>` with unknown `T`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ret {
    I64,
    Bool,
    F64,
    Char,
    Str,
    StringT,
    VecT,
    MapT,
    BoxT,
    OptionI64,
    OptionF64,
    OptionChar,
    OptionAny,
    ResultII,
    Unit,
    Any,
}

#[derive(Debug, Clone, Copy)]
pub struct StdFn {
    pub name: &'static str,
    pub min_args: usize,
    pub max_args: usize,
    pub ret: Ret,
    pub fidelity: Fidelity,
}

const fn f(name: &'static str, args: usize, ret: Ret, fidelity: Fidelity) -> StdFn {
    StdFn {
        name,
        min_args: args,
        max_args: args,
        ret,
        fidelity,
    }
}

use Fidelity::{Diagnostic, Real, Stub};
use Ret::{
    Any, Bool, BoxT, Char, MapT, OptionAny, OptionChar, OptionF64, OptionI64, ResultII, Str,
    StringT, Unit, VecT, F64, I64,
};

/// Modelled std/builtin functions, canonical English names only.
/// Sorted by area, not alphabetically; lookup is linear (small table,
/// oracle not product).
pub static STD_FNS: &[StdFn] = &[
    // io (print returns bytes written; eprint goes to the same captured
    // stdout buffer in the reference — stated limit, see fidelity doc)
    StdFn {
        name: "print",
        min_args: 0,
        max_args: 1,
        ret: I64,
        fidelity: Real,
    },
    StdFn {
        name: "println",
        min_args: 0,
        max_args: 1,
        ret: I64,
        fidelity: Real,
    },
    StdFn {
        name: "eprint",
        min_args: 0,
        max_args: 1,
        ret: I64,
        fidelity: Stub,
    },
    StdFn {
        name: "eprintln",
        min_args: 0,
        max_args: 1,
        ret: I64,
        fidelity: Stub,
    },
    f("print_i64", 1, I64, Real),
    f("println_i64", 1, I64, Real),
    f("eprint_i64", 1, I64, Stub),
    f("eprintln_i64", 1, I64, Stub),
    f("print_f64", 1, I64, Stub),
    f("println_f64", 1, I64, Stub),
    f("parse_f64", 1, OptionF64, Stub),
    // legacy Phase 1 names with no documented std counterpart; kept so
    // Phase 1 programs keep running, labelled honestly as stubs
    f("print_bool", 1, I64, Stub),
    f("println_bool", 1, I64, Stub),
    f("parse_i64", 1, OptionI64, Stub),
    f("str_len", 1, I64, Stub),
    f("string_push", 2, Unit, Stub),
    // compiler builtins (safe)
    StdFn {
        name: "panic",
        min_args: 0,
        max_args: 1,
        ret: Any,
        fidelity: Real,
    },
    f("cast", 1, Any, Real),
    f("forget", 1, Unit, Stub),
    f("argc", 0, I64, Stub),
    f("arg", 1, Str, Stub),
    f("wrapping_add", 2, I64, Real),
    f("wrapping_sub", 2, I64, Real),
    f("wrapping_mul", 2, I64, Real),
    f("wrapping_neg", 1, I64, Real),
    f("wrapping_shl", 2, I64, Real),
    f("wrapping_shr", 2, I64, Real),
    f("checked_add", 2, OptionI64, Real),
    f("checked_sub", 2, OptionI64, Real),
    f("checked_mul", 2, OptionI64, Real),
    f("char_code", 1, I64, Real),
    f("char_of", 1, Char, Real),
    f("char_from_code", 1, OptionChar, Real),
    f("f64_bits", 1, I64, Real),
    f("bits_f64", 1, F64, Real),
    f("f32_bits", 1, I64, Real),
    f("bits_f32", 1, F64, Stub),
    f("tzcnt", 1, I64, Real),
    f("popcnt", 1, I64, Real),
    // Vec<T>: scalar API + ref (move-semantics) API. vec_push's i64
    // result is undocumented (examples never assert it): stub 0.
    f("vec_new", 0, VecT, Real),
    f("vec_init", 1, I64, Real),
    f("vec_len", 1, I64, Real),
    f("vec_push", 2, I64, Stub),
    f("vec_get", 2, OptionAny, Real),
    f("vec_at", 2, Any, Real),
    f("vec_set", 3, Bool, Real),
    f("vec_pop", 1, OptionAny, Real),
    f("vec_clear", 1, I64, Real),
    f("vec_free", 1, I64, Real),
    f("vec_slice", 1, VecT, Stub),
    f("vec_slice_mut", 1, VecT, Stub),
    f("vec_push_ref", 2, I64, Stub),
    f("vec_get_ref", 3, Bool, Real),
    f("vec_set_ref", 3, Bool, Real),
    f("vec_pop_ref", 2, Bool, Real),
    // String (bytes) + &str helpers. No split/trim/replace/starts_with
    // exist in documented std; they are not invented here.
    f("string_new", 0, StringT, Real),
    f("string_init", 1, I64, Real),
    f("string_len", 1, I64, Real),
    f("string_as_str", 1, Str, Real),
    f("string_slice", 1, Str, Real),
    f("string_push_str", 2, Bool, Real),
    f("string_push_byte", 2, Bool, Real),
    f("string_push_char", 2, Bool, Real),
    f("string_byte", 2, OptionI64, Real),
    f("string_byte_at", 2, I64, Real),
    f("string_eq_str", 2, Bool, Real),
    f("string_clear", 1, I64, Real),
    f("string_free", 1, I64, Real),
    f("string_pop_byte", 1, OptionI64, Real),
    f("string_truncate", 2, I64, Stub),
    f("string_append_range", 4, Any, Diagnostic),
    f("string_char_count", 1, I64, Real),
    f("string_char_at", 2, OptionChar, Real),
    f("str_char_count", 1, I64, Real),
    f("str_char_at", 2, OptionChar, Real),
    f("string_utf8_valid", 1, Bool, Real),
    f("str_utf8_valid", 1, Bool, Real),
    f("print_string", 1, I64, Real),
    f("println_string", 1, I64, Real),
    // Map<K, V>: scalar keys (i64/bool), scalar + ref value API.
    // There is no Set type in documented std.
    f("map_new", 0, MapT, Real),
    f("map_init", 1, I64, Real),
    f("map_len", 1, I64, Real),
    f("map_get", 2, OptionAny, Real),
    f("map_contains", 2, Bool, Real),
    f("map_put", 3, Bool, Real),
    f("map_remove", 2, Bool, Real),
    f("map_clear", 1, I64, Real),
    f("map_free", 1, I64, Real),
    f("map_put_ref", 3, Bool, Real),
    f("map_get_ref", 3, Bool, Real),
    // Box (i64 only) and Cell<T> / Pin / Phantom (safety)
    f("box_new", 0, BoxT, Real),
    f("box_init", 2, Bool, Real),
    f("box_get", 1, OptionI64, Real),
    f("box_set", 2, Bool, Real),
    f("box_free", 1, I64, Real),
    f("cell_new", 1, Any, Real),
    f("cell_get", 1, Any, Real),
    f("cell_set", 2, I64, Real),
    f("pin_mut", 1, Any, Stub),
    f("pin_get_mut", 1, Any, Stub),
    f("pin_as_ref", 1, Any, Stub),
    f("pin_box_new", 1, Any, Stub),
    f("pin_box_get", 1, OptionI64, Stub),
    f("phantom_data", 0, Any, Stub),
    f("phantom_fn", 0, Any, Stub),
    f("phantom_pinned", 0, Any, Stub),
    // math: domain errors are NaN, no trap (module header contract).
    // No min/max exist in documented std; not invented.
    f("math_nan", 0, F64, Real),
    f("math_pi", 0, F64, Real),
    f("math_e", 0, F64, Real),
    f("math_abs", 1, F64, Real),
    f("math_floor", 1, F64, Real),
    f("math_ceil", 1, F64, Real),
    f("math_sqrt", 1, F64, Real),
    f("math_exp", 1, F64, Stub),
    f("math_ln", 1, F64, Stub),
    f("math_log10", 1, F64, Stub),
    f("math_pow", 2, F64, Stub),
    f("math_sin", 1, F64, Stub),
    f("math_cos", 1, F64, Stub),
    f("math_tan", 1, F64, Stub),
    f("math_atan", 1, F64, Stub),
    f("math_asin", 1, F64, Stub),
    f("math_acos", 1, F64, Stub),
    f("math_fact", 1, F64, Stub),
    // env: deterministic test environment (empty base + process-local
    // overlay maintained by env_set/env_remove). Host environ is never
    // read, so reference runs are reproducible; see fidelity doc.
    f("env_get", 2, Bool, Stub),
    f("env_set", 2, Bool, Real),
    f("env_remove", 1, Bool, Real),
    f("env_has", 1, Bool, Stub),
    f("env_count", 0, I64, Stub),
    f("env_vars", 1, ResultII, Stub),
    f("env_overlay_state", 1, I64, Real),
    f("env_generation", 0, I64, Stub),
    f("home_dir", 1, Bool, Stub),
    f("temp_dir", 1, Bool, Stub),
    f("is_terminal", 1, Bool, Stub),
    f("stdin_is_terminal", 0, Bool, Stub),
    f("stdout_is_terminal", 0, Bool, Stub),
    f("stderr_is_terminal", 0, Bool, Stub),
    f("terminal_width", 1, I64, Stub),
    f("terminal_height", 1, I64, Stub),
    // file: real filesystem. Ok = bytes written/read, Err = negative
    // errno. file_read appends to `out` (append-vs-replace is not
    // documented; corpus-probes carries the distinguishing case).
    f("file_write", 2, ResultII, Real),
    f("file_read", 2, ResultII, Stub),
    f("file_exists", 1, Bool, Real),
    f("file_remove", 1, Bool, Real),
    f("file_write_bytes", 3, ResultII, Diagnostic),
    f("env_get_ptr", 3, Bool, Diagnostic),
    f("env_has_ptr", 2, Bool, Diagnostic),
    f("env_overlay_state_ptr", 2, I64, Diagnostic),
    // unicode: classification/case approximated with Rust char data;
    // documented tables are Unicode 15.0.0 simple 1:1 mappings.
    f("unicode_is_alpha", 1, Bool, Stub),
    f("unicode_is_digit", 1, Bool, Stub),
    f("unicode_is_alnum", 1, Bool, Stub),
    f("unicode_is_space", 1, Bool, Stub),
    f("unicode_is_upper", 1, Bool, Stub),
    f("unicode_is_lower", 1, Bool, Stub),
    f("unicode_is_mark", 1, Bool, Stub),
    f("unicode_is_word", 1, Bool, Stub),
    f("unicode_to_lower", 1, I64, Stub),
    f("unicode_to_upper", 1, I64, Stub),
    f("unicode_utf8_len", 1, I64, Real),
    f("unicode_version", 0, Str, Real),
    f("string_lowercase", 2, Bool, Stub),
    f("string_uppercase", 2, Bool, Stub),
    f("str_lowercase", 2, Bool, Stub),
    f("str_uppercase", 2, Bool, Stub),
];

/// Look up a canonical English std name.
pub fn std_fn(name: &str) -> Option<&'static StdFn> {
    STD_FNS.iter().find(|s| s.name == name)
}

/// Std families the reference recognises but does not model in Phase 2.
/// A call to any name with one of these prefixes (and no user
/// definition shadowing it) is a diagnostic, never a silent stub.
/// Prefix matching can over-accept a typo'd name at check time only to
/// reject it with the same diagnostic; it can never produce a wrong
/// run. Internal `*_i_*` helpers are deliberately not listed: they are
/// not public surface.
pub static DIAGNOSTIC_PREFIXES: &[&str] = &[
    // net / TLS / websocket / HTTP
    "tcp_",
    "udp_",
    "dns_",
    "tls_",
    "ipv4_",
    "ipv6_",
    "ws_",
    "websocket_",
    "http_",
    "https_",
    "টিসিপি_",
    "ইউডিপি_",
    "টিএলএস_",
    "ডিএনএস_",
    "ওয়েবসকেট_",
    "এইচটিটিপি_",
    // JSON / SQLite / regex
    "json_",
    "jeson_",
    "জেসন_",
    "sqlite_",
    "এসকিউলাইট_",
    "regex_",
    "regeks_",
    "রেজেক্স_",
    // threads / process / fs / alloc / dl / crypto (opt-in)
    "thread_",
    "atomic_",
    "mutex_",
    "channel_",
    "process_",
    "child_",
    "prokriya_",
    "shontan_",
    "প্রক্রিয়া_",
    "সন্তান_",
    "সুতা_",
    "suta_",
    "dir_",
    "path_",
    "args_",
    "arg_",
    "signal_",
    "memchr_",
    "std_alloc",
    "std_free",
    "std_extend",
    "dl_",
    "sha",
    "ed25519_",
    "crypto_",
    // iterators (lazy adapters; other Phase 2 work)
    "iter_",
    "range_iter",
    "vec_iter",
    // raw-pointer / unsafe builtins: known names, not executed
    "syscall",
    "load8",
    "store8",
    "load64",
    "store64",
    "str_ptr",
    "memcpy",
    "atomic_load",
    "atomic_store",
    "atomic_add",
    "atomic_cas",
    "atomic_swap",
    "fn_addr",
    "fn_code",
    "fn_env",
    "call_ptr",
    "cpu_pause",
    "fence",
    "runtime_cell",
    "clone_thread",
    "ref_addr",
    "memchr_simd",
    "simd_memchr",
    "drop_in_place",
    "type_words",
    "file_info",
    "file_reader_",
    "file_map_",
    "stat_",
];

/// True when `name` (any spelling) belongs to a diagnostic family.
/// Modelled names win over prefixes (e.g. `arg` is modelled, `arg_len`
/// is diagnostic; `file_write` modelled, `file_info` diagnostic).
pub fn is_diagnostic_std(name: &str) -> bool {
    if std_fn(name).is_some() {
        return false;
    }
    DIAGNOSTIC_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Bangla/Banglish spelling -> canonical English std name, for every
/// modelled function that has documented mirrors. `math_nan` has no
/// documented mirror and is intentionally absent.
pub fn canonical_std(name: &str) -> Option<&'static str> {
    Some(match name {
        // io
        "chhapao" | "ছাপাও" => "print",
        "chhapao_line" | "ছাপাও_লাইন" => "println",
        "bhul_chhapao" | "ভুল_ছাপাও" => "eprint",
        "bhul_chhapao_line" | "ভুল_ছাপাও_লাইন" => "eprintln",
        "songkhya_chhapao" | "সংখ্যা_ছাপাও" => "print_i64",
        "songkhya_chhapao_line" | "সংখ্যা_ছাপাও_লাইন" => {
            "println_i64"
        }
        "bhul_songkhya_chhapao" | "ভুল_সংখ্যা_ছাপাও" => "eprint_i64",
        "bhul_songkhya_chhapao_line" | "ভুল_সংখ্যা_ছাপাও_লাইন" => {
            "eprintln_i64"
        }
        "doshomik64_chhapao" | "দশমিক৬৪_ছাপাও" => "print_f64",
        "doshomik64_chhapao_line" | "দশমিক৬৪_ছাপাও_লাইন" => {
            "println_f64"
        }
        "doshomik64_poro" | "দশমিক৬৪_পড়ো" => "parse_f64",
        // builtins
        "bhule_jao" | "ভুলে_যাও" => "forget",
        "morano_jog" | "মোড়ানো_যোগ" => "wrapping_add",
        "morano_biyog" | "মোড়ানো_বিয়োগ" => "wrapping_sub",
        "morano_gun" | "মোড়ানো_গুণ" => "wrapping_mul",
        "morano_rinattok" | "মোড়ানো_ঋণাত্মক" => "wrapping_neg",
        "jachai_jog" | "যাচাই_যোগ" => "checked_add",
        "jachai_biyog" | "যাচাই_বিয়োগ" => "checked_sub",
        "jachai_gun" | "যাচাই_গুণ" => "checked_mul",
        "akkhor_code" | "অক্ষর_কোড" => "char_code",
        "akkhor_hote" | "অক্ষর_হতে" => "char_of",
        "akkhor_code_hote" | "অক্ষর_কোড_হতে" => "char_from_code",
        "doshomik32_bit" | "দশমিক৩২_বিট" => "f32_bits",
        "bit_doshomik32" | "বিট_দশমিক৩২" => "bits_f32",
        "pichoner_shunno" | "পেছনের_শূন্য" => "tzcnt",
        "bit_gonona" | "বিট_গণনা" => "popcnt",
        // vec
        "vektor_notun" | "ভেক্টর_নতুন" => "vec_new",
        "vektor_shuru" | "ভেক্টর_শুরু" => "vec_init",
        "vektor_doirgho" | "ভেক্টর_দৈর্ঘ্য" => "vec_len",
        "vektor_dhokao" | "ভেক্টর_ঢোকাও" => "vec_push",
        "vektor_nao" | "ভেক্টর_নাও" => "vec_get",
        "vektor_at" | "ভেক্টর_অ্যাট" => "vec_at",
        "vektor_boshao" | "ভেক্টর_বসাও" => "vec_set",
        "vektor_tolo" | "ভেক্টর_তোলো" => "vec_pop",
        "vektor_khali" | "ভেক্টর_খালি" => "vec_clear",
        "vektor_mukto" | "ভেক্টর_মুক্ত" => "vec_free",
        "vec_tukro" | "ভেক্টর_টুকরো" => "vec_slice",
        "vec_tukro_bodlano" | "ভেক্টর_টুকরো_বদলানো" => {
            "vec_slice_mut"
        }
        "vektor_dhokao_dhar" | "ভেক্টর_ঢোকাও_ধার" => "vec_push_ref",
        "vektor_nao_dhar" | "ভেক্টর_নাও_ধার" => "vec_get_ref",
        "vektor_boshao_dhar" | "ভেক্টর_বসাও_ধার" => "vec_set_ref",
        "vektor_tolo_dhar" | "ভেক্টর_তোলো_ধার" => "vec_pop_ref",
        // string
        "nijlekha_notun" | "নিজলেখা_নতুন" => "string_new",
        "nijlekha_shuru" | "নিজলেখা_শুরু" => "string_init",
        "nijlekha_doirgho" | "নিজলেখা_দৈর্ঘ্য" => "string_len",
        "nijlekha_lekha" | "নিজলেখা_লেখা" => "string_as_str",
        "nijlekha_tukro" | "নিজলেখা_টুকরো" => "string_slice",
        "lekha_jog" | "লেখা_যোগ" => "string_push_str",
        "bait_jog" | "বাইট_যোগ" => "string_push_byte",
        "akkhor_jog" | "অক্ষর_যোগ" => "string_push_char",
        "nijlekha_bait" | "নিজলেখা_বাইট" => "string_byte",
        "nijlekha_bait_e" | "নিজলেখা_বাইট_এ" => "string_byte_at",
        "lekha_mil" | "লেখা_মিল" => "string_eq_str",
        "nijlekha_khali" | "নিজলেখা_খালি" => "string_clear",
        "nijlekha_mukto" | "নিজলেখা_মুক্ত" => "string_free",
        "nijlekha_shesh_bait_tolo" | "নিজলেখা_শেষ_বাইট_তোলো" => {
            "string_pop_byte"
        }
        "nijlekha_kato" | "নিজলেখা_কাটো" => "string_truncate",
        "nijlekha_jora_porishor" | "নিজলেখা_জোড়া_পরিসর" => {
            "string_append_range"
        }
        "nijlekha_akkhor_gonona" | "নিজলেখা_অক্ষর_গণনা" => {
            "string_char_count"
        }
        "nijlekha_akkhor" | "নিজলেখা_অক্ষর" => "string_char_at",
        "lekha_akkhor_gonona" | "লেখা_অক্ষর_গণনা" => "str_char_count",
        "lekha_akkhor" | "লেখা_অক্ষর" => "str_char_at",
        "nijlekha_utf8_boidho" | "নিজলেখা_ইউটিএফ৮_বৈধ" => {
            "string_utf8_valid"
        }
        "lekha_utf8_boidho" | "লেখা_ইউটিএফ৮_বৈধ" => "str_utf8_valid",
        "nijlekha_chhapao" | "নিজলেখা_ছাপাও" => "print_string",
        "nijlekha_chhapao_line" | "নিজলেখা_ছাপাও_লাইন" => {
            "println_string"
        }
        "nijlekha_chhotohater_koro" | "নিজলেখা_ছোটহাতের_করো" => {
            "string_lowercase"
        }
        "nijlekha_borohater_koro" | "নিজলেখা_বড়হাতের_করো" => {
            "string_uppercase"
        }
        "lekha_chhotohater_koro" | "লেখা_ছোটহাতের_করো" => {
            "str_lowercase"
        }
        "lekha_borohater_koro" | "লেখা_বড়হাতের_করো" => {
            "str_uppercase"
        }
        // map
        "manchitro_notun" | "মানচিত্র_নতুন" => "map_new",
        "manchitro_shuru" | "মানচিত্র_শুরু" => "map_init",
        "manchitro_doirgho" | "মানচিত্র_দৈর্ঘ্য" => "map_len",
        "manchitro_nao" | "মানচিত্র_নাও" => "map_get",
        "manchitro_ache" | "মানচিত্র_আছে" => "map_contains",
        "manchitro_rakho" | "মানচিত্র_রাখো" => "map_put",
        "manchitro_sorao" | "মানচিত্র_সরাও" => "map_remove",
        "manchitro_khali" | "মানচিত্র_খালি" => "map_clear",
        "manchitro_mukto" | "মানচিত্র_মুক্ত" => "map_free",
        "manchitro_rakho_dhar" | "মানচিত্র_রাখো_ধার" => "map_put_ref",
        "manchitro_nao_dhar" | "মানচিত্র_নাও_ধার" => "map_get_ref",
        // box / cell / phantom
        "baksho_notun" | "বাক্স_নতুন" => "box_new",
        "baksho_shuru" | "বাক্স_শুরু" => "box_init",
        "baksho_nao" | "বাক্স_নাও" => "box_get",
        "baksho_boshao" | "বাক্স_বসাও" => "box_set",
        "baksho_mukto" | "বাক্স_মুক্ত" => "box_free",
        "ghor_notun" | "ঘর_নতুন" => "cell_new",
        "ghor_nao" | "ঘর_নাও" => "cell_get",
        "ghor_boshao" | "ঘর_বসাও" => "cell_set",
        "chhaya_data_notun" | "ছায়াডেটা_নতুন" => "phantom_data",
        "chhaya_kaj_notun" | "ছায়াকাজ_নতুন" => "phantom_fn",
        "chhaya_pin_notun" | "ছায়াপিন_নতুন" => "phantom_pinned",
        // math
        "gonit_pai" | "গণিত_পাই" => "math_pi",
        "gonit_e" | "গণিত_ই" => "math_e",
        "gonit_porom" | "গণিত_পরম" => "math_abs",
        "gonit_mojhe" | "গণিত_মেঝে" => "math_floor",
        "gonit_chhad" | "গণিত_ছাদ" => "math_ceil",
        "gonit_borgomul" | "গণিত_বর্গমূল" => "math_sqrt",
        "gonit_ghat" | "গণিত_ঘাত" => "math_pow",
        "gonit_exp" | "গণিত_exp" => "math_exp",
        "gonit_ln" | "গণিত_ln" => "math_ln",
        "gonit_log10" | "গণিত_log10" => "math_log10",
        "gonit_sin" | "গণিত_sin" => "math_sin",
        "gonit_cos" | "গণিত_cos" => "math_cos",
        "gonit_tan" | "গণিত_tan" => "math_tan",
        "gonit_atan" | "গণিত_atan" => "math_atan",
        "gonit_asin" | "গণিত_asin" => "math_asin",
        "gonit_acos" | "গণিত_acos" => "math_acos",
        "gonit_fact" | "গণিত_fact" => "math_fact",
        // env / terminal
        "poribesh_nao" | "পরিবেশ_নাও" => "env_get",
        "poribesh_bosao" | "পরিবেশ_বসাও" => "env_set",
        "poribesh_muchho" | "পরিবেশ_মুছো" => "env_remove",
        "poribesh_achhe_ki" | "পরিবেশ_আছে_কি" => "env_has",
        "poribesh_gona" | "পরিবেশ_গণনা" => "env_count",
        "poribesh_sob" | "পরিবেশ_সব" => "env_vars",
        "poribesh_stor_obostha" | "পরিবেশ_স্তর_অবস্থা" => {
            "env_overlay_state"
        }
        "poribesh_projonmo" | "পরিবেশ_প্রজন্ম" => "env_generation",
        "barir_poth" | "বাড়ির_পথ" => "home_dir",
        "osthayi_poth" | "অস্থায়ী_পথ" => "temp_dir",
        "terminal_ki" | "টার্মিনাল_কি" => "is_terminal",
        "in_terminal_ki" | "ইন_টার্মিনাল_কি" => "stdin_is_terminal",
        "aut_terminal_ki" | "আউট_টার্মিনাল_কি" => "stdout_is_terminal",
        "bhul_terminal_ki" | "ভুল_টার্মিনাল_কি" => "stderr_is_terminal",
        "terminal_prostho" | "টার্মিনাল_প্রস্থ" => "terminal_width",
        "terminal_uchchota" | "টার্মিনাল_উচ্চতা" => "terminal_height",
        // file
        "fail_lekho" | "ফাইল_লেখো" => "file_write",
        "fail_poro" | "ফাইল_পড়ো" => "file_read",
        "fail_ache" | "ফাইল_আছে" => "file_exists",
        "fail_muchho" | "ফাইল_মুছো" => "file_remove",
        "fail_lekho_bait" | "ফাইল_লেখো_বাইট" => "file_write_bytes",
        // unicode
        "iunikod_borno_ki" | "ইউনিকোড_বর্ণ_কি" => "unicode_is_alpha",
        "iunikod_onko_ki" | "ইউনিকোড_অঙ্ক_কি" => "unicode_is_digit",
        "iunikod_bornanko_ki" | "ইউনিকোড_বর্ণাঙ্ক_কি" => {
            "unicode_is_alnum"
        }
        "iunikod_fank_ki" | "ইউনিকোড_ফাঁক_কি" => "unicode_is_space",
        "iunikod_borohater_ki" | "ইউনিকোড_বড়হাতের_কি" => {
            "unicode_is_upper"
        }
        "iunikod_chhotohater_ki" | "ইউনিকোড_ছোটহাতের_কি" => {
            "unicode_is_lower"
        }
        "iunikod_shongjojak_chinho_ki" | "ইউনিকোড_সংযোজক_চিহ্ন_কি" => {
            "unicode_is_mark"
        }
        "iunikod_shobdo_ki" | "ইউনিকোড_শব্দ_কি" => "unicode_is_word",
        "iunikod_chhotohater_koro" | "ইউনিকোড_ছোটহাতের_করো" => {
            "unicode_to_lower"
        }
        "iunikod_borohater_koro" | "ইউনিকোড_বড়হাতের_করো" => {
            "unicode_to_upper"
        }
        "iunikod_utf8_doirgho" | "ইউনিকোড_ইউটিএফ৮_দৈর্ঘ্য" => {
            "unicode_utf8_len"
        }
        "iunikod_shongskoron" | "ইউনিকোড_সংস্করণ" => "unicode_version",
        _ => return None,
    })
}

/// Resolve any spelling to the modelled entry, if one exists.
pub fn lookup_std(name: &str) -> Option<&'static StdFn> {
    std_fn(name).or_else(|| canonical_std(name).and_then(std_fn))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_names_unique_and_aliases_resolve() {
        let mut names: Vec<&str> = STD_FNS.iter().map(|s| s.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), STD_FNS.len());
        assert_eq!(
            lookup_std("vektor_dhokao").map(|s| s.name),
            Some("vec_push")
        );
        assert_eq!(lookup_std("ভেক্টর_ঢোকাও").map(|s| s.name), Some("vec_push"));
        assert_eq!(
            lookup_std("gonit_borgomul").map(|s| s.name),
            Some("math_sqrt")
        );
        assert!(lookup_std("vec_sort").is_none());
        assert!(lookup_std("string_split").is_none());
    }

    #[test]
    fn diagnostic_families_never_shadow_modelled() {
        assert!(is_diagnostic_std("json_parse"));
        assert!(is_diagnostic_std("sqlite_exec"));
        assert!(is_diagnostic_std("tls_connect"));
        assert!(is_diagnostic_std("regex_new"));
        assert!(is_diagnostic_std("http_get"));
        assert!(!is_diagnostic_std("file_write"));
        assert!(!is_diagnostic_std("arg"));
        assert!(is_diagnostic_std("arg_len"));
    }
}
