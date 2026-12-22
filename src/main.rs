//! pirbaba-ref CLI: check / run / ast / compare / cert-verify.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = real_main(&args);
    std::process::exit(code);
}

fn real_main(args: &[String]) -> i32 {
    if args.len() < 3 {
        eprintln!(
            "usage: pirbaba-ref <check|run|ast|compare|cert-verify> <file-or-dir> [--pirbaba <path>]"
        );
        return 2;
    }
    let cmd = args[1].as_str();
    let target = &args[2];
    match cmd {
        "check" | "run" | "ast" => {
            let src = match std::fs::read_to_string(target) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("cannot read {target}: {e}");
                    return 2;
                }
            };
            match pirbaba_ref::check_source(&src) {
                Ok(prog) => {
                    if cmd == "ast" {
                        print!("{}", pirbaba_ref::ast::pretty(&prog));
                        0
                    } else if cmd == "check" {
                        println!("accept: {target}");
                        0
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
            let text = match std::fs::read_to_string(target) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("cannot read {target}: {e}");
                    return 2;
                }
            };
            let report = pirbaba_ref::cert::verify_cert(&text);
            println!("certificate lines: {}", report.lines);
            for (cat, n) in &report.categories {
                println!("  {cat}: {n}");
            }
            println!("digest line present: {}", report.has_digest_line);
            for p in &report.problems {
                println!("problem: {p}");
            }
            if report.problems.is_empty() {
                0
            } else {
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

struct Outcome {
    accepted: bool,
    exit_code: Option<i32>,
    signal: Option<i32>,
    stdout: String,
    note: String,
}

fn run_with_timeout(mut cmd: Command, secs: u64) -> Outcome {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Outcome {
                accepted: false,
                exit_code: None,
                signal: None,
                stdout: String::new(),
                note: format!("spawn failed: {e}"),
            }
        }
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                if let Some(mut so) = child.stdout.take() {
                    let _ = so.read_to_string(&mut out);
                }
                #[cfg(unix)]
                let signal = {
                    use std::os::unix::process::ExitStatusExt;
                    status.signal()
                };
                #[cfg(not(unix))]
                let signal = None;
                return Outcome {
                    accepted: status.success() || status.code().is_some(),
                    exit_code: status.code(),
                    signal,
                    stdout: out,
                    note: String::new(),
                };
            }
            Ok(None) => {
                if start.elapsed() > Duration::from_secs(secs) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Outcome {
                        accepted: false,
                        exit_code: None,
                        signal: None,
                        stdout: String::new(),
                        note: format!("timeout after {secs}s"),
                    };
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                return Outcome {
                    accepted: false,
                    exit_code: None,
                    signal: None,
                    stdout: String::new(),
                    note: format!("wait failed: {e}"),
                }
            }
        }
    }
}

fn ref_outcome(src: &str) -> Outcome {
    let src_owned = src.to_string();
    let result = std::panic::catch_unwind(move || {
        match pirbaba_ref::check_source(&src_owned) {
            Ok(prog) => {
                let run = pirbaba_ref::interp::run(&prog);
                Outcome {
                    accepted: true,
                    exit_code: Some(run.exit_code as i32),
                    signal: None,
                    stdout: run.stdout,
                    note: run.trap.unwrap_or_default(),
                }
            }
            Err(diags) => Outcome {
                accepted: false,
                exit_code: None,
                signal: None,
                stdout: String::new(),
                note: diags
                    .first()
                    .map(|d| d.msg.clone())
                    .unwrap_or_else(|| "reject".to_string()),
            },
        }
    });
    match result {
        Ok(o) => o,
        Err(_) => Outcome {
            accepted: false,
            exit_code: None,
            signal: Some(-1),
            stdout: String::new(),
            note: "REFERENCE PANICKED (reference bug)".to_string(),
        },
    }
}

fn pirbaba_outcome(pirbaba: &str, file: &Path, tmp: &Path) -> Outcome {
    let out_bin: PathBuf = tmp.join("prog");
    let _ = std::fs::remove_file(&out_bin);
    let mut build = Command::new(pirbaba);
    build.arg("build").arg(file).arg(&out_bin);
    let build_out = run_with_timeout(build, 30);
    if build_out.signal.is_some() {
        return Outcome {
            accepted: false,
            exit_code: None,
            signal: build_out.signal,
            stdout: String::new(),
            note: format!("compiler killed by signal {:?}", build_out.signal),
        };
    }
    if build_out.exit_code != Some(0) {
        return Outcome {
            accepted: false,
            exit_code: build_out.exit_code,
            signal: None,
            stdout: String::new(),
            note: "compile rejected".to_string(),
        };
    }
    let run = Command::new(&out_bin);
    let run_out = run_with_timeout(run, 10);
    Outcome {
        accepted: true,
        exit_code: run_out.exit_code,
        signal: run_out.signal,
        stdout: run_out.stdout,
        note: run_out.note,
    }
}

fn compare(corpus: &Path, pirbaba: &str) -> i32 {
    let mut files: Vec<PathBuf> = Vec::new();
    match std::fs::read_dir(corpus) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().map(|e| e == "prr").unwrap_or(false) {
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
        "{:<38} {:<28} {:<28} {}",
        "case", "pirbaba-ref", "pirbaba 0.12.0", "verdict"
    );
    for file in &files {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let src = std::fs::read_to_string(file).unwrap_or_default();
        let is_contrast = name.starts_with("segfault_");
        let r = ref_outcome(&src);
        let p = pirbaba_outcome(pirbaba, file, &tmp);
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
