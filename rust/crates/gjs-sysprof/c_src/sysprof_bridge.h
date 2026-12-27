#ifndef GJS_SYSPROF_BRIDGE_H
#define GJS_SYSPROF_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct GjsSysprofWriter GjsSysprofWriter;

typedef struct GjsSysprofInspectSummary {
    uint32_t mark_count;
    uint32_t sample_count;
    uint32_t jitmap_count;
    uint32_t process_count;
    uint32_t total_frames;
    int64_t start_time;
    int64_t end_time;
    char first_mark_group[25];
    char first_mark_name[41];
    char first_mark_message[256];
} GjsSysprofInspectSummary;

int64_t gjs_sysprof_now_ns(void);
int32_t gjs_sysprof_current_pid(void);
int32_t gjs_sysprof_current_tid(void);

GjsSysprofWriter* gjs_sysprof_writer_open(const char* filename);
int gjs_sysprof_writer_add_process(GjsSysprofWriter* writer,
                                   int64_t time_ns,
                                   int32_t pid,
                                   const char* cmdline);
uint64_t gjs_sysprof_writer_add_jitmap(GjsSysprofWriter* writer,
                                       const char* symbol_name);
int gjs_sysprof_writer_add_mark(GjsSysprofWriter* writer,
                                int64_t time_ns,
                                int32_t pid,
                                uint64_t duration_ns,
                                const char* group,
                                const char* name,
                                const char* message);
int gjs_sysprof_writer_add_sample(GjsSysprofWriter* writer,
                                  int64_t time_ns,
                                  int32_t pid,
                                  int32_t tid,
                                  const uint64_t* addrs,
                                  uint32_t n_addrs);
int gjs_sysprof_writer_flush(GjsSysprofWriter* writer);
void gjs_sysprof_writer_close(GjsSysprofWriter* writer);

int gjs_sysprof_inspect_file(const char* filename,
                             GjsSysprofInspectSummary* out_summary);

#ifdef __cplusplus
}
#endif

#endif /* GJS_SYSPROF_BRIDGE_H */
