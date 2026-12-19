#ifndef BUCKSEEK_H
#define BUCKSEEK_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct BuckseekHandle BuckseekHandle;

/* Opens an index backed by an in-memory store (or configured JSON store).
 * Returns a JSON string `{ "ok": true, "handle": <ptr> }` or caller uses
 * buckseek_open returning handle pointer directly and writing error JSON if non-null. */
BuckseekHandle* buckseek_open(const char* config_json, char** err_out);
char* buckseek_upsert(BuckseekHandle* handle, const char* docs_json);
char* buckseek_queue_upsert(BuckseekHandle* handle, const char* docs_json);
char* buckseek_flush(BuckseekHandle* handle);
char* buckseek_delete(BuckseekHandle* handle, const char* ids_json);
char* buckseek_search(BuckseekHandle* handle, const char* query_json);
char* buckseek_refresh(BuckseekHandle* handle);
char* buckseek_compact(BuckseekHandle* handle);
char* buckseek_wait_for_compaction(BuckseekHandle* handle);
void buckseek_close(BuckseekHandle* handle);
void buckseek_free_string(char* s);

#ifdef __cplusplus
}
#endif

#endif /* BUCKSEEK_H */
