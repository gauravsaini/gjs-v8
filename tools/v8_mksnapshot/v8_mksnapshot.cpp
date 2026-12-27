/*
 * gjs_v8_mksnapshot: Optional V8 startup snapshot generator for GJS-V8.
 *
 * Pre-initializes pure-JS runtime utilities and standard ES intrinsics into a
 * version-tagged binary container (gjs_v8_snapshot.bin) validated against
 * v8::V8::GetVersion() and V8 ABI flags at load time.
 */

#include "v8_snapshot_format.hpp"

#include <libplatform/libplatform.h>
#include <v8.h>
#include <v8-snapshot.h>

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iostream>
#include <memory>
#include <string>
#include <vector>

namespace {

constexpr const char* kBootstrapJs = R"JS(
(() => {
    'use strict';

    // Pure-JS UTF-8 encoder/decoder helpers (no native host dependencies).
    function utf8Encode(str) {
        const s = String(str);
        const bytes = [];
        for (let i = 0; i < s.length; ++i) {
            let cp = s.charCodeAt(i);
            if (cp >= 0xD800 && cp <= 0xDBFF && i + 1 < s.length) {
                const lo = s.charCodeAt(i + 1);
                if (lo >= 0xDC00 && lo <= 0xDFFF) {
                    cp = 0x10000 + (((cp - 0xD800) << 10) | (lo - 0xDC00));
                    ++i;
                }
            }
            if (cp < 0x80) {
                bytes.push(cp);
            } else if (cp < 0x800) {
                bytes.push(0xC0 | (cp >> 6), 0x80 | (cp & 0x3F));
            } else if (cp < 0x10000) {
                bytes.push(
                    0xE0 | (cp >> 12),
                    0x80 | ((cp >> 6) & 0x3F),
                    0x80 | (cp & 0x3F)
                );
            } else {
                bytes.push(
                    0xF0 | (cp >> 18),
                    0x80 | ((cp >> 12) & 0x3F),
                    0x80 | ((cp >> 6) & 0x3F),
                    0x80 | (cp & 0x3F)
                );
            }
        }
        return new Uint8Array(bytes);
    }

    function utf8Decode(input) {
        const bytes = input instanceof Uint8Array
            ? input
            : new Uint8Array(input.buffer || input, input.byteOffset || 0, input.byteLength || input.length || 0);
        let out = '';
        let i = 0;
        const n = bytes.length;
        while (i < n) {
            const c = bytes[i++];
            if (c < 0x80) {
                out += String.fromCharCode(c);
            } else if ((c & 0xE0) === 0xC0 && i < n) {
                const cp = ((c & 0x1F) << 6) | (bytes[i++] & 0x3F);
                out += String.fromCharCode(cp);
            } else if ((c & 0xF0) === 0xE0 && i + 1 < n) {
                const cp = ((c & 0x0F) << 12) | ((bytes[i++] & 0x3F) << 6) | (bytes[i++] & 0x3F);
                out += String.fromCharCode(cp);
            } else if ((c & 0xF8) === 0xF0 && i + 2 < n) {
                let cp = ((c & 0x07) << 18) |
                         ((bytes[i++] & 0x3F) << 12) |
                         ((bytes[i++] & 0x3F) << 6) |
                         (bytes[i++] & 0x3F);
                cp -= 0x10000;
                out += String.fromCharCode(0xD800 + (cp >> 10), 0xDC00 + (cp & 0x3FF));
            } else {
                out += '\uFFFD';
            }
        }
        return out;
    }

    const kPropSepRe = /[-_]([a-zA-Z0-9])/g;
    function toCamelCase(name) {
        return String(name).replace(kPropSepRe, (_, ch) => ch.toUpperCase());
    }

    const kCamelRe = /([a-z0-9])([A-Z])/g;
    function toKebabCase(name) {
        return String(name).replace(/_/g, '-').replace(kCamelRe, '$1-$2').toLowerCase();
    }

    const kRegExpEscapeRe = /[.*+?^${}()|[\]\\]/g;
    function escapeRegExp(str) {
        return String(str).replace(kRegExpEscapeRe, '\\$&');
    }

    function createSignalRegistry() {
        let nextId = 1;
        const handlers = new Map();
        return {
            connect(name, callback) {
                if (typeof callback !== 'function') {
                    throw new TypeError('Signal callback must be a function');
                }
                const id = nextId++;
                let list = handlers.get(name);
                if (!list) {
                    list = [];
                    handlers.set(name, list);
                }
                list.push({ id, callback });
                return id;
            },
            disconnect(id) {
                for (const [name, list] of handlers) {
                    const idx = list.findIndex((e) => e.id === id);
                    if (idx >= 0) {
                        list.splice(idx, 1);
                        if (list.length === 0) handlers.delete(name);
                        return true;
                    }
                }
                return false;
            },
            emit(name, ...args) {
                const list = handlers.get(name);
                if (!list || list.length === 0) return;
                const copy = list.slice();
                for (let i = 0; i < copy.length; ++i) {
                    copy[i].callback(...args);
                }
            },
        };
    }

    // Warm common ES built-ins into the snapshot heap.
    const _warmMap = new Map([['init', 1]]);
    const _warmSet = new Set([1, 2]);
    const _warmJson = JSON.parse(JSON.stringify({ ok: true, n: _warmMap.size + _warmSet.size }));
    if (!_warmJson.ok) {
        throw new Error('Snapshot warmup self-check failed');
    }

    const preinit = Object.freeze({
        utf8Encode,
        utf8Decode,
        toCamelCase,
        toKebabCase,
        escapeRegExp,
        createSignalRegistry,
    });

    const meta = Object.freeze({
        formatVersion: 1,
        preinitialized: true,
    });

    // Install as non-enumerable properties so global enumeration (Object.keys(globalThis))
    // stays 100% identical to upstream GJS / stock V8.
    Object.defineProperty(globalThis, '__gjsV8Snapshot', {
        value: meta,
        enumerable: false,
        writable: false,
        configurable: false,
    });
    Object.defineProperty(globalThis, '__gjsV8Preinit', {
        value: preinit,
        enumerable: false,
        writable: false,
        configurable: false,
    });
})();
)JS";

v8::ScriptOrigin make_bootstrap_origin(v8::Isolate* iso, v8::Local<v8::Value> name) {
#if V8_MAJOR_VERSION >= 12
    (void)iso;
    return v8::ScriptOrigin(name);
#else
    return v8::ScriptOrigin(iso, name);
#endif
}

}  // namespace

int main(int argc, char** argv) {
    if (argc != 2 || !argv[1] || argv[1][0] == '\0') {
        std::cerr << "Usage: " << (argc > 0 ? argv[0] : "gjs_v8_mksnapshot")
                  << " <output-snapshot.bin>" << std::endl;
        return 2;
    }

    const std::string output_path(argv[1]);
    const std::string tmp_path = output_path + ".tmp";

    std::unique_ptr<v8::Platform> platform = v8::platform::NewDefaultPlatform();
    v8::V8::InitializePlatform(platform.get());
    if (!v8::V8::Initialize()) {
        std::cerr << "gjs_v8_mksnapshot: v8::V8::Initialize() failed" << std::endl;
        v8::V8::DisposePlatform();
        return 1;
    }

    v8::StartupData blob{nullptr, 0};
    {
#if V8_MAJOR_VERSION >= 12
        std::unique_ptr<v8::ArrayBuffer::Allocator> allocator(
            v8::ArrayBuffer::Allocator::NewDefaultAllocator());
        v8::Isolate::CreateParams create_params;
        create_params.array_buffer_allocator = allocator.get();
        create_params.external_references = gjs_v8_snapshot::kExternalReferences;
        v8::SnapshotCreator creator(create_params);
#else
        v8::SnapshotCreator creator(gjs_v8_snapshot::kExternalReferences);
#endif
        v8::Isolate* isolate = creator.GetIsolate();
        {
            v8::HandleScope handle_scope(isolate);
            v8::Local<v8::Context> context = v8::Context::New(isolate);
            {
                v8::Context::Scope context_scope(context);
                v8::TryCatch tc(isolate);

                v8::Local<v8::String> source =
                    v8::String::NewFromUtf8(isolate, kBootstrapJs, v8::NewStringType::kNormal,
                                            static_cast<int>(std::strlen(kBootstrapJs)))
                        .ToLocalChecked();
                v8::Local<v8::String> name =
                    v8::String::NewFromUtf8(isolate, "<gjs-v8-snapshot-bootstrap>",
                                            v8::NewStringType::kNormal)
                        .ToLocalChecked();
                v8::ScriptOrigin origin = make_bootstrap_origin(isolate, name);

                v8::Local<v8::Script> script;
                if (!v8::Script::Compile(context, source, &origin).ToLocal(&script) ||
                    script->Run(context).IsEmpty()) {
                    v8::String::Utf8Value err(isolate, tc.Exception());
                    std::cerr << "gjs_v8_mksnapshot: bootstrap script failed: "
                              << (*err ? *err : "<unknown>") << std::endl;
                    return 1;
                }
            }
            creator.SetDefaultContext(context);
        }

        blob = creator.CreateBlob(v8::SnapshotCreator::FunctionCodeHandling::kKeep);
    }

    if (!blob.data || blob.raw_size <= 0) {
        std::cerr << "gjs_v8_mksnapshot: SnapshotCreator::CreateBlob() returned empty blob"
                  << std::endl;
        v8::V8::Dispose();
        v8::V8::DisposePlatform();
        return 1;
    }

    const char* v8_version = v8::V8::GetVersion();
    const uint32_t abi_flags = gjs_v8_snapshot::current_abi_flags();
    std::vector<uint8_t> container = gjs_v8_snapshot::encode_container(
        v8_version ? v8_version : "",
        abi_flags,
        blob.data,
        static_cast<size_t>(blob.raw_size));

    delete[] blob.data;
    blob.data = nullptr;
    blob.raw_size = 0;

    {
        std::ofstream ofs(tmp_path, std::ios::binary | std::ios::trunc);
        if (!ofs) {
            std::cerr << "gjs_v8_mksnapshot: failed to open " << tmp_path << " for writing"
                      << std::endl;
            v8::V8::Dispose();
            v8::V8::DisposePlatform();
            return 1;
        }
        ofs.write(reinterpret_cast<const char*>(container.data()),
                  static_cast<std::streamsize>(container.size()));
        ofs.flush();
        if (!ofs) {
            std::cerr << "gjs_v8_mksnapshot: failed to write " << tmp_path << std::endl;
            std::remove(tmp_path.c_str());
            v8::V8::Dispose();
            v8::V8::DisposePlatform();
            return 1;
        }
    }

    if (std::rename(tmp_path.c_str(), output_path.c_str()) != 0) {
        std::cerr << "gjs_v8_mksnapshot: failed to move " << tmp_path << " -> " << output_path
                  << std::endl;
        std::remove(tmp_path.c_str());
        v8::V8::Dispose();
        v8::V8::DisposePlatform();
        return 1;
    }

    std::cout << "gjs_v8_mksnapshot: wrote " << output_path << " (" << container.size()
              << " bytes, V8 " << (v8_version ? v8_version : "unknown")
              << ", abi_flags=0x" << std::hex << abi_flags << std::dec << ")" << std::endl;

    v8::V8::Dispose();
    v8::V8::DisposePlatform();
    return 0;
}
