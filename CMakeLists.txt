cmake_minimum_required(VERSION 3.20)
project(gjs_v8_adapters VERSION 0.5.0 LANGUAGES C CXX)

set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

# Independent opt-in engine toggles (distros/users can build zero-V8 SpiderMonkey-only cleanly)
option(GJS_BUILD_V8 "Build the Google V8 C++ adapter" ON)
option(GJS_BUILD_SPIDERMONKEY "Build the Mozilla SpiderMonkey 140 C++ adapter" ON)
option(GJS_BUILD_GJS_LEGACY "Build the retained libgjs 1.86 C++ adapter" ON)
option(GJS_V8_BUILD_SNAPSHOT "Build gjs_v8_mksnapshot and generate gjs_v8_snapshot.bin" ON)
option(GJS_BUILD_ABI_TESTS "Build C++ ABI conformance test runner" ON)

# Backward-compatible aliases for legacy option names if explicitly disabled by callers
if(DEFINED GJS_BUILD_V8_ADAPTER AND NOT GJS_BUILD_V8_ADAPTER)
    set(GJS_BUILD_V8 OFF)
endif()
if(DEFINED GJS_BUILD_SPIDERMONKEY_ADAPTER AND NOT GJS_BUILD_SPIDERMONKEY_ADAPTER)
    set(GJS_BUILD_SPIDERMONKEY OFF)
endif()
if(DEFINED GJS_BUILD_GJS_LEGACY_ADAPTER AND NOT GJS_BUILD_GJS_LEGACY_ADAPTER)
    set(GJS_BUILD_GJS_LEGACY OFF)
endif()

# FOSS Multi-Provider V8 configuration
set(GJS_V8_PROVIDER "auto" CACHE STRING
    "V8 provider backend: auto | system-libnode | system-v8 | custom")
set_property(CACHE GJS_V8_PROVIDER PROPERTY STRINGS
    auto system-libnode system-v8 custom)
set(GJS_V8_INCLUDE_DIR "" CACHE PATH
    "Custom V8 include directory containing v8.h and v8-version.h (for GJS_V8_PROVIDER=custom)")
set(GJS_V8_LIB "" CACHE STRING
    "Custom V8 library path(s) or linker flags, semicolon-separated (for GJS_V8_PROVIDER=custom)")

set(GJS_ADAPTER_OUT_DIR "${CMAKE_BINARY_DIR}/adapters")
set(GJS_TEST_OUT_DIR "${CMAKE_BINARY_DIR}/tests")
set(GJS_TOOLS_OUT_DIR "${CMAKE_BINARY_DIR}/tools")

set(GJS_ENGINE_INCLUDE_DIR "${CMAKE_SOURCE_DIR}/engine/include")
set(GJS_SYSROOT "${CMAKE_SOURCE_DIR}/third_party/sysroot")

find_package(Threads REQUIRED)

# ---------------------------------------------------------------------------
# Google V8 Provider Resolution & Compile/Link ABI Auto-Probe
# ---------------------------------------------------------------------------
function(gjs_try_resolve_system_v8 out_found out_inc out_libs)
    set(_found FALSE)
    set(_inc "")
    set(_libs "")

    find_package(PkgConfig QUIET)
    if(PkgConfig_FOUND)
        pkg_check_modules(_PC_V8 QUIET v8)
    endif()

    find_path(_SYS_V8_INC
        NAMES v8-fast-api-calls.h
        HINTS ${_PC_V8_INCLUDE_DIRS}
        PATHS /usr/include/v8 /usr/local/include/v8 /usr/include /usr/local/include
        NO_DEFAULT_PATH
    )
    if(_SYS_V8_INC
       AND EXISTS "${_SYS_V8_INC}/v8.h"
       AND EXISTS "${_SYS_V8_INC}/v8-version.h"
       AND EXISTS "${_SYS_V8_INC}/v8-inspector.h"
       AND EXISTS "${_SYS_V8_INC}/v8-snapshot.h"
       AND EXISTS "${_SYS_V8_INC}/libplatform/libplatform.h")
        find_library(_SYS_V8_MAIN NAMES v8 v8_monolith HINTS ${_PC_V8_LIBRARY_DIRS})
        if(_SYS_V8_MAIN)
            set(_inc "${_SYS_V8_INC}")
            list(APPEND _libs "${_SYS_V8_MAIN}")
            find_library(_SYS_V8_PLATFORM NAMES v8_libplatform HINTS ${_PC_V8_LIBRARY_DIRS})
            if(_SYS_V8_PLATFORM)
                list(APPEND _libs "${_SYS_V8_PLATFORM}")
            endif()
            find_library(_SYS_V8_BASE NAMES v8_libbase HINTS ${_PC_V8_LIBRARY_DIRS})
            if(_SYS_V8_BASE)
                list(APPEND _libs "${_SYS_V8_BASE}")
            endif()
            set(_found TRUE)
        endif()
    endif()

    set(${out_found} "${_found}" PARENT_SCOPE)
    set(${out_inc} "${_inc}" PARENT_SCOPE)
    set(${out_libs} "${_libs}" PARENT_SCOPE)
endfunction()

function(gjs_try_resolve_system_libnode out_found out_inc out_libs)
    set(_found FALSE)
    set(_inc "")
    set(_libs "")

    find_path(_NODE_V8_INC
        NAMES v8-fast-api-calls.h
        PATHS
            /usr/include/nodejs/deps/v8/include
            /usr/local/include/nodejs/deps/v8/include
        NO_DEFAULT_PATH
    )
    find_library(_NODE_LIB NAMES node)
    if(_NODE_V8_INC
       AND EXISTS "${_NODE_V8_INC}/v8.h"
       AND EXISTS "${_NODE_V8_INC}/v8-version.h"
       AND EXISTS "${_NODE_V8_INC}/v8-inspector.h"
       AND EXISTS "${_NODE_V8_INC}/v8-snapshot.h"
       AND _NODE_LIB)
        set(_found TRUE)
        set(_inc "${_NODE_V8_INC}")
        set(_libs "${_NODE_LIB}")
    endif()

    set(${out_found} "${_found}" PARENT_SCOPE)
    set(${out_inc} "${_inc}" PARENT_SCOPE)
    set(${out_libs} "${_libs}" PARENT_SCOPE)
endfunction()

if(GJS_BUILD_V8 AND EXISTS "${CMAKE_SOURCE_DIR}/adapters/v8/v8_adapter.cpp")
    set(GJS_RESOLVED_V8_PROVIDER "")
    set(GJS_RESOLVED_V8_INCLUDE_DIR "")
    set(GJS_RESOLVED_V8_LIBS "")

    if(GJS_V8_PROVIDER STREQUAL "custom")
        if(NOT GJS_V8_INCLUDE_DIR OR NOT EXISTS "${GJS_V8_INCLUDE_DIR}/v8.h")
            message(FATAL_ERROR
                "GJS_V8_PROVIDER=custom requires -DGJS_V8_INCLUDE_DIR=<path-containing-v8.h>")
        endif()
        if(NOT GJS_V8_LIB)
            message(FATAL_ERROR
                "GJS_V8_PROVIDER=custom requires -DGJS_V8_LIB=<path-to-libv8_monolith.a-or-libs>")
        endif()
        set(GJS_RESOLVED_V8_PROVIDER "custom")
        set(GJS_RESOLVED_V8_INCLUDE_DIR "${GJS_V8_INCLUDE_DIR}")
        set(GJS_RESOLVED_V8_LIBS ${GJS_V8_LIB})
    elseif(GJS_V8_PROVIDER STREQUAL "system-v8")
        gjs_try_resolve_system_v8(_v8_ok _v8_inc _v8_libs)
        if(NOT _v8_ok)
            message(FATAL_ERROR
                "GJS_V8_PROVIDER=system-v8 requested, but standalone system libv8 headers/libraries were not found. "
                "Install libv8-dev, use -DGJS_V8_PROVIDER=system-libnode / custom, or disable V8 with -DGJS_BUILD_V8=OFF.")
        endif()
        set(GJS_RESOLVED_V8_PROVIDER "system-v8")
        set(GJS_RESOLVED_V8_INCLUDE_DIR "${_v8_inc}")
        set(GJS_RESOLVED_V8_LIBS ${_v8_libs})
    elseif(GJS_V8_PROVIDER STREQUAL "system-libnode")
        gjs_try_resolve_system_libnode(_node_ok _node_inc _node_libs)
        if(NOT _node_ok)
            message(FATAL_ERROR
                "GJS_V8_PROVIDER=system-libnode requested, but libnode-dev (/usr/include/nodejs/deps/v8/include + libnode) was not found. "
                "Install libnode-dev or build without V8 via -DGJS_BUILD_V8=OFF.")
        endif()
        set(GJS_RESOLVED_V8_PROVIDER "system-libnode")
        set(GJS_RESOLVED_V8_INCLUDE_DIR "${_node_inc}")
        set(GJS_RESOLVED_V8_LIBS ${_node_libs})
    elseif(GJS_V8_PROVIDER STREQUAL "auto")
        if(GJS_V8_INCLUDE_DIR AND GJS_V8_LIB)
            set(GJS_RESOLVED_V8_PROVIDER "custom")
            set(GJS_RESOLVED_V8_INCLUDE_DIR "${GJS_V8_INCLUDE_DIR}")
            set(GJS_RESOLVED_V8_LIBS ${GJS_V8_LIB})
        else()
            gjs_try_resolve_system_v8(_v8_ok _v8_inc _v8_libs)
            if(_v8_ok)
                set(GJS_RESOLVED_V8_PROVIDER "system-v8")
                set(GJS_RESOLVED_V8_INCLUDE_DIR "${_v8_inc}")
                set(GJS_RESOLVED_V8_LIBS ${_v8_libs})
            else()
                gjs_try_resolve_system_libnode(_node_ok _node_inc _node_libs)
                if(_node_ok)
                    set(GJS_RESOLVED_V8_PROVIDER "system-libnode")
                    set(GJS_RESOLVED_V8_INCLUDE_DIR "${_node_inc}")
                    set(GJS_RESOLVED_V8_LIBS ${_node_libs})
                else()
                    message(FATAL_ERROR
                        "GJS_V8_PROVIDER=auto could not locate system libv8 or system libnode-dev. "
                        "Provide -DGJS_V8_PROVIDER=custom -DGJS_V8_INCLUDE_DIR=... -DGJS_V8_LIB=..., "
                        "install libnode-dev / libv8-dev, or build SpiderMonkey-only via -DGJS_BUILD_V8=OFF.")
                endif()
            endif()
        endif()
    else()
        message(FATAL_ERROR
            "Invalid GJS_V8_PROVIDER='${GJS_V8_PROVIDER}'. Expected: auto, system-libnode, system-v8, or custom.")
    endif()

    # Parse V8 version macros from v8-version.h
    set(GJS_V8_MAJOR_VERSION 0)
    set(GJS_V8_MINOR_VERSION 0)
    if(EXISTS "${GJS_RESOLVED_V8_INCLUDE_DIR}/v8-version.h")
        file(READ "${GJS_RESOLVED_V8_INCLUDE_DIR}/v8-version.h" _v8_ver_hdr)
        if(_v8_ver_hdr MATCHES "#define[ \t]+V8_MAJOR_VERSION[ \t]+([0-9]+)")
            set(GJS_V8_MAJOR_VERSION "${CMAKE_MATCH_1}")
        endif()
        if(_v8_ver_hdr MATCHES "#define[ \t]+V8_MINOR_VERSION[ \t]+([0-9]+)")
            set(GJS_V8_MINOR_VERSION "${CMAKE_MATCH_1}")
        endif()
    endif()

    # V8 13+ headers may require C++20; V8 11/12 compile cleanly under C++17
    set(_v8_cxx_std 17)
    if(GJS_V8_MAJOR_VERSION GREATER_EQUAL 13)
        set(_v8_cxx_std 20)
    endif()

    # Compile/link-time auto-probe for V8_MAJOR_VERSION, V8_COMPRESS_POINTERS, and V8_ENABLE_SANDBOX
    set(_v8_probe_src "${CMAKE_BINARY_DIR}/CMakeFiles/gjs_v8_abi_probe.cpp")
    file(WRITE "${_v8_probe_src}" [=[
#include <libplatform/libplatform.h>
#include <v8.h>
#if defined(__has_include)
#if __has_include(<v8-fast-api-calls.h>)
#include <v8-fast-api-calls.h>
#endif
#if __has_include(<v8-inspector.h>)
#include <v8-inspector.h>
#endif
#endif
#include <v8-profiler.h>
#include <v8-snapshot.h>
#include <cstdio>

int main() {
    auto platform = v8::platform::NewDefaultPlatform();
    v8::V8::InitializePlatform(platform.get());
    if (!v8::V8::Initialize()) {
        return 1;
    }
    const int compress =
#ifdef V8_COMPRESS_POINTERS
        1;
#else
        0;
#endif
    const int sandbox =
#ifdef V8_ENABLE_SANDBOX
        1;
#else
        0;
#endif
    std::printf("V8_MAJOR=%d;V8_MINOR=%d;COMPRESS=%d;SANDBOX=%d;VERSION=%s\n",
                V8_MAJOR_VERSION, V8_MINOR_VERSION, compress, sandbox, v8::V8::GetVersion());
    v8::V8::Dispose();
    v8::V8::DisposePlatform();
    return 0;
}
]=])

    set(GJS_V8_ABI_DEFINES "")
    set(GJS_V8_DETECTED_COMPRESS_POINTERS OFF)
    set(GJS_V8_DETECTED_ENABLE_SANDBOX OFF)
    set(_v8_probe_matched FALSE)

    set(_v8_rpath_dirs "")
    foreach(_v8_lib_item IN LISTS GJS_RESOLVED_V8_LIBS)
        if(IS_ABSOLUTE "${_v8_lib_item}" AND EXISTS "${_v8_lib_item}")
            get_filename_component(_v8_lib_dir "${_v8_lib_item}" DIRECTORY)
            if(_v8_lib_dir)
                list(APPEND _v8_rpath_dirs "${_v8_lib_dir}")
            endif()
        endif()
    endforeach()
    list(REMOVE_DUPLICATES _v8_rpath_dirs)

    set(_saved_cxx_std "${CMAKE_CXX_STANDARD}")
    set(CMAKE_CXX_STANDARD ${_v8_cxx_std})
    if(NOT CMAKE_CROSSCOMPILING)
        # Try candidate ABI macro profiles against V8::Initialize()'s built-in ABI checker
        set(_probe_profiles "default" "compress_sandbox" "compress_only")
        foreach(_profile IN LISTS _probe_profiles)
            set(_cand_defs "")
            if(_profile STREQUAL "compress_sandbox")
                set(_cand_defs -DV8_COMPRESS_POINTERS -DV8_31BIT_SMIS_ON_64BIT_ARCH -DV8_ENABLE_SANDBOX)
            elseif(_profile STREQUAL "compress_only")
                set(_cand_defs -DV8_COMPRESS_POINTERS -DV8_31BIT_SMIS_ON_64BIT_ARCH)
            endif()

            set(_probe_cmake_flags
                "-DINCLUDE_DIRECTORIES=${GJS_RESOLVED_V8_INCLUDE_DIR}"
            )
            if(_v8_rpath_dirs)
                string(JOIN ";" _v8_rpath_str ${_v8_rpath_dirs})
                list(APPEND _probe_cmake_flags "-DCMAKE_BUILD_RPATH=${_v8_rpath_str}")
            endif()

            try_run(_run_res _compile_res
                "${CMAKE_BINARY_DIR}/CMakeFiles/v8_probe_${_profile}"
                "${_v8_probe_src}"
                CMAKE_FLAGS ${_probe_cmake_flags}
                COMPILE_DEFINITIONS ${_cand_defs}
                LINK_LIBRARIES ${GJS_RESOLVED_V8_LIBS} Threads::Threads ${CMAKE_DL_LIBS}
                RUN_OUTPUT_VARIABLE _probe_out
            )
            if(_compile_res AND _run_res EQUAL 0)
                set(_v8_probe_matched TRUE)
                if(_profile STREQUAL "compress_sandbox")
                    set(GJS_V8_ABI_DEFINES V8_COMPRESS_POINTERS V8_31BIT_SMIS_ON_64BIT_ARCH V8_ENABLE_SANDBOX)
                elseif(_profile STREQUAL "compress_only")
                    set(GJS_V8_ABI_DEFINES V8_COMPRESS_POINTERS V8_31BIT_SMIS_ON_64BIT_ARCH)
                endif()
                if(_probe_out MATCHES "V8_MAJOR=([0-9]+)")
                    set(GJS_V8_MAJOR_VERSION "${CMAKE_MATCH_1}")
                endif()
                if(_probe_out MATCHES "V8_MINOR=([0-9]+)")
                    set(GJS_V8_MINOR_VERSION "${CMAKE_MATCH_1}")
                endif()
                if(_probe_out MATCHES "COMPRESS=1")
                    set(GJS_V8_DETECTED_COMPRESS_POINTERS ON)
                endif()
                if(_probe_out MATCHES "SANDBOX=1")
                    set(GJS_V8_DETECTED_ENABLE_SANDBOX ON)
                endif()
                break()
            endif()
        endforeach()
    else()
        # Cross-compiling fallback: verify compile+link and inspect header-defined macros
        try_compile(_compile_res
            "${CMAKE_BINARY_DIR}/CMakeFiles/v8_probe_cross"
            "${_v8_probe_src}"
            CMAKE_FLAGS
                "-DINCLUDE_DIRECTORIES=${GJS_RESOLVED_V8_INCLUDE_DIR}"
            LINK_LIBRARIES ${GJS_RESOLVED_V8_LIBS} Threads::Threads ${CMAKE_DL_LIBS}
        )
        if(_compile_res)
            set(_v8_probe_matched TRUE)
        endif()
    endif()
    set(CMAKE_CXX_STANDARD "${_saved_cxx_std}")

    if(NOT _v8_probe_matched)
        message(FATAL_ERROR
            "V8 ABI auto-probe failed to compile/link/initialize against provider '${GJS_RESOLVED_V8_PROVIDER}' "
            "(include='${GJS_RESOLVED_V8_INCLUDE_DIR}', libs='${GJS_RESOLVED_V8_LIBS}').")
    endif()

    message(STATUS
        "GJS-V8 V8 provider: ${GJS_RESOLVED_V8_PROVIDER} "
        "(V8 ${GJS_V8_MAJOR_VERSION}.${GJS_V8_MINOR_VERSION}, "
        "V8_COMPRESS_POINTERS=${GJS_V8_DETECTED_COMPRESS_POINTERS}, "
        "V8_ENABLE_SANDBOX=${GJS_V8_DETECTED_ENABLE_SANDBOX}, "
        "include=${GJS_RESOLVED_V8_INCLUDE_DIR})")

    add_library(gjs_adapter_v8 SHARED adapters/v8/v8_adapter.cpp)
    target_include_directories(gjs_adapter_v8 PRIVATE
        "${GJS_ENGINE_INCLUDE_DIR}"
        "${CMAKE_SOURCE_DIR}/adapters/v8"
        "${GJS_RESOLVED_V8_INCLUDE_DIR}"
    )
    target_compile_definitions(gjs_adapter_v8 PRIVATE ${GJS_V8_ABI_DEFINES})
    target_compile_options(gjs_adapter_v8 PRIVATE
        -fvisibility=hidden
        -Wall -Wextra -Wno-unused-parameter
    )
    target_link_libraries(gjs_adapter_v8 PRIVATE
        ${GJS_RESOLVED_V8_LIBS}
        Threads::Threads
        ${CMAKE_DL_LIBS}
    )
    set_target_properties(gjs_adapter_v8 PROPERTIES
        CXX_STANDARD ${_v8_cxx_std}
        CXX_STANDARD_REQUIRED ON
        LIBRARY_OUTPUT_DIRECTORY "${GJS_ADAPTER_OUT_DIR}"
        OUTPUT_NAME "gjs_adapter_v8"
    )
    if(_v8_rpath_dirs)
        set_target_properties(gjs_adapter_v8 PROPERTIES
            BUILD_RPATH "${_v8_rpath_dirs}"
            INSTALL_RPATH "${_v8_rpath_dirs}"
        )
    endif()

    if(GJS_V8_BUILD_SNAPSHOT AND EXISTS "${CMAKE_SOURCE_DIR}/tools/v8_mksnapshot/v8_mksnapshot.cpp")
        add_executable(gjs_v8_mksnapshot tools/v8_mksnapshot/v8_mksnapshot.cpp)
        target_include_directories(gjs_v8_mksnapshot PRIVATE
            "${CMAKE_SOURCE_DIR}/adapters/v8"
            "${GJS_RESOLVED_V8_INCLUDE_DIR}"
        )
        target_compile_definitions(gjs_v8_mksnapshot PRIVATE ${GJS_V8_ABI_DEFINES})
        target_compile_options(gjs_v8_mksnapshot PRIVATE
            -Wall -Wextra -Wno-unused-parameter
        )
        target_link_libraries(gjs_v8_mksnapshot PRIVATE
            ${GJS_RESOLVED_V8_LIBS}
            Threads::Threads
            ${CMAKE_DL_LIBS}
        )
        set_target_properties(gjs_v8_mksnapshot PROPERTIES
            CXX_STANDARD ${_v8_cxx_std}
            CXX_STANDARD_REQUIRED ON
            RUNTIME_OUTPUT_DIRECTORY "${GJS_TOOLS_OUT_DIR}"
        )
        if(_v8_rpath_dirs)
            set_target_properties(gjs_v8_mksnapshot PROPERTIES
                BUILD_RPATH "${_v8_rpath_dirs}"
            )
        endif()

        if(NOT CMAKE_CROSSCOMPILING)
            set(GJS_V8_SNAPSHOT_BIN "${GJS_ADAPTER_OUT_DIR}/gjs_v8_snapshot.bin")
            add_custom_command(
                OUTPUT "${GJS_V8_SNAPSHOT_BIN}"
                COMMAND "${CMAKE_COMMAND}" -E make_directory "${GJS_ADAPTER_OUT_DIR}"
                COMMAND "$<TARGET_FILE:gjs_v8_mksnapshot>" "${GJS_V8_SNAPSHOT_BIN}"
                DEPENDS gjs_v8_mksnapshot
                COMMENT "Generating V8 startup snapshot ${GJS_V8_SNAPSHOT_BIN}"
                VERBATIM
            )
            add_custom_target(gjs_v8_snapshot ALL DEPENDS "${GJS_V8_SNAPSHOT_BIN}")
        endif()
    endif()
else()
    message(STATUS "GJS-V8 V8 adapter: DISABLED (-DGJS_BUILD_V8=OFF)")
endif()

# ---------------------------------------------------------------------------
# Mozilla SpiderMonkey 140 Adapter
# ---------------------------------------------------------------------------
if(GJS_BUILD_SPIDERMONKEY AND EXISTS "${CMAKE_SOURCE_DIR}/adapters/spidermonkey/sm_adapter.cpp")
    set(_sm_inc_dir "")
    if(EXISTS "${GJS_SYSROOT}/usr/include/x86_64-linux-gnu/mozjs-140/jsapi.h")
        set(_sm_inc_dir "${GJS_SYSROOT}/usr/include/x86_64-linux-gnu/mozjs-140")
    elseif(EXISTS "/usr/include/mozjs-140/jsapi.h")
        set(_sm_inc_dir "/usr/include/mozjs-140")
    elseif(EXISTS "/usr/include/x86_64-linux-gnu/mozjs-140/jsapi.h")
        set(_sm_inc_dir "/usr/include/x86_64-linux-gnu/mozjs-140")
    else()
        find_package(PkgConfig QUIET)
        if(PkgConfig_FOUND)
            pkg_check_modules(_PC_MOZJS QUIET mozjs-140)
            if(_PC_MOZJS_FOUND)
                list(GET _PC_MOZJS_INCLUDE_DIRS 0 _sm_inc_dir)
            endif()
        endif()
    endif()

    find_library(_sm_lib NAMES mozjs-140
        PATHS /usr/lib/x86_64-linux-gnu /usr/lib
    )
    if(NOT _sm_lib AND EXISTS "/usr/lib/x86_64-linux-gnu/libmozjs-140.so.0")
        set(_sm_lib "/usr/lib/x86_64-linux-gnu/libmozjs-140.so.0")
    endif()

    if(NOT _sm_inc_dir OR NOT _sm_lib)
        message(FATAL_ERROR
            "GJS_BUILD_SPIDERMONKEY=ON but mozjs-140 headers or libmozjs-140 were not found.")
    endif()

    add_library(gjs_adapter_spidermonkey SHARED adapters/spidermonkey/sm_adapter.cpp)
    target_include_directories(gjs_adapter_spidermonkey PRIVATE
        "${GJS_ENGINE_INCLUDE_DIR}"
    )
    target_compile_options(gjs_adapter_spidermonkey PRIVATE
        -fvisibility=hidden
        -isystem "${_sm_inc_dir}"
        -Wall -Wextra -Wno-unused-parameter -Wno-invalid-offsetof
    )
    target_link_libraries(gjs_adapter_spidermonkey PRIVATE "${_sm_lib}")
    set_target_properties(gjs_adapter_spidermonkey PROPERTIES
        LIBRARY_OUTPUT_DIRECTORY "${GJS_ADAPTER_OUT_DIR}"
        OUTPUT_NAME "gjs_adapter_spidermonkey"
    )
    message(STATUS "GJS-V8 SpiderMonkey adapter: ENABLED (${_sm_lib})")
else()
    message(STATUS "GJS-V8 SpiderMonkey adapter: DISABLED (-DGJS_BUILD_SPIDERMONKEY=OFF)")
endif()

# ---------------------------------------------------------------------------
# Retained Legacy libgjs 1.86 Adapter
# ---------------------------------------------------------------------------
if(GJS_BUILD_GJS_LEGACY AND EXISTS "${CMAKE_SOURCE_DIR}/adapters/gjs_legacy/gjs_legacy_adapter.cpp")
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(GLIB REQUIRED glib-2.0 gobject-2.0 gio-2.0)

    set(_gjs_inc_dir "${GJS_SYSROOT}/usr/include/gjs-1.0")
    if(NOT EXISTS "${_gjs_inc_dir}/gjs/gjs.h" AND EXISTS "/usr/include/gjs-1.0/gjs/gjs.h")
        set(_gjs_inc_dir "/usr/include/gjs-1.0")
    endif()

    find_library(_gjs_lib NAMES gjs PATHS /usr/lib/x86_64-linux-gnu /usr/lib)
    if(NOT _gjs_lib AND EXISTS "/usr/lib/x86_64-linux-gnu/libgjs.so.0")
        set(_gjs_lib "/usr/lib/x86_64-linux-gnu/libgjs.so.0")
    endif()

    if(NOT _gjs_lib)
        message(FATAL_ERROR
            "GJS_BUILD_GJS_LEGACY=ON but libgjs was not found.")
    endif()

    add_library(gjs_adapter_gjs_legacy SHARED adapters/gjs_legacy/gjs_legacy_adapter.cpp)
    target_include_directories(gjs_adapter_gjs_legacy PRIVATE
        "${GJS_ENGINE_INCLUDE_DIR}"
        "${_gjs_inc_dir}"
        ${GLIB_INCLUDE_DIRS}
    )
    target_compile_options(gjs_adapter_gjs_legacy PRIVATE
        -fvisibility=hidden
        -Wall -Wextra -Wno-unused-parameter
    )
    target_link_libraries(gjs_adapter_gjs_legacy PRIVATE
        "${_gjs_lib}"
        ${GLIB_LIBRARIES}
    )
    set_target_properties(gjs_adapter_gjs_legacy PROPERTIES
        LIBRARY_OUTPUT_DIRECTORY "${GJS_ADAPTER_OUT_DIR}"
        OUTPUT_NAME "gjs_adapter_gjs_legacy"
    )
    message(STATUS "GJS-V8 Legacy libgjs adapter: ENABLED (${_gjs_lib})")
else()
    message(STATUS "GJS-V8 Legacy libgjs adapter: DISABLED (-DGJS_BUILD_GJS_LEGACY=OFF)")
endif()

# ---------------------------------------------------------------------------
# Engine-Neutral C++ ABI Conformance Test Runner
# ---------------------------------------------------------------------------
if(GJS_BUILD_ABI_TESTS AND EXISTS "${CMAKE_SOURCE_DIR}/engine/tests/test_adapter_abi.cpp")
    add_executable(test_adapter_abi engine/tests/test_adapter_abi.cpp)
    target_include_directories(test_adapter_abi PRIVATE "${GJS_ENGINE_INCLUDE_DIR}")
    target_compile_options(test_adapter_abi PRIVATE -Wall -Wextra -Wno-unused-parameter)
    target_link_libraries(test_adapter_abi PRIVATE ${CMAKE_DL_LIBS})
    set_target_properties(test_adapter_abi PROPERTIES
        RUNTIME_OUTPUT_DIRECTORY "${GJS_TEST_OUT_DIR}"
    )
endif()
