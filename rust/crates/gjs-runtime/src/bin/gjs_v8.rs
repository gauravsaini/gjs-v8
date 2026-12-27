//! GJS-compatible CLI (`gjs-v8`) backed by pluggable V8, SpiderMonkey, or legacy GJS adapters.

use gjs_runtime::{GjsRuntimeManager, RuntimeOptions, SelectedEngine};
use std::env;
use std::io::{self, BufRead, Write};
use std::os::raw::c_int;
use std::path::PathBuf;
use std::process::ExitCode;

extern "C" {
    fn isatty(fd: c_int) -> c_int;
}

fn stdin_is_tty() -> bool {
    unsafe { isatty(0) != 0 }
}

fn print_usage() {
    println!(
        "Usage: gjs-v8 [OPTIONS] [SCRIPT] [ARGS...]\n\
         \n\
         Options:\n\
           -m, --module                 Execute script or -c code as an ES module\n\
           -c, --command=CODE           Execute JavaScript code passed as a string\n\
           -I, --include-path=DIR       Add DIR to module search paths\n\
           -d, --debugger               Start interactive debugger / REPL inspection mode\n\
           --inspect-stdio              Run Chrome DevTools Protocol (CDP) JSON-RPC over stdin/stdout\n\
           --inspect[=HOST:PORT]        Start live HTTP + WebSocket CDP inspector server (default: 127.0.0.1:9229)\n\
           --inspect-brk[=HOST:PORT]    Start live CDP inspector and break on first statement of target script\n\
           --profile[=FILE]             Record engine CPU profile (.syscap Sysprof capture or Chrome JSON; default: gjs-v8-profile.json)\n\
           --engine=BACKEND             Select engine backend: v8 | spidermonkey | gjs-legacy\n\
           --diagnostics                Print runtime backend diagnostics to stderr\n\
           --version                    Print gjs-v8 version and exit\n\
           --jsversion                  Print active JS engine version and exit\n\
           -h, --help                   Show this help message"
    );
}

fn run_repl(mgr: &GjsRuntimeManager, debugger_mode: bool) -> ExitCode {
    let interactive = stdin_is_tty();
    if interactive {
        let info = mgr.info();
        println!(
            "gjs-v8 0.1.0 {} ({} {}) — type .help for commands, .quit to exit",
            if debugger_mode { "debugger" } else { "REPL" },
            info.engine_name,
            info.engine_version
        );
    }

    let prompt = if debugger_mode { "db> " } else { "gjs-v8> " };
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    let mut line_no: usize = 0;

    loop {
        if interactive {
            print!("{prompt}");
            let _ = io::stdout().flush();
        }
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => {
                if interactive {
                    println!();
                }
                break;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("gjs-v8: stdin read error: {e}");
                return ExitCode::from(1);
            }
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        line_no += 1;

        match trimmed {
            ".quit" | ".exit" => break,
            ".help" => {
                println!(
                    "REPL / Debugger commands:\n\
                       .help             Show this help message\n\
                       .info             Print runtime and engine diagnostics\n\
                       .gc               Trigger full garbage collection and print heap stats\n\
                       .bt               Print current JS call stack (ABI v2 debugger_get_stack)\n\
                       .inspect <expr>   Evaluate and inspect expression JSON (ABI v2 debugger)\n\
                       .quit             Exit the REPL"
                );
                continue;
            }
            ".info" => {
                println!("{}", mgr.diagnostics_report());
                continue;
            }
            ".gc" => {
                match mgr.runtime().gc(true) {
                    Ok(()) => {
                        let stats = mgr.runtime().memory_stats().unwrap_or_default();
                        println!(
                            "GC complete (gc_count={}, used_heap_bytes={}, live_handles={}, live_native_objects={})",
                            stats.gc_count,
                            stats.used_heap_bytes,
                            stats.live_handles,
                            stats.live_native_objects
                        );
                    }
                    Err(e) => eprintln!("GC error: {e}"),
                }
                continue;
            }
            ".bt" => {
                let stack = mgr.get_stack_trace();
                if stack.trim().is_empty() {
                    println!("(no active stack frames)");
                } else {
                    println!("{}", stack.trim_end());
                }
                continue;
            }
            _ => {
                if let Some(expr) = trimmed.strip_prefix(".inspect ") {
                    match mgr.debugger_eval_inspect(expr.trim()) {
                        Ok(json) => println!("{json}"),
                        Err(err) => eprintln!("Inspect error: {err}"),
                    }
                    continue;
                }
            }
        }

        if debugger_mode && mgr.info().has_debugger() {
            match mgr.debugger_eval_inspect(trimmed) {
                Ok(json) => println!("{json}"),
                Err(err) => eprintln!("Uncaught exception: {err}"),
            }
        } else {
            match mgr.eval_repl_line(trimmed, line_no) {
                Ok(Some(formatted)) => println!("{formatted}"),
                Ok(None) => {}
                Err(err) => {
                    eprintln!("Uncaught exception: {err}");
                }
            }
        }
    }

    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = env::args().collect();
    let mut as_module = false;
    let mut debugger_mode = false;
    let mut inspect_stdio = false;
    let mut inspect_addr: Option<String> = None;
    let mut inspect_brk = false;
    let mut profile_output: Option<PathBuf> = None;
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
            "-d" | "--debugger" => debugger_mode = true,
            "--inspect-stdio" => inspect_stdio = true,
            "--inspect" => inspect_addr = Some("127.0.0.1:9229".into()),
            "--inspect-brk" => {
                inspect_addr = Some("127.0.0.1:9229".into());
                inspect_brk = true;
            }
            "--profile" => profile_output = Some(PathBuf::from("gjs-v8-profile.json")),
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
                } else if let Some(val) = other.strip_prefix("--inspect=") {
                    inspect_addr = Some(gjs_runtime::cdp_server::parse_inspect_addr(val));
                } else if let Some(val) = other.strip_prefix("--inspect-brk=") {
                    inspect_addr = Some(gjs_runtime::cdp_server::parse_inspect_addr(val));
                    inspect_brk = true;
                } else if let Some(val) = other.strip_prefix("--profile=") {
                    let target = if val.is_empty() {
                        "gjs-v8-profile.json"
                    } else {
                        val
                    };
                    profile_output = Some(PathBuf::from(target));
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

    let profiling_active = if let Some(ref prof_path) = profile_output {
        let title = script_file
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "gjs-v8".into());
        match mgr.profiler_start(&title) {
            Ok(()) => true,
            Err(e) => {
                eprintln!(
                    "gjs-v8: failed to start profiler (target '{}'): {e}",
                    prof_path.display()
                );
                return ExitCode::from(1);
            }
        }
    } else {
        false
    };

    let run_legacy_inspector_mode = |mgr: &GjsRuntimeManager| -> ExitCode {
        if !mgr.info().has_cdp_inspector() {
            eprintln!(
                "gjs-v8: selected engine '{}' does not support CDP inspector",
                mgr.selected_engine().as_str()
            );
            return ExitCode::from(1);
        }
        if inspect_stdio {
            match gjs_runtime::cdp_server::run_cdp_stdio(|req| {
                mgr.inspector_cdp_dispatch(req).map_err(|e| e.to_string())
            }) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("gjs-v8: --inspect-stdio I/O error: {e}");
                    ExitCode::from(1)
                }
            }
        } else if let Some(ref addr) = inspect_addr {
            let info = mgr.info();
            match gjs_runtime::cdp_server::run_cdp_tcp_server(
                addr,
                &info.engine_name,
                &info.engine_version,
                |req| mgr.inspector_cdp_dispatch(req).map_err(|e| e.to_string()),
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("gjs-v8: --inspect ({addr}) server error: {e}");
                    ExitCode::from(1)
                }
            }
        } else {
            ExitCode::SUCCESS
        }
    };

    let use_live_inspector = inspect_addr.is_some() && !inspect_stdio;
    let live_inspector = if use_live_inspector {
        let addr = inspect_addr.as_deref().unwrap_or("127.0.0.1:9229");
        if mgr.info().has_live_cdp_inspector() {
            let target_title = script_file
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or(if command_code.is_some() {
                    "<command-line>"
                } else {
                    "gjs-v8"
                })
                .to_string();
            let target_url = if let Some(ref p) = script_file {
                let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
                format!("file://{}", abs.display())
            } else {
                "file:///gjs-v8".to_string()
            };
            match gjs_runtime::cdp_server::LiveCdpServer::start(
                &mgr,
                addr,
                inspect_brk,
                &target_title,
                &target_url,
            ) {
                Ok(srv) => Some(srv),
                Err(e) => {
                    eprintln!("gjs-v8: failed to start live CDP inspector on {addr}: {e}");
                    return ExitCode::from(1);
                }
            }
        } else if inspect_brk {
            eprintln!(
                "gjs-v8: --inspect-brk requires a backend with live CDP inspector support (use --engine=v8)"
            );
            return ExitCode::from(1);
        } else {
            None
        }
    } else {
        None
    };

    let has_target = command_code.is_some() || script_file.is_some();
    if inspect_brk && has_target {
        if let Some(ref srv) = live_inspector {
            srv.wait_for_debugger_start();
        }
    }

    let mut exit_code = if let Some(code) = command_code {
        let res = if as_module {
            let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            mgr.eval_module_code(&code, &cwd)
        } else {
            mgr.eval_script(&code, "<command-line>")
        };
        match res {
            Ok(()) => {
                if let Some(ref srv) = live_inspector {
                    srv.wait_for_disconnect_if_connected();
                    ExitCode::SUCCESS
                } else if inspect_stdio || inspect_addr.is_some() {
                    run_legacy_inspector_mode(&mgr)
                } else if debugger_mode {
                    run_repl(&mgr, true)
                } else {
                    ExitCode::SUCCESS
                }
            }
            Err(err) => {
                eprintln!("Uncaught exception: {err}");
                if let Some(ref srv) = live_inspector {
                    srv.wait_for_disconnect_if_connected();
                }
                ExitCode::from(1)
            }
        }
    } else if let Some(path) = script_file {
        match mgr.eval_file(&path, as_module) {
            Ok(()) => {
                if let Some(ref srv) = live_inspector {
                    srv.wait_for_disconnect_if_connected();
                    ExitCode::SUCCESS
                } else if inspect_stdio || inspect_addr.is_some() {
                    run_legacy_inspector_mode(&mgr)
                } else if debugger_mode {
                    run_repl(&mgr, true)
                } else {
                    ExitCode::SUCCESS
                }
            }
            Err(err) => {
                eprintln!("Uncaught exception: {err}");
                if let Some(ref srv) = live_inspector {
                    srv.wait_for_disconnect_if_connected();
                }
                ExitCode::from(1)
            }
        }
    } else if let Some(ref srv) = live_inspector {
        srv.run_forever();
        ExitCode::SUCCESS
    } else if inspect_stdio || inspect_addr.is_some() {
        run_legacy_inspector_mode(&mgr)
    } else {
        run_repl(&mgr, debugger_mode)
    };

    if let Some(srv) = live_inspector {
        srv.shutdown();
    }

    if profiling_active {
        if let Some(ref prof_path) = profile_output {
            match mgr.profiler_stop() {
                Ok(json) => {
                    let is_syscap = prof_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("syscap"))
                        .unwrap_or(false);
                    if is_syscap {
                        if let Err(e) = gjs_sysprof::write_profile_json_to_syscap(&json, prof_path) {
                            eprintln!(
                                "gjs-v8: failed to write Sysprof .syscap capture to '{}': {e}",
                                prof_path.display()
                            );
                            exit_code = ExitCode::from(1);
                        }
                    } else if let Err(e) = std::fs::write(prof_path, json.as_bytes()) {
                        eprintln!(
                            "gjs-v8: failed to write profile to '{}': {e}",
                            prof_path.display()
                        );
                        exit_code = ExitCode::from(1);
                    }
                }
                Err(e) => {
                    eprintln!("gjs-v8: failed to stop profiler: {e}");
                    exit_code = ExitCode::from(1);
                }
            }
        }
    }

    if show_diagnostics {
        eprintln!("{}", mgr.diagnostics_report());
    }

    exit_code
}
