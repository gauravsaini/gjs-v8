//! GJS-compatible CLI (`gjs-v8`) backed by pluggable V8, SpiderMonkey, or legacy GJS adapters.

use gjs_runtime::{GjsRuntimeManager, RuntimeOptions, SelectedEngine};
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn print_usage() {
    println!(
        "Usage: gjs-v8 [OPTIONS] [SCRIPT] [ARGS...]\n\
         \n\
         Options:\n\
           -m, --module                 Execute script or -c code as an ES module\n\
           -c, --command=CODE           Execute JavaScript code passed as a string\n\
           -I, --include-path=DIR       Add DIR to module search paths\n\
           --engine=BACKEND             Select engine backend: v8 | spidermonkey | gjs-legacy\n\
           --diagnostics                Print runtime backend diagnostics to stderr\n\
           --version                    Print gjs-v8 version and exit\n\
           --jsversion                  Print active JS engine version and exit\n\
           -h, --help                   Show this help message"
    );
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = env::args().collect();
    let mut as_module = false;
    let mut command_code: Option<String> = None;
    let mut engine_override: Option<String> = None;
    let mut show_diagnostics = env::var("GJS_DIAGNOSTICS").map(|v| v == "1").unwrap_or(false);
    let mut show_version = false;
    let mut show_jsversion = false;
    let mut search_paths: Vec<PathBuf> = Vec::new();
    let mut script_file: Option<PathBuf> = None;
    let mut script_argv: Vec<String> = Vec::new();

    let mut i = 1usize;
    while i < raw_args.len() {
        let arg = &raw_args[i];
        if script_file.is_some() {
            script_argv.push(arg.clone());
            i += 1;
            continue;
        }
        if arg == "--" {
            i += 1;
            while i < raw_args.len() {
                script_argv.push(raw_args[i].clone());
                i += 1;
            }
            break;
        }
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            "-m" | "--module" => as_module = true,
            "--diagnostics" => show_diagnostics = true,
            "--version" => show_version = true,
            "--jsversion" => show_jsversion = true,
            "-c" | "--command" => {
                i += 1;
                if i >= raw_args.len() {
                    eprintln!("gjs-v8: missing argument for {arg}");
                    return ExitCode::from(2);
                }
                command_code = Some(raw_args[i].clone());
            }
            "-I" | "--include-path" => {
                i += 1;
                if i >= raw_args.len() {
                    eprintln!("gjs-v8: missing argument for {arg}");
                    return ExitCode::from(2);
                }
                search_paths.push(PathBuf::from(&raw_args[i]));
            }
            "--engine" => {
                i += 1;
                if i >= raw_args.len() {
                    eprintln!("gjs-v8: missing argument for --engine");
                    return ExitCode::from(2);
                }
                engine_override = Some(raw_args[i].clone());
            }
            other => {
                if let Some(val) = other.strip_prefix("--engine=") {
                    engine_override = Some(val.to_string());
                } else if let Some(val) = other.strip_prefix("--command=") {
                    command_code = Some(val.to_string());
                } else if let Some(val) = other.strip_prefix("--include-path=") {
                    search_paths.push(PathBuf::from(val));
                } else if other.starts_with('-') {
                    eprintln!("gjs-v8: unknown option '{other}'");
                    return ExitCode::from(2);
                } else {
                    script_file = Some(PathBuf::from(other));
                }
            }
        }
        i += 1;
    }

    let selected = match SelectedEngine::resolve_selection(engine_override.as_deref()) {
        Ok(e) => e,
        Err(msg) => {
            eprintln!("gjs-v8: {msg}");
            return ExitCode::from(2);
        }
    };

    let program_name = script_file
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw_args.first().cloned().unwrap_or_else(|| "gjs-v8".into()));

    let mgr = match GjsRuntimeManager::new(RuntimeOptions {
        engine: selected,
        max_heap_bytes: 0,
        enable_diagnostics: show_diagnostics,
        search_paths,
        program_name,
        argv: script_argv,
    }) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("gjs-v8: initialization error: {e}");
            return ExitCode::from(1);
        }
    };

    if show_version {
        let info = mgr.info();
        println!(
            "gjs-v8 0.1.0 (GJS 1.86 compat, backend={} [{} {}])",
            selected.as_str(),
            info.engine_name,
            info.engine_version
        );
        if show_diagnostics {
            eprintln!("{}", mgr.diagnostics_report());
        }
        return ExitCode::SUCCESS;
    }

    if show_jsversion {
        let info = mgr.info();
        println!("{} {}", info.engine_name, info.engine_version);
        if show_diagnostics {
            eprintln!("{}", mgr.diagnostics_report());
        }
        return ExitCode::SUCCESS;
    }

    let run_res = if let Some(code) = command_code {
        if as_module {
            let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            mgr.eval_module_code(&code, &cwd)
        } else {
            mgr.eval_script(&code, "<command-line>")
        }
    } else if let Some(path) = script_file {
        mgr.eval_file(&path, as_module)
    } else {
        if show_diagnostics {
            eprintln!("{}", mgr.diagnostics_report());
            return ExitCode::SUCCESS;
        }
        print_usage();
        return ExitCode::from(2);
    };

    if show_diagnostics {
        eprintln!("{}", mgr.diagnostics_report());
    }

    match run_res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Uncaught exception: {err}");
            ExitCode::from(1)
        }
    }
}
