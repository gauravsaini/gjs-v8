//! Phase 9: Rust micro-benchmark & stability stress harness (`gjs-bench`).
//!
//! Measures isolate/runtime creation & teardown overhead, RSS growth across
//! multiple runtimes, timed GC pause latency under heap pressure, and runs a
//! 50-cycle stability stress test across V8 and SpiderMonkey backends.

use gjs_engine_abi::{AdapterLibrary, EngineRuntime};
use gjs_gi::GiContextState;
use gjs_runtime::{find_adapter_path, read_proc_rss_kb, SelectedEngine};
use std::env;
use std::time::Instant;

fn bench_engine(engine: SelectedEngine) {
    let adapter_path = find_adapter_path(engine).expect("find adapter");
    let lib = AdapterLibrary::load(&adapter_path).expect("load adapter");
    let info = lib.info();

    // 1. Isolate / Runtime creation & teardown latency + RSS delta (10 runtimes)
    let rss_before = read_proc_rss_kb().unwrap_or(0);
    let mut create_ms = Vec::new();
    let mut destroy_ms = Vec::new();
    for _ in 0..10 {
        let t0 = Instant::now();
        let rt = EngineRuntime::new(lib, 0, true).expect("runtime_create");
        let ctx = rt.create_context().expect("context_create");
        let _ = ctx.eval_script("1 + 1", "init.js").expect("eval");
        create_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

        let t1 = Instant::now();
        drop(ctx);
        drop(rt);
        destroy_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
    }
    let rss_after_create = read_proc_rss_kb().unwrap_or(0);
    create_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    destroy_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());

    // 2. GC pause duration under 50k JS objects + 500 GObjects heap pressure
    let mut gc_pauses_ms = Vec::new();
    let mut heap_before_gc = 0usize;
    let mut heap_after_gc = 0usize;
    {
        let rt = EngineRuntime::new(lib, 0, true).expect("runtime");
        let ctx = rt.create_context().expect("ctx");
        let gi = GiContextState::new();
        let gio = gi.load_namespace(&ctx, "Gio", Some("2.0")).expect("Gio");
        ctx.global().unwrap().set_property("Gio", &gio).unwrap();

        for round in 0..5 {
            ctx.eval_script(
                r#"
                {
                    const arr = [];
                    for (let i = 0; i < 50000; i++) {
                        arr.push({ idx: i, text: 'item-' + i });
                    }
                    for (let i = 0; i < 500; i++) {
                        new Gio.SimpleAction({ name: 'gc-' + i, enabled: true });
                    }
                }
                "#,
                "gc_pressure.js",
            )
            .expect("gc pressure");

            if round == 0 {
                heap_before_gc = rt.memory_stats().unwrap().used_heap_bytes;
            }
            let tg = Instant::now();
            rt.gc(true).expect("gc");
            gc_pauses_ms.push(tg.elapsed().as_secs_f64() * 1000.0);
            if round == 0 {
                heap_after_gc = rt.memory_stats().unwrap().used_heap_bytes;
            }
        }
    }
    gc_pauses_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());

    // 3. Stability stress test: 50 cycles of runtime create + GI + signals + timer + GC + destroy
    let rss_stress_start = read_proc_rss_kb().unwrap_or(0);
    let t_stress = Instant::now();
    for cycle in 0..50 {
        let rt = EngineRuntime::new(lib, 0, false).expect("stress rt");
        let ctx = rt.create_context().expect("stress ctx");
        let gi = GiContextState::new();
        let glib = gi.load_namespace(&ctx, "GLib", Some("2.0")).unwrap();
        let gio = gi.load_namespace(&ctx, "Gio", Some("2.0")).unwrap();
        let glob = ctx.global().unwrap();
        glob.set_property("GLib", &glib).unwrap();
        glob.set_property("Gio", &gio).unwrap();

        let code = format!(
            r#"
            const act = new Gio.SimpleAction({{ name: 'stress-{cycle}', enabled: true }});
            let fired = 0;
            const hid = act.connect('notify::enabled', () => {{ fired++; }});
            for (let i = 0; i < 20; i++) act.enabled = (i % 2 === 0);
            act.disconnect(hid);
            if (fired !== 20) throw new Error('expected 20 notifications, got ' + fired);
            const loop = new GLib.MainLoop(null, false);
            GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {{ loop.quit(); return GLib.SOURCE_REMOVE; }});
            loop.run();
            "#
        );
        ctx.eval_script(&code, "stress.js").expect("stress eval");
        rt.gc(true).expect("stress gc");
    }
    let stress_ms = t_stress.elapsed().as_secs_f64() * 1000.0;
    let rss_stress_end = read_proc_rss_kb().unwrap_or(0);

    // Emit clean JSON object for aggregation
    println!(
        "{{\"engine\":\"{}\",\"engine_name\":\"{}\",\"engine_version\":\"{}\",\
         \"isolate_create_median_ms\":{:.3},\"isolate_destroy_median_ms\":{:.3},\
         \"rss_before_kb\":{},\"rss_after_10_isolates_kb\":{},\
         \"gc_pause_median_ms\":{:.3},\"gc_pause_max_ms\":{:.3},\
         \"heap_before_gc_bytes\":{},\"heap_after_gc_bytes\":{},\
         \"stability_50_cycles_ms\":{:.2},\"rss_stress_start_kb\":{},\"rss_stress_end_kb\":{}}}",
        engine.as_str(),
        info.engine_name,
        info.engine_version,
        create_ms[create_ms.len() / 2],
        destroy_ms[destroy_ms.len() / 2],
        rss_before,
        rss_after_create,
        gc_pauses_ms[gc_pauses_ms.len() / 2],
        gc_pauses_ms[gc_pauses_ms.len() - 1],
        heap_before_gc,
        heap_after_gc,
        stress_ms,
        rss_stress_start,
        rss_stress_end,
    );
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let target = args.get(1).map(|s| s.as_str()).unwrap_or("v8");
    let eng = SelectedEngine::parse(target).expect("valid engine (v8|spidermonkey)");
    bench_engine(eng);
}
