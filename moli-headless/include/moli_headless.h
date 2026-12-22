#ifndef MOLI_HEADLESS_H
#define MOLI_HEADLESS_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define MOLI_HEADLESS_ABI_VERSION 2
#define MOLI_HEADLESS_OK 0
#define MOLI_HEADLESS_INVALID_ARGUMENT 1
#define MOLI_HEADLESS_ALREADY_STARTED 2
#define MOLI_HEADLESS_CANCELLED 3
#define MOLI_HEADLESS_TIMEOUT 4
#define MOLI_HEADLESS_NAVIGATION_ERROR 5
#define MOLI_HEADLESS_SELECTOR_ERROR 6
#define MOLI_HEADLESS_ENGINE_ERROR 7
#define MOLI_HEADLESS_UNSUPPORTED_REQUEST_SIZE 8
#define MOLI_HEADLESS_SCRIPT_ERROR 9

typedef struct MoliHeadless MoliHeadless;

/* Zero-initialize and set url. Input strings are NUL-terminated UTF-8 and
 * must remain valid until render returns. Optional fields accept NULL.
 * Append new fields after the previous sizeof, never in tail padding. */
typedef struct {
    const char *url;                 /* HTTP or HTTPS */
    const char *wait_selector;       /* CSS selector to wait for after load */
    const char *temporary_root;      /* parent for a private per-job profile, e.g. Android cacheDir */
    const char *ca_bundle;           /* optional path to a PEM CA file */
    uint32_t timeout_ms;             /* total render budget, zero selects 30 s */
    const char *javascript;          /* optional source after selector, before HTML serialization */
} MoliHeadlessRequest;

/* Borrowed until destroy. Empty spans may have a NULL data pointer.
 * Text is UTF-8. Header values are raw bytes. No trailing NUL is promised. */
typedef struct {
    const uint8_t *data;
    size_t len;
} MoliHeadlessBytes;

typedef struct {
    MoliHeadlessBytes html;
    MoliHeadlessBytes final_url;
    MoliHeadlessBytes error;
    size_t header_count;
    uint16_t http_status;
} MoliHeadlessResponse;

typedef struct {
    MoliHeadlessBytes name;
    MoliHeadlessBytes value;
} MoliHeadlessHeader;

uint32_t moli_headless_abi_version(void);
MoliHeadless *moli_headless_create(void);

/* Call once on a background thread. HTTP error pages also return OK.
 * HTTP 204 and 205 return NAVIGATION_ERROR before any selector wait.
 * A second call returns ALREADY_STARTED and preserves the result.
 * The script runs in the main page. Its final Promise is awaited within
 * the render budget. Throws and rejections return SCRIPT_ERROR. The HTML
 * reflects script mutations. The expression value is discarded.
 *
 * Pass sizeof(*request). A shorter prefix ending before an optional field
 * (offsetof) uses defaults for that field and all subsequent ones. A larger
 * request returns UNSUPPORTED_REQUEST_SIZE before navigation. */
int32_t moli_headless_render(MoliHeadless *job, const MoliHeadlessRequest *request,
                            size_t request_size);

/* Thread-safe and idempotent, including before render starts. */
void moli_headless_cancel(MoliHeadless *job);

/* Read after render returns. Indices start at zero. Duplicates are retained.
 * An out-of-bounds index returns an empty pair. */
MoliHeadlessResponse moli_headless_response(const MoliHeadless *job);
MoliHeadlessHeader moli_headless_header(const MoliHeadless *job, size_t index);

/* Join all calls (including cancellation) and copy any needed bytes first. */
void moli_headless_destroy(MoliHeadless *job);

/* Each session owns a browser and an isolated temporary profile. Both paths
 * are optional UTF-8 C strings with the same meaning as in MoliHeadlessRequest.
 * Creation blocks until ready and returns NULL on failure. No port is opened. */
typedef struct MoliCdp MoliCdp;
#define MOLI_CDP_CLOSED 100
MoliCdp *moli_cdp_create(const char *temporary_root, const char *ca_bundle);

/* Each operation transfers one UTF-8 CDP JSON message without a terminator.
 * Use one reader. Sends may run concurrently. Zero timeout polls. TIMEOUT
 * means nothing was transferred. A successful send queues a command. Match
 * replies by id and handle interleaved events. The returned bytes are valid
 * until the next receive or destroy. Copy them before that point. */
int32_t moli_cdp_send(const MoliCdp *session, const uint8_t *data, size_t len,
                      uint32_t timeout_ms);
int32_t moli_cdp_receive(const MoliCdp *session, MoliHeadlessBytes *message,
                         uint32_t timeout_ms);

/* Close is thread-safe and idempotent. Wait for all other calls and borrowed
 * reads to finish before destroy. Destroy also closes and joins the worker.
 * It returns ENGINE_ERROR if the worker or browser teardown failed. */
void moli_cdp_close(const MoliCdp *session);
int32_t moli_cdp_destroy(MoliCdp *session);

#ifdef __cplusplus
}
#endif
#endif
