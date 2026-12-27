/*
 * GJS-V8 C++17 RAII convenience wrapper over gjs_engine_abi.h.
 * Contains zero V8 or SpiderMonkey types.
 */
#ifndef GJS_ENGINE_CPP_HPP
#define GJS_ENGINE_CPP_HPP

#include "gjs_engine_abi.h"

#include <string>
#include <utility>
#include <vector>

namespace gjs_engine {

struct Exception {
    std::string message;
    std::string stack;
    std::string filename;
    uint32_t line = 0;
    uint32_t column = 0;
};

class OwnedValue {
  public:
    OwnedValue() = default;
    OwnedValue(const GjsEngineVTable* vt, GjsEngineContext* ctx, GjsValueHandle h)
        : vt_(vt), ctx_(ctx), handle_(h) {}

    ~OwnedValue() { reset(); }

    OwnedValue(const OwnedValue& other)
        : vt_(other.vt_), ctx_(other.ctx_), handle_(other.handle_) {
        if (vt_ && ctx_ && handle_ != GJS_VALUE_HANDLE_INVALID) {
            vt_->value_retain(ctx_, handle_);
        }
    }

    OwnedValue& operator=(const OwnedValue& other) {
        if (this != &other) {
            reset();
            vt_ = other.vt_;
            ctx_ = other.ctx_;
            handle_ = other.handle_;
            if (vt_ && ctx_ && handle_ != GJS_VALUE_HANDLE_INVALID) {
                vt_->value_retain(ctx_, handle_);
            }
        }
        return *this;
    }

    OwnedValue(OwnedValue&& other) noexcept
        : vt_(other.vt_), ctx_(other.ctx_), handle_(other.handle_) {
        other.vt_ = nullptr;
        other.ctx_ = nullptr;
        other.handle_ = GJS_VALUE_HANDLE_INVALID;
    }

    OwnedValue& operator=(OwnedValue&& other) noexcept {
        if (this != &other) {
            reset();
            vt_ = other.vt_;
            ctx_ = other.ctx_;
            handle_ = other.handle_;
            other.vt_ = nullptr;
            other.ctx_ = nullptr;
            other.handle_ = GJS_VALUE_HANDLE_INVALID;
        }
        return *this;
    }

    void reset() {
        if (vt_ && ctx_ && handle_ != GJS_VALUE_HANDLE_INVALID) {
            vt_->value_release(ctx_, handle_);
        }
        handle_ = GJS_VALUE_HANDLE_INVALID;
    }

    GjsValueHandle release() {
        GjsValueHandle h = handle_;
        handle_ = GJS_VALUE_HANDLE_INVALID;
        return h;
    }

    GjsValueHandle raw() const { return handle_; }
    explicit operator bool() const { return handle_ != GJS_VALUE_HANDLE_INVALID; }

    GjsValueKind kind() const {
        if (!vt_ || !ctx_ || handle_ == GJS_VALUE_HANDLE_INVALID) {
            return GJS_VAL_INVALID;
        }
        return vt_->value_typeof(ctx_, handle_);
    }

  private:
    const GjsEngineVTable* vt_ = nullptr;
    GjsEngineContext* ctx_ = nullptr;
    GjsValueHandle handle_ = GJS_VALUE_HANDLE_INVALID;
};

inline std::string take_owned_string(const GjsEngineVTable* vt, GjsOwnedString s) {
    std::string out;
    if (s.data) {
        out.assign(s.data, s.len);
        vt->free_string(s);
    }
    return out;
}

inline std::vector<uint8_t> take_owned_bytes(const GjsEngineVTable* vt, GjsOwnedBytes b) {
    std::vector<uint8_t> out;
    if (b.data && b.len > 0) {
        out.assign(b.data, b.data + b.len);
    }
    if (b.data) {
        vt->free_bytes(b);
    }
    return out;
}

inline Exception take_exception(const GjsEngineVTable* vt, GjsEngineContext* ctx) {
    Exception ex;
    GjsExceptionInfo info{};
    if (vt->take_exception(ctx, &info) == GJS_OK) {
        ex.message = take_owned_string(vt, info.message);
        ex.stack = take_owned_string(vt, info.stack);
        ex.filename = take_owned_string(vt, info.filename);
        ex.line = info.line;
        ex.column = info.column;
    }
    return ex;
}

inline GjsStatus cdp_dispatch(const GjsEngineVTable* vt,
                              GjsEngineContext* ctx,
                              const std::string& request_json,
                              std::string* out_response_json) {
    GjsOwnedString raw{};
    GjsStatus st = vt->inspector_cdp_dispatch(
        ctx, request_json.data(), request_json.size(), &raw);
    if (st == GJS_OK && out_response_json) {
        *out_response_json = take_owned_string(vt, raw);
    } else if (raw.data) {
        vt->free_string(raw);
    }
    return st;
}

class Runtime {
  public:
    Runtime(const GjsEngineVTable* vt, const GjsRuntimeConfig& cfg) : vt_(vt) {
        vt_->runtime_create(&cfg, &rt_);
    }
    ~Runtime() {
        if (vt_ && rt_) {
            vt_->runtime_destroy(rt_);
        }
    }
    Runtime(const Runtime&) = delete;
    Runtime& operator=(const Runtime&) = delete;

    GjsEngineRuntime* raw() const { return rt_; }
    const GjsEngineVTable* vtable() const { return vt_; }

  private:
    const GjsEngineVTable* vt_ = nullptr;
    GjsEngineRuntime* rt_ = nullptr;
};

class Context {
  public:
    Context(const Runtime& rt) : vt_(rt.vtable()) {
        vt_->context_create(rt.raw(), &ctx_);
    }
    ~Context() {
        if (vt_ && ctx_) {
            vt_->context_destroy(ctx_);
        }
    }
    Context(const Context&) = delete;
    Context& operator=(const Context&) = delete;

    GjsEngineContext* raw() const { return ctx_; }
    const GjsEngineVTable* vtable() const { return vt_; }

  private:
    const GjsEngineVTable* vt_ = nullptr;
    GjsEngineContext* ctx_ = nullptr;
};

}  // namespace gjs_engine

#endif  // GJS_ENGINE_CPP_HPP
