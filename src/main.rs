//! pirbaba CLI (Rust product compiler): build / check / run /
//! run-ir / ast / ir / compare / cert-verify / fuzz / parse-fuzz /
//! version / help. Command words are trilingual (English /
//! Banglish / Bangla) where the legacy product had aliases:
//! build|banao|বানাও, version|shongskoron|সংস্করণ,
//! help|sahajjo|সাহায্য (spellings copied from the legacy
//! compiler/cli.prr `bc_cmd_code` and compiler/main.prr).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = real_main(&args);
    std::process::exit(code);
}

/// Honest development version of the Rust product compiler.
/// Deliberately NOT the legacy 0.12/0.13 numbers: parity with the
/// retired assembly compiler is not yet claimed.
const VERSION_LINE: &str = "pirbaba 0.1.0-dev (rust)";

fn print_help() {
    print!(
        "{VERSION_LINE}\n\
         usage: pirbaba <command> [options]\n\
         \n\
         commands:\n\
         \x20 build <file.prr> [-o <out>] [--emit-c <path>]\n\
         \x20     compile to a native executable via C codegen + cc\n\
         \x20     (default output: a.out; aliases: banao, বানাও;\n\
         \x20      a positional [output] after the file also works)\n\
         \x20 check <file.prr>        type/borrow-check only\n\
         \x20 run <file.prr>          run with the interpreter\n\
         \x20 run-ir <file.prr>       lower to IR and run the IR\n\
         \x20 ast <file.prr>          print the parsed AST\n\
         \x20 ir <file.prr>           print the lowered IR\n\
         \x20 compare <dir> --pirbaba <path>\n\
         \x20     differential-compare a corpus against another pirbaba\n\
         \x20 cert-verify <file.borrow-cert>\n\
         \x20     verify a borrow certificate (exit 42 = valid)\n\
         \x20 fuzz --seed N --count M [--pirbaba <path>] [--out <dir>] [--strict]\n\
         \x20 parse-fuzz --seed N --count M [--corpus <dir>]\n\
         \x20 version                 print version (aliases: shongskoron,\n\
         \x20     সংস্করণ, --version, -V)\n\
         \x20 help                    this help (aliases: sahajjo, সাহায্য,\n\
         \x20     --help, -h)\n"
    );
}

fn real_main(args: &[String]) -> i32 {
    // No arguments: show help, exit 0 (legacy product behaviour).
    if args.len() < 2 {
        print_help();
        return 0;
    }
    // Subcommands that need no positional target.
    match args[1].as_str() {
        "help" | "sahajjo" | "সাহায্য" | "--help" | "-h" => {
            print_help();
            return 0;
        }
        "version" | "shongskoron" | "সংস্করণ" | "--version" | "-V" => {
            println!("{VERSION_LINE}");
            return 0;
        }
        "build" | "banao" | "বানাও" => return build_cmd(&args[2..]),
        "fuzz" => return fuzz_cmd(&args[2..]),
        "parse-fuzz" => return parse_fuzz_cmd(&args[2..]),
        _ => {}
    }
    if args.len() < 3 {
        eprintln!(
            "usage: pirbaba <check|run|run-ir|ast|ir|compare|cert-verify> \
             <file-or-dir> [--pirbaba <path>]\n       pirbaba help"
        );
        return 2;
    }
    let cmd = args[1].as_str();
    let target = &args[2];
    match cmd {
        "check" | "run" | "run-ir" | "ast" | "ir" => {
            match pirbaba_ref::check_file(Path::new(target)) {
                Ok(prog) => {
                    if cmd == "ast" {
                        print!("{}", pirbaba_ref::ast::pretty(&prog));
                        0
                    } else if cmd == "check" {
                        println!("accept: {target}");
                        0
                    } else if cmd == "ir" || cmd == "run-ir" {
                        match pirbaba_ref::ir::lower(&prog) {
                            Ok(module) => {
                                if cmd == "ir" {
                                    print!("{}", pirbaba_ref::ir::pretty(&module));
                                    0
                                } else {
                                    let result = pirbaba_ref::ir::run_module(&module);
                                    print!("{}", result.stdout);
                                    if let Some(trap) = result.trap {
                                        eprintln!("trap: {trap}");
                                    }
                                    result.exit_code as i32
                                }
                            }
                            Err(diags) => {
                                for d in &diags {
                                    eprintln!("{target}: {d}");
                                }
                                1
                            }
                        }
                    } else {
                        let result = pirbaba_ref::interp::run(&prog);
                        print!("{}", result.stdout);
                        if let Some(trap) = result.trap {
                            eprintln!("trap: {trap}");
                        }
                        result.exit_code as i32
                    }
                }
                Err(diags) => {
                    for d in &diags {
                        eprintln!("{target}: {d}");
                    }
                    1
                }
            }
        }
        "cert-verify" => {
            // Exit codes mirror the product checker
            // (tools/borrow_cert_check.prr): 42 = valid,
            // 1 = invalid (reasons on stderr), 2 = usage/IO error.
            if args.len() != 3 {
                eprintln!("usage: pirbaba-ref cert-verify <file.borrow-cert>");
                return 2;
            }
            let bytes = match std::fs::read(target) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("cannot read {target}: {e}");
                    return 2;
                }
            };
            let text = match String::from_utf8(bytes) {
                Ok(s) => s,
                Err(_) => {
                    eprintln!("invalid: certificate is not valid UTF-8 text");
                    return 1;
                }
            };
            let report = pirbaba_ref::cert::verify_cert(&text);
            println!("certificate lines: {}", report.lines);
            if let Some(compiler) = &report.compiler {
                println!("compiler: {compiler}");
            }
            for (cat, n) in &report.categories {
                println!("  {cat}: {n}");
            }
            println!("digest ok: {}", report.digest_ok);
            if report.is_valid() {
                println!(
                    "valid borrow cert: loans {} invalidations {} joins {}",
                    report.loans, report.invalidations, report.joins
                );
                42
            } else {
                for p in &report.problems {
                    eprintln!("invalid: {p}");
                }
                1
            }
        }
        "compare" => {
            let mut pirbaba: Option<String> = None;
            let mut i = 3;
            while i < args.len() {
                if args[i] == "--pirbaba" && i + 1 < args.len() {
                    pirbaba = Some(args[i + 1].clone());
                    i += 2;
                } else {
                    i += 1;
                }
            }
            let pirbaba = match pirbaba {
                Some(p) => p,
                None => {
                    eprintln!("compare needs --pirbaba <path to released pirbaba binary>");
                    return 2;
                }
            };
            compare(Path::new(target), &pirbaba)
        }
        other => {
            eprintln!("unknown command `{other}`");
            2
        }
    }
}

/// `pirbaba build <file.prr> [-o <out>] [--emit-c <path>]`
/// (aliases banao/বানাও; a positional output after the input file
/// is also accepted, matching the legacy CLI).
///
/// Pipeline: check_file -> ir::lower -> codegen_c::emit_c ->
/// write C source -> `cc -std=c11 -O2 -o <out> <c> -lm`.
/// Default output is `a.out` in the current directory, matching
/// the legacy product. Without --emit-c the C source goes to a
/// uniquely named temp file beside the output and is removed
/// afterwards (success or failure); with --emit-c it is kept at
/// exactly that path.
fn build_cmd(args: &[String]) -> i32 {
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut emit_c: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-h" || a == "--help" {
            print_help();
            return 0;
        } else if a == "-o" || a == "--emit-c" {
            if i + 1 >= args.len() {
                eprintln!("build: {a} needs a value");
                return 2;
            }
            if a == "-o" {
                output = Some(args[i + 1].clone());
            } else {
                emit_c = Some(args[i + 1].clone());
            }
            i += 2;
        } else if let Some(v) = a.strip_prefix("--emit-c=") {
            emit_c = Some(v.to_string());
            i += 1;
        } else if let Some(v) = a.strip_prefix("-o") {
            if v.is_empty() {
                eprintln!("build: unknown argument `{a}`");
                return 2;
            }
            output = Some(v.to_string());
            i += 1;
        } else if a.starts_with('-') && a.len() > 1 {
            eprintln!("build: unknown argument `{a}`");
            eprintln!("usage: pirbaba build <file.prr> [-o <out>] [--emit-c <path>]");
            return 2;
        } else if input.is_none() {
            input = Some(a.clone());
            i += 1;
        } else if output.is_none() {
            // Legacy positional output: `pirbaba build file.prr out`.
            output = Some(a.clone());
            i += 1;
        } else {
            eprintln!("build: unexpected extra argument `{a}`");
            eprintln!("usage: pirbaba build <file.prr> [-o <out>] [--emit-c <path>]");
            return 2;
        }
    }
    let input = match input {
        Some(f) => f,
        None => {
            eprintln!("usage: pirbaba build <file.prr> [-o <out>] [--emit-c <path>]");
            return 2;
        }
    };
    let out_path = PathBuf::from(output.unwrap_or_else(|| "a.out".to_string()));

    // Front end + IR lowering + C codegen. Diagnostics from every
    // stage print in the same `{file}: {diag}` shape as `check`.
    let prog = match pirbaba_ref::check_file(Path::new(&input)) {
        Ok(p) => p,
        Err(diags) => {
            for d in &diags {
                eprintln!("{input}: {d}");
            }
            return 1;
        }
    };
    let module = match pirbaba_ref::ir::lower(&prog) {
        Ok(m) => m,
        Err(diags) => {
            for d in &diags {
                eprintln!("{input}: {d}");
            }
            return 1;
        }
    };
    let c_source = match pirbaba_ref::codegen_c::emit_c(&module) {
        Ok(s) => s,
        Err(diags) => {
            for d in &diags {
                eprintln!("{input}: {d}");
            }
            return 1;
        }
    };

    // Where the C source lives during the cc invocation.
    let keep_c = emit_c.is_some();
    let c_path = match &emit_c {
        Some(p) => PathBuf::from(p),
        None => {
            let parent = out_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            parent.join(format!(
                ".pirbaba-build-{}-{}.c",
                std::process::id(),
                nanos
            ))
        }
    };
    if let Err(e) = std::fs::write(&c_path, &c_source) {
        eprintln!(
            "build: cannot write C source {}: {e}",
            c_path.display()
        );
        return 1;
    }
    let cleanup = |c_path: &Path| {
        if !keep_c {
            let _ = std::fs::remove_file(c_path);
        }
    };

    let cc_result = Command::new("cc")
        .arg("-std=c11")
        .arg("-O2")
        .arg("-o")
        .arg(&out_path)
        .arg(&c_path)
        .arg("-lm")
        .output();
    let cc_output = match cc_result {
        Ok(o) => o,
        Err(e) => {
            cleanup(&c_path);
            eprintln!(
                "build: cannot run `cc` ({e}); a C compiler named `cc` \
                 on PATH is required to link the generated C code"
            );
            return 1;
        }
    };
    if !cc_output.status.success() {
        let stderr = String::from_utf8_lossy(&cc_output.stderr);
        if !stderr.trim().is_empty() {
            eprint!("{stderr}");
            if !stderr.ends_with('\n') {
                eprintln!();
            }
        }
        cleanup(&c_path);
        eprintln!(
            "build: `cc` failed ({}) while compiling generated C for \
             {input}; no executable produced at {}",
            cc_output.status,
            out_path.display()
        );
        return 1;
    }
    cleanup(&c_path);

    // cc normally marks its output executable already; set the
    // mode explicitly so the guarantee does not depend on cc.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) =
            std::fs::set_permissions(&out_path, std::fs::Permissions::from_mode(0o755))
        {
            eprintln!(
                "build: cannot mark {} executable: {e}",
                out_path.display()
            );
            return 1;
        }
    }
    0
}

struct Outcome {
    accepted: bool,
    exit_code: Option<i32>,
    signal: Option<i32>,
    stdout: String,
    note: String,
    timed_out: bool,
    panicked: bool,
}

impl Outcome {
    fn simple(accepted: bool, note: String) -> Self {
        Outcome {
            accepted,
            exit_code: None,
            signal: None,
            stdout: String::new(),
            note,
            timed_out: false,
            panicked: false,
        }
    }

    fn to_side(&self) -> pirbaba_ref::fuzzgen::SideOutcome {
        pirbaba_ref::fuzzgen::SideOutcome {
            accepted: self.accepted,
            exit_code: self.exit_code,
            signal: self.signal,
            stdout: self.stdout.clone(),
            timed_out: self.timed_out,
            panicked: self.panicked,
            note: self.note.clone(),
        }
    }
}

fn run_with_timeout(mut cmd: Command, secs: u64) -> Outcome {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Outcome::simple(false, format!("spawn failed: {e}")),
    };
    // Drain both pipes on threads: reading only after exit deadlocks
    // against a child that fills the pipe buffer (chatty compiler
    // diagnostics, or a generated program printing in a loop).
    let out_thread = child.stdout.take().map(|mut so| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = so.read_to_string(&mut buf);
            buf
        })
    });
    let err_thread = child.stderr.take().map(|mut se| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = se.read_to_string(&mut buf);
            buf
        })
    });
    let start = Instant::now();
    let (status, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (Some(status), false),
            Ok(None) => {
                if start.elapsed() > Duration::from_secs(secs) {
                    let _ = child.kill();
                    break (child.wait().ok(), true);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Outcome::simple(false, format!("wait failed: {e}")),
        }
    };
    let stdout = out_thread.and_then(|t| t.join().ok()).unwrap_or_default();
    let _stderr = err_thread.and_then(|t| t.join().ok()).unwrap_or_default();
    if timed_out {
        let mut o = Outcome::simple(false, format!("timeout after {secs}s"));
        o.timed_out = true;
        o.stdout = stdout;
        return o;
    }
    let status = match status {
        Some(s) => s,
        None => return Outcome::simple(false, "wait returned no status".to_string()),
    };
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    };
    #[cfg(not(unix))]
    let signal = None;
    Outcome {
        accepted: status.success() || status.code().is_some(),
        exit_code: status.code(),
        signal,
        stdout,
        note: String::new(),
        timed_out: false,
        panicked: false,
    }
}

fn ref_outcome(file: &Path) -> Outcome {
    let file_owned = file.to_path_buf();
    ref_outcome_checked(move || pirbaba_ref::check_file(&file_owned))
}

/// Reference outcome for an in-memory source string (fuzz programs;
/// no module splicing base directory, so non-std imports diagnose).
fn ref_outcome_source(src: &str) -> Outcome {
    let owned = src.to_string();
    ref_outcome_checked(move || pirbaba_ref::check_source(&owned))
}

fn ref_outcome_checked<F>(check: F) -> Outcome
where
    F: FnOnce() -> Result<pirbaba_ref::ast::Program, Vec<pirbaba_ref::lexer::Diag>>
        + std::panic::UnwindSafe,
{
    let result = std::panic::catch_unwind(move || match check() {
        Ok(prog) => {
            let run = pirbaba_ref::interp::run(&prog);
            Outcome {
                accepted: true,
                exit_code: Some(run.exit_code as i32),
                signal: None,
                stdout: run.stdout,
                note: run.trap.unwrap_or_default(),
                timed_out: false,
                panicked: false,
            }
        }
        Err(diags) => Outcome::simple(
            false,
            diags
                .first()
                .map(|d| d.msg.clone())
                .unwrap_or_else(|| "reject".to_string()),
        ),
    });
    match result {
        Ok(o) => o,
        Err(_) => {
            let mut o = Outcome::simple(false, "REFERENCE PANICKED (reference bug)".to_string());
            o.signal = Some(-1);
            o.panicked = true;
            o
        }
    }
}

fn pirbaba_outcome(
    pirbaba: &str,
    file: &Path,
    tmp: &Path,
    build_secs: u64,
    run_secs: u64,
) -> Outcome {
    let out_bin: PathBuf = tmp.join("prog");
    let _ = std::fs::remove_file(&out_bin);
    let mut build = Command::new(pirbaba);
    build.arg("build").arg(file).arg(&out_bin);
    let build_out = run_with_timeout(build, build_secs);
    if build_out.timed_out {
        let mut o = Outcome::simple(false, format!("compiler {}", build_out.note));
        o.timed_out = true;
        return o;
    }
    if build_out.signal.is_some() {
        let mut o = Outcome::simple(
            false,
            format!("compiler killed by signal {:?}", build_out.signal),
        );
        o.signal = build_out.signal;
        return o;
    }
    if build_out.exit_code != Some(0) {
        let mut o = Outcome::simple(false, "compile rejected".to_string());
        o.exit_code = build_out.exit_code;
        return o;
    }
    let run = Command::new(&out_bin);
    let run_out = run_with_timeout(run, run_secs);
    Outcome {
        accepted: true,
        exit_code: run_out.exit_code,
        signal: run_out.signal,
        stdout: run_out.stdout,
        note: run_out.note,
        timed_out: run_out.timed_out,
        panicked: false,
    }
}

fn compare(corpus: &Path, pirbaba: &str) -> i32 {
    let mut files: Vec<PathBuf> = Vec::new();
    match std::fs::read_dir(corpus) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                // `*_helper.prr` files are module-splice fixtures for
                // a corpus entry, not corpus cases themselves.
                let is_helper = path
                    .file_name()
                    .map(|n| n.to_string_lossy().ends_with("_helper.prr"))
                    .unwrap_or(false);
                if !is_helper && path.extension().map(|e| e == "prr").unwrap_or(false) {
                    files.push(path);
                }
            }
        }
        Err(e) => {
            eprintln!("cannot read corpus dir {}: {e}", corpus.display());
            return 2;
        }
    }
    files.sort();
    let tmp = std::env::temp_dir().join("pirbaba-ref-compare");
    let _ = std::fs::create_dir_all(&tmp);

    let mut agree = 0usize;
    let mut diverge = 0usize;
    let mut contrast = 0usize;
    println!(
        "{:<38} {:<28} {:<28} verdict",
        "case", "pirbaba-ref", "pirbaba 0.12.0"
    );
    for file in &files {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let is_contrast = name.starts_with("segfault_");
        let r = ref_outcome(file);
        let p = pirbaba_outcome(pirbaba, file, &tmp, 30, 10);
        let describe = |o: &Outcome| -> String {
            if let Some(sig) = o.signal {
                format!("SIGNAL {sig}")
            } else if o.accepted {
                format!("run exit={:?}", o.exit_code)
            } else {
                "reject".to_string()
            }
        };
        let same = r.accepted == p.accepted
            && r.signal.is_none()
            && p.signal.is_none()
            && (!r.accepted
                || (r.exit_code.map(|c| c & 0xff) == p.exit_code.map(|c| c & 0xff)
                    && r.stdout == p.stdout));
        let verdict = if is_contrast {
            contrast += 1;
            if r.signal.is_some() {
                "CONTRAST-FAIL ref crashed"
            } else if p.signal.is_some() {
                "CONTRAST pirbaba segfaults, ref clean"
            } else if same {
                "CONTRAST both clean, agree"
            } else {
                "CONTRAST both clean, diverge"
            }
        } else if same {
            agree += 1;
            "agree"
        } else {
            diverge += 1;
            "DIVERGE"
        };
        println!(
            "{:<38} {:<28} {:<28} {}",
            name,
            describe(&r),
            describe(&p),
            verdict
        );
        if verdict == "DIVERGE" || verdict.starts_with("CONTRAST") {
            if !r.note.is_empty() {
                println!("    ref note: {}", r.note);
            }
            if !p.note.is_empty() {
                println!("    pirbaba note: {}", p.note);
            }
            if r.accepted && p.accepted && r.stdout != p.stdout {
                println!("    ref stdout: {:?}", r.stdout);
                println!("    pirbaba stdout: {:?}", p.stdout);
            }
        }
    }
    println!(
        "corpus={} agree={} diverge={} contrast={}",
        files.len(),
        agree,
        diverge,
        contrast
    );
    0
}

// ---------------------------------------------------------------------
// Differential fuzzing (Phase 2, worker B).
//
// Cost model: the reference side runs in-process (microseconds per
// program); the Pirbaba side costs one `pirbaba build` + one run per
// program and dominates wall time. Assuming ~0.2-1.0s per build on a
// CI runner, count=300 is ~1-5 minutes; count=2000 is a manual /
// workflow_dispatch run (~7-35 minutes). There is no batch-compile
// mode in released Pirbaba 0.12.0, so programs are built one by one;
// if a future Pirbaba gains one, this loop is the place to use it.
//
// Exit-code policy (documented for CI): divergences are findings,
// not CI failures — exit 0 with a printed summary and repro files.
// Exit 1 only when the reference itself panics (ref-bug class), or
// with --strict, on any divergence. Usage/IO errors exit 2.
// ---------------------------------------------------------------------

struct FuzzArgs {
    seed: u64,
    count: usize,
    pirbaba: Option<String>,
    out: PathBuf,
    build_secs: u64,
    run_secs: u64,
    strict: bool,
}

/// Parse `--name value` / `--flag` pairs. Unknown flags are an error
/// (exit 2), never silently ignored.
fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].as_str())
}

fn parse_u64_flag(args: &[String], name: &str, default: u64) -> Result<u64, String> {
    match flag_value(args, name) {
        None => Ok(default),
        Some(v) => v
            .parse::<u64>()
            .map_err(|_| format!("{name} needs a non-negative integer, got `{v}`")),
    }
}

fn check_known_flags(args: &[String], known: &[&str]) -> Result<(), String> {
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if known.contains(&a.as_str()) {
            // Value-taking flags consume the next argument; boolean
            // flags (--strict) are listed with a trailing `!`.
            if i + 1 >= args.len() {
                return Err(format!("{a} needs a value"));
            }
            i += 2;
        } else if known
            .iter()
            .any(|k| k.strip_suffix('!') == Some(a.as_str()))
        {
            i += 1;
        } else {
            return Err(format!("unknown argument `{a}`"));
        }
    }
    Ok(())
}

fn fuzz_cmd(args: &[String]) -> i32 {
    let known = [
        "--seed",
        "--count",
        "--pirbaba",
        "--out",
        "--build-timeout-secs",
        "--run-timeout-secs",
        "--strict!",
    ];
    if let Err(e) = check_known_flags(args, &known) {
        eprintln!("fuzz: {e}");
        return 2;
    }
    let parsed = (|| -> Result<FuzzArgs, String> {
        Ok(FuzzArgs {
            seed: parse_u64_flag(args, "--seed", 1)?,
            count: parse_u64_flag(args, "--count", 300)? as usize,
            pirbaba: flag_value(args, "--pirbaba").map(str::to_string),
            out: flag_value(args, "--out")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("fuzz-out")),
            build_secs: parse_u64_flag(args, "--build-timeout-secs", 10)?,
            run_secs: parse_u64_flag(args, "--run-timeout-secs", 5)?,
            strict: args.iter().any(|a| a == "--strict"),
        })
    })();
    let opts = match parsed {
        Ok(o) => o,
        Err(e) => {
            eprintln!("fuzz: {e}");
            return 2;
        }
    };
    run_fuzz(&opts)
}

fn run_fuzz(opts: &FuzzArgs) -> i32 {
    use pirbaba_ref::fuzzgen::{classify, generate, Class, Expect};
    let programs = generate(opts.seed, opts.count);
    if let Err(e) = std::fs::create_dir_all(&opts.out) {
        eprintln!("fuzz: cannot create out dir {}: {e}", opts.out.display());
        return 2;
    }
    let work = opts.out.join("work");
    if let Err(e) = std::fs::create_dir_all(&work) {
        eprintln!("fuzz: cannot create work dir {}: {e}", work.display());
        return 2;
    }
    let started = Instant::now();
    let mut counts: Vec<(Class, usize)> = Vec::new();
    let mut shape_divergences: Vec<(&'static str, usize)> = Vec::new();
    let mut ref_expectation_mismatches = 0usize;
    let mut repro_files = 0usize;
    for prog in &programs {
        // Reference first (in-process, cheap); Pirbaba build is the
        // expensive side and only runs when a binary was given.
        let r = ref_outcome_source(&prog.source);
        let ref_matches_expect = match prog.expect {
            Expect::Run => r.accepted && !r.panicked,
            Expect::Reject => !r.accepted && !r.panicked,
        };
        if !ref_matches_expect {
            ref_expectation_mismatches += 1;
        }
        let Some(pirbaba) = &opts.pirbaba else {
            continue;
        };
        let file = work.join("case.prr");
        if let Err(e) = std::fs::write(&file, &prog.source) {
            eprintln!("fuzz: cannot write {}: {e}", file.display());
            return 2;
        }
        let p = pirbaba_outcome(pirbaba, &file, &work, opts.build_secs, opts.run_secs);
        let (class, reason) = classify(prog.expect, &r.to_side(), &p.to_side());
        match counts.iter_mut().find(|(c, _)| *c == class) {
            Some((_, n)) => *n += 1,
            None => counts.push((class, 1)),
        }
        if class.is_divergence() {
            match shape_divergences.iter_mut().find(|(s, _)| *s == prog.shape) {
                Some((_, n)) => *n += 1,
                None => shape_divergences.push((prog.shape, 1)),
            }
            let stem = format!(
                "seed{}-{:05}-{}-{}",
                opts.seed,
                prog.index,
                prog.shape,
                class.as_str()
            );
            let repro = opts.out.join(format!("{stem}.prr"));
            let sidecar = opts.out.join(format!("{stem}.txt"));
            let report = format!(
                "seed={} index={} shape={} expect={}\nclass={} reason={}\n\
                 ref: {} note={:?} stdout={:?}\n\
                 pirbaba: {} note={:?} stdout={:?}\n\
                 reproduce: pirbaba-ref fuzz --seed {} --count {} --pirbaba <path>\n",
                opts.seed,
                prog.index,
                prog.shape,
                prog.expect.as_str(),
                class.as_str(),
                reason,
                r.to_side().describe(),
                r.note,
                r.stdout,
                p.to_side().describe(),
                p.note,
                p.stdout,
                opts.seed,
                prog.index + 1,
            );
            if std::fs::write(&repro, &prog.source).is_ok()
                && std::fs::write(&sidecar, report).is_ok()
            {
                repro_files += 1;
            }
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "fuzz seed={} count={} pirbaba={} elapsed={:.1}s",
        opts.seed,
        opts.count,
        opts.pirbaba.as_deref().unwrap_or("(ref-only)"),
        elapsed
    );
    println!("ref-expectation-mismatches={ref_expectation_mismatches}");
    let mut divergences = 0usize;
    let mut ref_bugs = 0usize;
    for class in [
        Class::Agree,
        Class::PirbabaBugCandidate,
        Class::RefBug,
        Class::SpecAmbiguity,
        Class::Timeout,
    ] {
        let n = counts
            .iter()
            .find(|(c, _)| *c == class)
            .map(|(_, n)| *n)
            .unwrap_or(0);
        println!("  {}={n}", class.as_str());
        if class.is_divergence() {
            divergences += n;
        }
        if class == Class::RefBug {
            ref_bugs = n;
        }
    }
    if !shape_divergences.is_empty() {
        shape_divergences.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        println!("divergences by shape:");
        for (shape, n) in &shape_divergences {
            println!("  {shape}={n}");
        }
    }
    println!(
        "repro files: {repro_files} in {} (one .prr + .txt per divergence)",
        opts.out.display()
    );
    if ref_bugs > 0 {
        println!("FAIL: reference bug(s) found (ref-bug class)");
        return 1;
    }
    if opts.pirbaba.is_none() && ref_expectation_mismatches > 0 {
        println!("FAIL: reference disagrees with generator expectation (ref-only mode)");
        return 1;
    }
    if opts.strict && divergences > 0 {
        println!("FAIL: --strict and {divergences} divergence(s) found");
        return 1;
    }
    0
}

fn parse_fuzz_cmd(args: &[String]) -> i32 {
    let known = ["--seed", "--count", "--corpus"];
    if let Err(e) = check_known_flags(args, &known) {
        eprintln!("parse-fuzz: {e}");
        return 2;
    }
    let seed = match parse_u64_flag(args, "--seed", 1) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("parse-fuzz: {e}");
            return 2;
        }
    };
    let count = match parse_u64_flag(args, "--count", 5000) {
        Ok(v) => v as usize,
        Err(e) => {
            eprintln!("parse-fuzz: {e}");
            return 2;
        }
    };
    let corpus = flag_value(args, "--corpus").unwrap_or("corpus");
    // Seed programs: every .prr in the corpus dir, sorted for
    // determinism. A missing dir degrades to token-soup/random only.
    let mut seed_sources: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(corpus) {
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "prr"))
            .collect();
        paths.sort();
        for path in paths {
            if let Ok(src) = std::fs::read_to_string(&path) {
                seed_sources.push(src);
            }
        }
    }
    let seeds: Vec<&str> = seed_sources.iter().map(String::as_str).collect();
    let started = Instant::now();
    let summary = pirbaba_ref::fuzzgen::parse_fuzz(seed, count, &seeds);
    println!(
        "parse-fuzz seed={seed} count={count} corpus-seeds={} elapsed={:.1}s",
        seeds.len(),
        started.elapsed().as_secs_f64()
    );
    println!(
        "  accepted={} rejected={} panicked={}",
        summary.accepted, summary.rejected, summary.panicked
    );
    if let Some((index, input)) = &summary.first_panic {
        println!(
            "FAIL: reference panicked on mutated input index={index} ({} bytes): {:?}",
            input.len(),
            String::from_utf8_lossy(input)
        );
        return 1;
    }
    0
}
