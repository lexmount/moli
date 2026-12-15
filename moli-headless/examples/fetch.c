/* Render one page. Write HTML to stdout and response metadata to stderr. */
#include <moli_headless.h>
#include <stdio.h>
#include <stdlib.h>

/* ABI byte spans need not have a terminating NUL. */
static void write_bytes(FILE *stream, MoliHeadlessBytes bytes) {
    if (bytes.len) fwrite(bytes.data, 1, bytes.len, stream);
}

int main(int argc, char **argv) {
    if (argc < 2 || argc > 4) {
        fprintf(stderr, "Usage: %s URL [CSS_SELECTOR [TIMEOUT_MS]]\n", argv[0]);
        return EXIT_FAILURE;
    }
    if (moli_headless_abi_version() != MOLI_HEADLESS_ABI_VERSION) {
        fputs("Incompatible Moli Headless ABI\n", stderr);
        return EXIT_FAILURE;
    }

    MoliHeadlessRequest request = {
        .url = argv[1],
        .wait_selector = argc >= 3 && argv[2][0] ? argv[2] : NULL,
    };
    if (argc == 4) {
        char *end;
        long long ms = strtoll(argv[3], &end, 10);
        if (end == argv[3] || *end || ms < 0 || ms > UINT32_MAX) {
            fputs("TIMEOUT_MS must be an unsigned 32-bit integer\n", stderr);
            return EXIT_FAILURE;
        }
        request.timeout_ms = (uint32_t)ms;
    }

    MoliHeadless *job = moli_headless_create();
#ifdef MOLI_HEADLESS_HAS_RENDER_SIZED
    int code = moli_headless_render_sized(job, &request, sizeof request);
#else
    /* Earlier ABI 1 packages support all fields used in this example. */
    int code = moli_headless_render(job, &request);
#endif
    MoliHeadlessResponse page = moli_headless_response(job);
    if (code == MOLI_HEADLESS_OK) {
        fprintf(stderr, "HTTP %u ", (unsigned)page.http_status);
        write_bytes(stderr, page.final_url);
        fputc('\n', stderr);
        for (size_t i = 0; i < page.header_count; ++i) {
            MoliHeadlessHeader header = moli_headless_header(job, i);
            write_bytes(stderr, header.name);
            fputs(": ", stderr);
            write_bytes(stderr, header.value);
            fputc('\n', stderr);
        }
        write_bytes(stdout, page.html);
    } else {
        fprintf(stderr, "Render failed (%d): ", code);
        write_bytes(stderr, page.error);
        fputc('\n', stderr);
    }
    /* All response and header spans belong to this job. */
    moli_headless_destroy(job);
    if (fflush(stdout) != 0 || ferror(stdout)) return EXIT_FAILURE;
    return code;
}
