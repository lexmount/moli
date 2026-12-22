/* POSIX consumer of the installed header. Uses only a loopback fixture. */
#include <moli_headless.h>
#include <arpa/inet.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { fprintf(stderr, "failed: %s\n", #test); exit(1); } } while (0)

static void *serve(void *arg) {
    int connection = accept(*(int *)arg, NULL, NULL);
    CHECK(connection >= 0);
    char request[8192] = {0};
    size_t used = 0;
    while (!strstr(request, "\r\n\r\n")) {
        ssize_t n = read(connection, request + used, sizeof(request) - 1 - used);
        CHECK(n > 0);
        used += (size_t)n;
    }
    const char response[] =
        "HTTP/1.1 418 Teapot\r\nContent-Type: text/html\r\n"
        "Set-Cookie: a=1\r\nSet-Cookie: b=2\r\nConnection: close\r\n\r\n"
        "<body><script>setTimeout(()=>{document.body.innerHTML="
        "'<p id=ready>'+6*7+'</p>'},20)</script>";
    for (size_t sent = 0; sent < sizeof(response) - 1;) {
        ssize_t n = write(connection, response + sent, sizeof(response) - 1 - sent);
        CHECK(n > 0);
        sent += (size_t)n;
    }
    close(connection);
    return NULL;
}

static void check_cdp(const char *temporary_root) {
    MoliCdp *session = moli_cdp_create(temporary_root, NULL);
    CHECK(session != NULL);
    const char command[] = "{\"id\":1,\"method\":\"Browser.getVersion\"}";
    CHECK(moli_cdp_send(session, (const uint8_t *)command, sizeof(command) - 1, 5000)
          == MOLI_HEADLESS_OK);
    MoliHeadlessBytes message;
    CHECK(moli_cdp_receive(session, &message, 10000) == MOLI_HEADLESS_OK);
    char *text = malloc(message.len + 1);
    CHECK(text != NULL);
    memcpy(text, message.data, message.len);
    text[message.len] = 0;
    CHECK(strstr(text, "\"product\"") != NULL);
    free(text);
    moli_cdp_close(session);
    CHECK(moli_cdp_receive(session, &message, 0) == MOLI_CDP_CLOSED);
    CHECK(moli_cdp_destroy(session) == MOLI_HEADLESS_OK);
}

int main(int argc, char **argv) {
    CHECK(moli_headless_abi_version() == MOLI_HEADLESS_ABI_VERSION);
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(listener >= 0);
    struct sockaddr_in addr = {0};
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    CHECK(bind(listener, (struct sockaddr *)&addr, sizeof(addr)) == 0);
    CHECK(listen(listener, 1) == 0);
    socklen_t len = sizeof(addr);
    CHECK(getsockname(listener, (struct sockaddr *)&addr, &len) == 0);
    char url[64];
    snprintf(url, sizeof(url), "http://127.0.0.1:%u/", (unsigned)ntohs(addr.sin_port));
    pthread_t server;
    CHECK(pthread_create(&server, NULL, serve, &listener) == 0);

    MoliHeadlessRequest request = {
        .url = url, .wait_selector = "#ready",
        .temporary_root = argc > 1 ? argv[1] : NULL, .timeout_ms = 15000,
        .javascript = "new Promise(resolve => setTimeout(() => {"
                      "document.querySelector('#ready').textContent += ' done';"
                      "resolve(); }, 10))",
    };
    MoliHeadless *job = moli_headless_create();
    int32_t code = moli_headless_render(job, &request, sizeof request);
    MoliHeadlessResponse page = moli_headless_response(job);
    if (page.error.len) fwrite(page.error.data, 1, page.error.len, stderr);
    CHECK(code == MOLI_HEADLESS_OK);
    CHECK(page.http_status == 418);
    CHECK(page.final_url.len == strlen(url) && !memcmp(page.final_url.data, url, strlen(url)));
    const char expected[] = "<p id=\"ready\">42 done</p>";
    size_t offset = 0;
    while (offset + sizeof(expected) - 1 <= page.html.len &&
           memcmp(page.html.data + offset, expected, sizeof(expected) - 1)) ++offset;
    CHECK(offset + sizeof(expected) - 1 <= page.html.len);
    size_t cookies = 0;
    for (size_t i = 0; i < page.header_count; ++i) {
        MoliHeadlessHeader h = moli_headless_header(job, i);
        if (h.name.len == 10 && !strncasecmp((const char *)h.name.data, "set-cookie", 10)) {
            CHECK(h.value.len == 3 && !memcmp(h.value.data, cookies ? "b=2" : "a=1", 3));
            ++cookies;
        }
    }
    CHECK(cookies == 2);
    moli_headless_destroy(job);
    CHECK(pthread_join(server, NULL) == 0);
    close(listener);

    job = moli_headless_create();
    moli_headless_cancel(job);
    CHECK(moli_headless_render(job, &request, sizeof request) == MOLI_HEADLESS_CANCELLED);
    moli_headless_destroy(job);
    check_cdp(request.temporary_root);
    puts("Moli headless ABI smoke passed");
    return 0;
}
