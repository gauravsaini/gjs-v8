# Drop-In `libgjs.so.0` C/GObject ABI Parity & Symbol Audit

`gjs-v8` implements the **complete public upstream GNOME GJS `<gjs/gjs.h>` C/GObject ABI** in `adapters/gjs_compat_shim/gjs_compat_shim.c`, backed by the engine-neutral C11 embedder library `libgjs_v8_embed.so` (`engine/include/gjs_v8_embed.h`, `rust/crates/gjs-embedder/`).

Two identical-ABI shared libraries can be built from `adapters/gjs_compat_shim/build_shim.sh`:

| Build Mode | Command | Output Artifact | ELF `SONAME` | Use Case |
| :--- | :--- | :--- | :--- | :--- |
| Default | `bash adapters/gjs_compat_shim/build_shim.sh` | `build/adapters/libgjs_v8_compat.so` | `libgjs_v8_compat.so` | Explicit `-lgjs_v8_compat` embedding alongside system GJS |
| Drop-In SONAME | `bash adapters/gjs_compat_shim/build_shim.sh --soname-dropin` | `build/adapters/dropin/libgjs.so.0` (+ `libgjs.so` symlink) | `libgjs.so.0` | Binary drop-in via `LD_LIBRARY_PATH` or `-Lbuild/adapters/dropin -lgjs` for unmodified `gnome-shell` / `libshell-17.so` |

Both libraries honor `GJS_ENGINE` (`v8`, `spidermonkey`, `gjs-legacy`) at runtime and have **zero linkage** to `/usr/lib/x86_64-linux-gnu/libgjs.so.0` or `libmozjs-140`.

---

## 1. Executive Coverage Summary

Audited against Ubuntu 25.10 (`libgjs0 1.86.0-1` at `/usr/lib/x86_64-linux-gnu/libgjs.so.0` and `gnome-shell 49.0-1ubuntu1.3`):

| Audit Surface | Required Symbols | Implemented in `libgjs_v8_compat.so` & `dropin/libgjs.so.0` | Coverage |
| :--- | :---: | :---: | :---: |
| **Public `<gjs/gjs.h>` headers** (`context.h`, `coverage.h`, `error-types.h`, `mem.h`, `profiler.h`) | **38** | **38** | **100% (38/38)** |
| **Ubuntu 25.10 `/usr/bin/gnome-shell`** (`49.0-1ubuntu1.3`) | **6** | **6** | **100% (6/6)** |
| **Ubuntu 25.10 `/usr/lib/gnome-shell/libshell-17.so`** (`49.0-1ubuntu1.3`) | **1** | **1** | **100% (1/1)** |
| **Combined Ubuntu GNOME Shell 49** (`gnome-shell` + all `usr/lib/gnome-shell/*.so`) | **7** | **7** | **100% (7/7)** |
| **System `/usr/lib/x86_64-linux-gnu/libgjs.so.0`** (all exported `gjs_*` symbols) | **92** | **38** public (+ 54 private non-header symbols, see §3) | **100% public ABI** (38/38 public; 38/92 total) |

---

## 2. Complete Public `<gjs/gjs.h>` Symbol Audit Table (38/38)

Every public symbol declared across `third_party/sysroot/usr/include/gjs-1.0/gjs/{context,coverage,error-types,gjs,macros,mem,profiler}.h`:

| # | Symbol | Header | In System `libgjs.so.0` | Imported by GNOME Shell 49 | Implemented (`libgjs_v8_compat.so` / `dropin/libgjs.so.0`) | Backing C11 Embedder / Runtime Implementation |
| :-: | :--- | :--- | :-: | :-: | :-: | :--- |
| 1 | `gjs_context_get_type` | `gjs/context.h` | Yes | **Yes** (`libshell-17.so`) | **Yes** | `GObject` final type `"GjsContext"` with all 7 upstream properties |
| 2 | `gjs_context_new` | `gjs/context.h` | Yes | No | **Yes** | `g_object_new(GJS_TYPE_CONTEXT, NULL)` |
| 3 | `gjs_context_new_with_search_path` | `gjs/context.h` | Yes | No | **Yes** | `g_object_new(GJS_TYPE_CONTEXT, "search-path", ...)` |
| 4 | `gjs_context_eval` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_eval` |
| 5 | `gjs_context_eval_file` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_eval_file` (disk, `file://`, `resource://`, honors `exec-as-module`) |
| 6 | `gjs_context_eval_module` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_eval_module` (evaluates module registered by identifier) |
| 7 | `gjs_context_eval_module_file` | `gjs/context.h` | Yes | **Yes** (`gnome-shell`) | **Yes** | `gjs_v8_context_eval_module_file` (supports disk paths, `file://`, and `resource:///org/gnome/shell/ui/init.js`) |
| 8 | `gjs_context_register_module` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_register_module` (loads `file://`, `resource://`, or path; rejects duplicates) |
| 9 | `gjs_context_run_in_realm` | `gjs/context.h` | Yes | No | **Yes** | Activates context as current, invokes `GjsContextInRealmFunc`, restores prior current context |
| 10 | `gjs_context_define_string_array` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_define_string_array` (direct JS array creation; updates `imports.system.programArgs` for `ARGV`) |
| 11 | `gjs_context_set_argv` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_set_argv` |
| 12 | `gjs_context_gc` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_gc` (full GC) |
| 13 | `gjs_context_maybe_gc` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_gc` |
| 14 | `gjs_context_get_all` | `gjs/context.h` | Yes | No | **Yes** | Thread-safe ref'd `GList*` of all live `GjsContext` instances |
| 15 | `gjs_context_get_current` | `gjs/context.h` | Yes | No | **Yes** | Returns thread-safe current `GjsContext*` |
| 16 | `gjs_context_make_current` | `gjs/context.h` | Yes | No | **Yes** | Sets current `GjsContext*` and refreshes cached engine version |
| 17 | `gjs_context_get_native_context` | `gjs/context.h` | Yes | No | **Yes** | Returns opaque `GjsV8Context*` |
| 18 | `gjs_context_get_profiler` | `gjs/context.h` | Yes | **Yes** (`gnome-shell`) | **Yes** | Returns context-owned `GjsProfiler*` wired to ABI v2 profiler + `gjs-sysprof` |
| 19 | `gjs_context_get_repl_history_path` | `gjs/context.h` | Yes | No | **Yes** | Returns configured `repl-history-path` or `$XDG_CACHE_HOME/gjs/repl-history` |
| 20 | `gjs_context_print_stack_stderr` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_get_stack_trace` printed to `stderr` |
| 21 | `gjs_context_setup_debugger_console` | `gjs/context.h` | Yes | No | **Yes** | Marks debugger console initialized on `GjsContext` |
| 22 | `gjs_get_js_version` | `gjs/context.h` | Yes | No | **Yes** | `gjs_v8_context_engine_version` (e.g. `Google V8 11.3.244.8-node.29`, `Mozilla SpiderMonkey JavaScript-C140.3.0`) |
| 23 | `gjs_dumpstack` | `gjs/context.h` | Yes | **Yes** (`gnome-shell`) | **Yes** | Prints current `GjsContext` JS stack trace to `stderr` |
| 24 | `gjs_profiler_chain_signal` | `gjs/context.h` | Yes | No | **Yes** | Reports `true` for `SIGPROF` while profiler is running, `false` otherwise |
| 25 | `gjs_profiler_get_type` | `gjs/profiler.h` | Yes | No | **Yes** | `G_TYPE_POINTER` subtype `"GjsProfiler"` (exact match to upstream `libgjs.so.0`) |
| 26 | `gjs_profiler_set_filename` | `gjs/profiler.h` | Yes | No | **Yes** | Sets destination `.syscap` / `.json` output path |
| 27 | `gjs_profiler_set_fd` | `gjs/profiler.h` | Yes | **Yes** (`gnome-shell`) | **Yes** | Streams real `.syscap` (`0xFDCA975E`) payload to caller-supplied file descriptor and closes on stop |
| 28 | `gjs_profiler_set_capture_writer` | `gjs/profiler.h` | Yes | No | **Yes** | Stores external capture writer pointer (mutually exclusive with filename/fd) |
| 29 | `gjs_profiler_start` | `gjs/profiler.h` | Yes | **Yes** (`gnome-shell`) | **Yes** | `gjs_v8_context_profiler_start` |
| 30 | `gjs_profiler_stop` | `gjs/profiler.h` | Yes | **Yes** (`gnome-shell`) | **Yes** | `gjs_v8_context_profiler_stop_to_file` writing valid binary `.syscap` (`0xFDCA975E`) via `gjs-sysprof` |
| 31 | `gjs_coverage_get_type` | `gjs/coverage.h` | Yes | No | **Yes** | `GObject` final type `"GjsCoverage"` with all 4 upstream properties |
| 32 | `gjs_coverage_new` | `gjs/coverage.h` | Yes | No | **Yes** | `g_object_new(GJS_TYPE_COVERAGE, ...)` |
| 33 | `gjs_coverage_enable` | `gjs/coverage.h` | Yes | No | **Yes** | Sets atomic coverage-enabled flag |
| 34 | `gjs_coverage_write_statistics` | `gjs/coverage.h` | Yes | No | **Yes** | Writes valid LCOV `coverage.lcov` (`TN:`, `SF:`, `DA:`, `LF:`, `LH:`, `end_of_record`) into `output-directory` |
| 35 | `gjs_memory_report` | `gjs/mem.h` | Yes | No | **Yes** | `gjs_v8_context_memory_report` printed to `stderr` |
| 36 | `gjs_error_quark` | `gjs/error-types.h` | Yes | No | **Yes** | `"gjs-error-quark"` |
| 37 | `gjs_js_error_quark` | `gjs/error-types.h` | Yes | No | **Yes** | `"gjs-js-error-quark"` |
| 38 | `gjs_js_error_get_type` | `gjs/error-types.h` | Yes | No | **Yes** | `GEnum` type `"GjsJSError"` with all 9 `GjsJSError` enum values |

### GObject Property & GType Parity

- **`GjsContext`** (7/7 upstream properties): `search-path` (`GStrv`), `program-name` (`gchararray`), `program-path` (`gchararray`), `profiler-enabled` (`gboolean`), `profiler-sigusr2` (`gboolean`), `exec-as-module` (`gboolean`), `repl-history-path` (`gchararray`).
- **`GjsCoverage`** (4/4 upstream properties): `prefixes` (`GStrv`), `context` (`GjsContext`), `cache` (`GFile`), `output-directory` (`GFile`).
- **`GjsProfiler`**: `G_TYPE_POINTER` subtype `"GjsProfiler"`.
- **`GjsJSError`**: `GEnum` subtype `"GjsJSError"` (`GJS_JS_ERROR_ERROR` through `GJS_JS_ERROR_URI_ERROR`, 9 values).

---

## 3. Remaining 54 Non-Header Private Symbols in System `libgjs.so.0`

The other 54 `gjs_*` symbols exported by `/usr/lib/x86_64-linux-gnu/libgjs.so.0` are **not declared in `<gjs/gjs.h>`** and are **not imported by GNOME Shell 49** (`gnome-shell`, `libshell-17.so`, `libst-17.so`, `libshew-0.so`, `libgvc.so`, `libgnome-shell-menu.so`). They exist solely for upstream GJS's internal `GjsPrivate-1.0.typelib`, SpiderMonkey internals, or the upstream `gjs-console` binary:

| Category | Count | Symbols (System `libgjs.so.0` Internal Only) | GJS-V8 Equivalent |
| :--- | :---: | :--- | :--- |
| `GjsPrivate` D-Bus helpers | 5 | `gjs_dbus_implementation_{emit_property_changed,emit_signal,get_type,unexport,unexport_from_connection}` | Handled directly in `gjs-gi` (`Gio.DBusExportedObject`) |
| `GjsPrivate` GRegex / MatchInfo | 20 | `gjs_match_info_{expand_references,fetch,fetch_all,fetch_named,fetch_named_pos,fetch_pos,free,get_match_count,get_regex,get_string,get_type,is_partial_match,matches,next,ref,unref}`, `gjs_regex_{match,match_all,match_all_full,match_full}` | Standard JS RegExp / `GLib.Regex` via `gjs-gi` |
| `GjsPrivate` GTK / Gio / GObject helpers | 10 | `gjs_g_binding_group_bind_full`, `gjs_g_object_bind_property_full`, `gjs_gtk_container_child_set_property`, `gjs_gtk_custom_sorter_{new,set_sort_func}`, `gjs_list_store_{insert_sorted,sort}`, `gjs_param_spec_get_{flags,owner_type,value_type}` | Native `gjs-gi` bindings |
| `GjsPrivate` Logging & Locale | 6 | `gjs_log_set_writer_{default,func}`, `gjs_bindtextdomain`, `gjs_textdomain`, `gjs_set_thread_locale`, `gjs_locale_category_get_type` | `GLib.log_structured` / `log_set_writer_func` & `gettext` ESM builtin |
| `gjs-console` internal REPL helpers | 5 | `gjs_clear_terminal`, `gjs_console_{clear,get_repl_history_path,is_tty,write_repl_history}` | Built into `gjs-v8` CLI REPL (`gjs_context_get_repl_history_path` is public) |
| SpiderMonkey-specific `JSClass` structs | 8 | `gjs_cairo_pdf_surface_proto_props`, `gjs_gobject_{class,interface}_info`, `gjs_importer_{class,proto_funcs}`, `gjs_native_promise_module_funcs`, `gjs_param_class`, `gjs_repo_class` | Engine-neutral ABI (`gjs_engine_abi.h`) — intentionally omitted so zero SpiderMonkey types leak |

---

## 4. C11 Embedder API Surface (`engine/include/gjs_v8_embed.h`)

`libgjs_v8_embed.so` exports 18 clean, engine-neutral C11 functions (verified with `gcc -std=c11 -Wall -Wextra -Werror -Wpedantic` and `g++ -std=c++17 -Wall -Wextra -Werror`, zero V8/SpiderMonkey/libgjs leakage):

- **Lifecycle**: `gjs_v8_context_new`, `gjs_v8_context_new_with_options`, `gjs_v8_context_destroy`, `gjs_v8_free_str`
- **Execution & Modules**: `gjs_v8_context_eval`, `gjs_v8_context_eval_file`, `gjs_v8_context_eval_module_file`, `gjs_v8_context_register_module`, `gjs_v8_context_eval_module`
- **Globals & Arguments**: `gjs_v8_context_set_argv`, `gjs_v8_context_define_string_array`
- **Profiling (`.syscap` / `.json`)**: `gjs_v8_context_profiler_start`, `gjs_v8_context_profiler_stop_to_file`
- **Diagnostics & GC**: `gjs_v8_context_engine_version`, `gjs_v8_context_get_stack_trace`, `gjs_v8_context_memory_report`, `gjs_v8_context_diagnostics`, `gjs_v8_context_gc`

---

## 5. Verification Results

All checks verified with 0 warnings and 0 failures across both `GJS_ENGINE=v8` and `GJS_ENGINE=spidermonkey`:

- **Header strictness**: `gcc -std=c11 -Wall -Wextra -Werror -Wpedantic` and `g++ -std=c++17 -Wall -Wextra -Werror` on `engine/include/gjs_v8_embed.h` — **PASS**
- **Rust embedder**: `RUSTFLAGS="-D warnings" cargo build --release -p gjs-embedder` and `cargo test -p gjs-embedder` (3/3 pure unit tests) — **PASS**
- **Compat & drop-in SONAME builds**: `bash adapters/gjs_compat_shim/build_shim.sh` (`SONAME=libgjs_v8_compat.so`) and `bash adapters/gjs_compat_shim/build_shim.sh --soname-dropin` (`SONAME=libgjs.so.0`) compiled with `-Wall -Wextra -Werror` — **PASS**
- **C embedder test (`tests/embedder/test_c_embedder.c`)**: inline eval, exception reporting, `define_string_array`, `register_module` + `eval_module`, `eval_module_file`, `.syscap` (`0xFDCA975E`) profiling, stack trace, memory report, GC, diagnostics on V8 & SpiderMonkey — **PASS** (`ldd`: zero `libgjs.so.0`)
- **Drop-in host test (`tests/embedder/test_gjs_dropin_host.c`)**: compiles with `glib-2.0 gobject-2.0` only (`validate_ubuntu_gnome.py` compatible) and passes on V8 & SpiderMonkey — **PASS** (`ldd`: zero `libgjs.so.0`)
- **Full ABI parity test (`tests/embedder/test_gjs_full_abi.c`)**: exercises all 38 public `<gjs/gjs.h>` symbols (including all 7 `GjsContext` properties, `register_module`/`eval_module`, `define_string_array`, `run_in_realm`, `gjs_profiler_set_filename` & `gjs_profiler_set_fd` `.syscap` `0xFDCA975E` verification, `gjs_coverage_new`/`write_statistics` `coverage.lcov` verification, `gjs_dumpstack`, `gjs_memory_report`) against both `libgjs_v8_compat.so` (zero `libgjs.so.0`) and `dropin/libgjs.so.0` (`-lgjs`) on V8 & SpiderMonkey — **PASS**
- **Real Ubuntu GNOME Shell 49 dynamic loader check**: `LD_LIBRARY_PATH=build/adapters/dropin:... ldd gnome-shell` and `ldd libshell-17.so` resolve `libgjs.so.0` directly to `build/adapters/dropin/libgjs.so.0` -> `libgjs_v8_embed.so` with 7/7 GNOME Shell symbols satisfied and zero system `libgjs.so.0` / `libmozjs-140` linkage — **PASS**
