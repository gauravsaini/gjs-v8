cmake_minimum_required(VERSION 3.20)
project(gjs_v8_adapters LANGUAGES C CXX)

set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

option(GJS_BUILD_V8_ADAPTER "Build the Google V8 C++ adapter" ON)
option(GJS_BUILD_SPIDERMONKEY_ADAPTER "Build the Mozilla SpiderMonkey 140 C++ adapter" ON)
option(GJS_BUILD_GJS_LEGACY_ADAPTER "Build the retained libgjs 1.86 C++ adapter" ON)
option(GJS_BUILD_ABI_TESTS "Build C++ ABI conformance test runner" ON)

set(GJS_ADAPTER_OUT_DIR "${CMAKE_BINARY_DIR}/adapters")
set(GJS_TEST_OUT_DIR "${CMAKE_BINARY_DIR}/tests")

set(GJS_ENGINE_INCLUDE_DIR "${CMAKE_SOURCE_DIR}/engine/include")
set(GJS_SYSROOT "${CMAKE_SOURCE_DIR}/third_party/sysroot")

if(GJS_BUILD_V8_ADAPTER AND EXISTS "${CMAKE_SOURCE_DIR}/adapters/v8/v8_adapter.cpp")
    add_library(gjs_adapter_v8 SHARED adapters/v8/v8_adapter.cpp)
    target_include_directories(gjs_adapter_v8 PRIVATE
        "${GJS_ENGINE_INCLUDE_DIR}"
        "/usr/include/nodejs/deps/v8/include"
    )
    target_compile_options(gjs_adapter_v8 PRIVATE
        -fvisibility=hidden
        -Wall -Wextra -Wno-unused-parameter
    )
    target_link_libraries(gjs_adapter_v8 PRIVATE node)
    set_target_properties(gjs_adapter_v8 PROPERTIES
        LIBRARY_OUTPUT_DIRECTORY "${GJS_ADAPTER_OUT_DIR}"
        OUTPUT_NAME "gjs_adapter_v8"
    )
endif()

if(GJS_BUILD_SPIDERMONKEY_ADAPTER AND EXISTS "${CMAKE_SOURCE_DIR}/adapters/spidermonkey/sm_adapter.cpp")
    add_library(gjs_adapter_spidermonkey SHARED adapters/spidermonkey/sm_adapter.cpp)
    target_include_directories(gjs_adapter_spidermonkey PRIVATE
        "${GJS_ENGINE_INCLUDE_DIR}"
    )
    target_compile_options(gjs_adapter_spidermonkey PRIVATE
        -fvisibility=hidden
        -isystem "${GJS_SYSROOT}/usr/include/x86_64-linux-gnu/mozjs-140"
        -Wall -Wextra -Wno-unused-parameter -Wno-invalid-offsetof
    )
    target_link_libraries(gjs_adapter_spidermonkey PRIVATE
        "/usr/lib/x86_64-linux-gnu/libmozjs-140.so.0"
    )
    set_target_properties(gjs_adapter_spidermonkey PROPERTIES
        LIBRARY_OUTPUT_DIRECTORY "${GJS_ADAPTER_OUT_DIR}"
        OUTPUT_NAME "gjs_adapter_spidermonkey"
    )
endif()

if(GJS_BUILD_GJS_LEGACY_ADAPTER AND EXISTS "${CMAKE_SOURCE_DIR}/adapters/gjs_legacy/gjs_legacy_adapter.cpp")
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(GLIB REQUIRED glib-2.0 gobject-2.0 gio-2.0)

    add_library(gjs_adapter_gjs_legacy SHARED adapters/gjs_legacy/gjs_legacy_adapter.cpp)
    target_include_directories(gjs_adapter_gjs_legacy PRIVATE
        "${GJS_ENGINE_INCLUDE_DIR}"
        "${GJS_SYSROOT}/usr/include/gjs-1.0"
        ${GLIB_INCLUDE_DIRS}
    )
    target_compile_options(gjs_adapter_gjs_legacy PRIVATE
        -fvisibility=hidden
        -Wall -Wextra -Wno-unused-parameter
    )
    target_link_libraries(gjs_adapter_gjs_legacy PRIVATE
        "/usr/lib/x86_64-linux-gnu/libgjs.so.0"
        ${GLIB_LIBRARIES}
    )
    set_target_properties(gjs_adapter_gjs_legacy PROPERTIES
        LIBRARY_OUTPUT_DIRECTORY "${GJS_ADAPTER_OUT_DIR}"
        OUTPUT_NAME "gjs_adapter_gjs_legacy"
    )
endif()

if(GJS_BUILD_ABI_TESTS AND EXISTS "${CMAKE_SOURCE_DIR}/engine/tests/test_adapter_abi.cpp")
    add_executable(test_adapter_abi engine/tests/test_adapter_abi.cpp)
    target_include_directories(test_adapter_abi PRIVATE "${GJS_ENGINE_INCLUDE_DIR}")
    target_compile_options(test_adapter_abi PRIVATE -Wall -Wextra -Wno-unused-parameter)
    target_link_libraries(test_adapter_abi PRIVATE dl)
    set_target_properties(test_adapter_abi PROPERTIES
        RUNTIME_OUTPUT_DIRECTORY "${GJS_TEST_OUT_DIR}"
    )
endif()
