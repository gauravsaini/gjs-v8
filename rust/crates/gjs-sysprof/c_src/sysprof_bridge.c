#define _GNU_SOURCE
#include "sysprof_bridge.h"

#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <unistd.h>

#include <sysprof-capture.h>

struct GjsSysprofWriter {
    SysprofCaptureWriter* inner;
};

static pthread_once_t g_clock_once = PTHREAD_ONCE_INIT;

static void init_sysprof_clock_once(void) {
    sysprof_clock_init();
}

int64_t gjs_sysprof_now_ns(void) {
    pthread_once(&g_clock_once, init_sysprof_clock_once);
    return sysprof_clock_get_current_time();
}

int32_t gjs_sysprof_current_pid(void) {
    return (int32_t)getpid();
}

int32_t gjs_sysprof_current_tid(void) {
#ifdef SYS_gettid
    return (int32_t)syscall(SYS_gettid);
#else
    return (int32_t)getpid();
#endif
}

GjsSysprofWriter* gjs_sysprof_writer_open(const char* filename) {
    if (!filename || filename[0] == '\0') {
        return NULL;
    }
    pthread_once(&g_clock_once, init_sysprof_clock_once);

    SysprofCaptureWriter* inner = sysprof_capture_writer_new(filename, 4096 * 16);
    if (!inner) {
        return NULL;
    }
    GjsSysprofWriter* w = (GjsSysprofWriter*)calloc(1, sizeof(GjsSysprofWriter));
    if (!w) {
        sysprof_capture_writer_unref(inner);
        return NULL;
    }
    w->inner = inner;
    return w;
}

int gjs_sysprof_writer_add_process(GjsSysprofWriter* writer,
                                   int64_t time_ns,
                                   int32_t pid,
                                   const char* cmdline) {
    if (!writer || !writer->inner || !cmdline) {
        return 0;
    }
    return sysprof_capture_writer_add_process(writer->inner, time_ns, -1, pid, cmdline) ? 1 : 0;
}

uint64_t gjs_sysprof_writer_add_jitmap(GjsSysprofWriter* writer,
                                       const char* symbol_name) {
    if (!writer || !writer->inner || !symbol_name) {
        return 0;
    }
    return (uint64_t)sysprof_capture_writer_add_jitmap(writer->inner, symbol_name);
}

int gjs_sysprof_writer_add_mark(GjsSysprofWriter* writer,
                                int64_t time_ns,
                                int32_t pid,
                                uint64_t duration_ns,
                                const char* group,
                                const char* name,
                                const char* message) {
    if (!writer || !writer->inner) {
        return 0;
    }
    return sysprof_capture_writer_add_mark(
               writer->inner,
               time_ns,
               -1,
               pid,
               duration_ns,
               group ? group : "GJS-V8",
               name ? name : "mark",
               message ? message : "")
               ? 1
               : 0;
}

int gjs_sysprof_writer_add_sample(GjsSysprofWriter* writer,
                                  int64_t time_ns,
                                  int32_t pid,
                                  int32_t tid,
                                  const uint64_t* addrs,
                                  uint32_t n_addrs) {
    if (!writer || !writer->inner || (!addrs && n_addrs > 0)) {
        return 0;
    }
    return sysprof_capture_writer_add_sample(
               writer->inner,
               time_ns,
               -1,
               pid,
               tid,
               (const SysprofCaptureAddress*)addrs,
               n_addrs)
               ? 1
               : 0;
}

int gjs_sysprof_writer_flush(GjsSysprofWriter* writer) {
    if (!writer || !writer->inner) {
        return 0;
    }
    return sysprof_capture_writer_flush(writer->inner) ? 1 : 0;
}

void gjs_sysprof_writer_close(GjsSysprofWriter* writer) {
    if (!writer) {
        return;
    }
    if (writer->inner) {
        sysprof_capture_writer_flush(writer->inner);
        sysprof_capture_writer_unref(writer->inner);
        writer->inner = NULL;
    }
    free(writer);
}

static void copy_bounded(char* dst, size_t dst_size, const char* src, size_t max_src) {
    if (dst_size == 0) {
        return;
    }
    if (!src) {
        dst[0] = '\0';
        return;
    }
    size_t n = strnlen(src, max_src);
    if (n >= dst_size) {
        n = dst_size - 1;
    }
    memcpy(dst, src, n);
    dst[n] = '\0';
}

int gjs_sysprof_inspect_file(const char* filename,
                             GjsSysprofInspectSummary* out_summary) {
    if (!filename || !out_summary) {
        return 0;
    }
    memset(out_summary, 0, sizeof(*out_summary));

    SysprofCaptureReader* reader = sysprof_capture_reader_new(filename);
    if (!reader) {
        return 0;
    }

    out_summary->start_time = sysprof_capture_reader_get_start_time(reader);
    out_summary->end_time = sysprof_capture_reader_get_end_time(reader);

    SysprofCaptureFrameType ftype;
    while (sysprof_capture_reader_peek_type(reader, &ftype)) {
        out_summary->total_frames++;
        switch (ftype) {
            case SYSPROF_CAPTURE_FRAME_MARK: {
                const SysprofCaptureMark* mark = sysprof_capture_reader_read_mark(reader);
                if (!mark) {
                    sysprof_capture_reader_unref(reader);
                    return 0;
                }
                if (out_summary->mark_count == 0) {
                    copy_bounded(out_summary->first_mark_group,
                                 sizeof(out_summary->first_mark_group),
                                 mark->group,
                                 sizeof(mark->group));
                    copy_bounded(out_summary->first_mark_name,
                                 sizeof(out_summary->first_mark_name),
                                 mark->name,
                                 sizeof(mark->name));
                    copy_bounded(out_summary->first_mark_message,
                                 sizeof(out_summary->first_mark_message),
                                 mark->message,
                                 sizeof(out_summary->first_mark_message) - 1);
                }
                out_summary->mark_count++;
                break;
            }
            case SYSPROF_CAPTURE_FRAME_SAMPLE: {
                const SysprofCaptureSample* sample = sysprof_capture_reader_read_sample(reader);
                if (!sample) {
                    sysprof_capture_reader_unref(reader);
                    return 0;
                }
                out_summary->sample_count++;
                break;
            }
            case SYSPROF_CAPTURE_FRAME_JITMAP: {
                const SysprofCaptureJitmap* jitmap = sysprof_capture_reader_read_jitmap(reader);
                if (!jitmap) {
                    sysprof_capture_reader_unref(reader);
                    return 0;
                }
                out_summary->jitmap_count += jitmap->n_jitmaps;
                break;
            }
            case SYSPROF_CAPTURE_FRAME_PROCESS: {
                const SysprofCaptureProcess* proc = sysprof_capture_reader_read_process(reader);
                if (!proc) {
                    sysprof_capture_reader_unref(reader);
                    return 0;
                }
                out_summary->process_count++;
                break;
            }
            default: {
                if (!sysprof_capture_reader_skip(reader)) {
                    sysprof_capture_reader_unref(reader);
                    return 0;
                }
                break;
            }
        }
    }

    sysprof_capture_reader_unref(reader);
    return 1;
}
