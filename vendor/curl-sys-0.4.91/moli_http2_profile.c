/* Moli: opt-in Chrome HTTP/2 connection profile.
 *
 * Inserted into a temporary copy of lib/http2.c by build.rs. A process-wide
 * switch, off by default: while it is off every patched site behaves exactly
 * like upstream libcurl. Moli turns it on for `--net-profile chrome`
 * (moli-curl/src/net_profile.rs; values must match `net_profile::chrome`). */

#define MOLI_CHROME_HEADER_TABLE_SIZE 65536
#define MOLI_CHROME_STREAM_WINDOW 6291456
#define MOLI_CHROME_MAX_HEADER_LIST_SIZE 262144
/* Connection window 15 MiB: WINDOW_UPDATE increment 15663105. */
#define MOLI_CHROME_CONN_WINDOW (15 * 1024 * 1024)

static int moli_h2_chrome;

CURL_EXTERN void curl_moli_set_http2_chrome_profile(int enabled);

CURL_EXTERN void curl_moli_set_http2_chrome_profile(int enabled)
{
#if defined(__GNUC__) || defined(__clang__)
  __atomic_store_n(&moli_h2_chrome, enabled ? 1 : 0, __ATOMIC_RELEASE);
#else
  /* MSVC: aligned int stores are atomic and volatile-free reads see them. */
  moli_h2_chrome = enabled ? 1 : 0;
#endif
}

static int moli_h2_chrome_enabled(void)
{
#if defined(__GNUC__) || defined(__clang__)
  return __atomic_load_n(&moli_h2_chrome, __ATOMIC_ACQUIRE);
#else
  return moli_h2_chrome;
#endif
}

/* Chrome's SETTINGS ids and order: 1, 2, 4, 6. */
static size_t moli_chrome_settings(nghttp2_settings_entry *iv,
                                   struct Curl_easy *data,
                                   uint32_t initial_win_size)
{
  iv[0].settings_id = NGHTTP2_SETTINGS_HEADER_TABLE_SIZE;
  iv[0].value = MOLI_CHROME_HEADER_TABLE_SIZE;
  iv[1].settings_id = NGHTTP2_SETTINGS_ENABLE_PUSH;
  iv[1].value = !!data->multi->push_cb;
  iv[2].settings_id = NGHTTP2_SETTINGS_INITIAL_WINDOW_SIZE;
  iv[2].value = initial_win_size;
  iv[3].settings_id = NGHTTP2_SETTINGS_MAX_HEADER_LIST_SIZE;
  iv[3].value = MOLI_CHROME_MAX_HEADER_LIST_SIZE;
  return 4;
}

/* Chrome orders pseudo-headers :method, :authority, :scheme, :path. */
static void moli_chrome_pseudo_order(nghttp2_nv *nva, size_t count)
{
  size_t i, scheme = count, authority = count;
  for(i = 0; i < count && nva[i].namelen && nva[i].name[0] == ':'; ++i) {
    if(nva[i].namelen == 7 && !memcmp(nva[i].name, ":scheme", 7))
      scheme = i;
    else if(nva[i].namelen == 10 && !memcmp(nva[i].name, ":authority", 10))
      authority = i;
  }
  if(scheme < authority && authority < count) {
    nghttp2_nv moved = nva[authority];
    memmove(&nva[scheme + 1], &nva[scheme], (authority - scheme) * sizeof(*nva));
    nva[scheme] = moved;
  }
}

/* Chrome's HTTP/2 weight for the RFC 9218 urgency in its `priority` header
 * (net::RequestPriority HIGHEST..IDLE). Recorded: u=0 256, u=1 220, u=2 183. */
static int32_t moli_chrome_weight(const nghttp2_nv *nva, size_t count)
{
  static const int32_t weights[] = { 256, 220, 183, 147, 110, 74, 37, 1 };
  size_t i;
  for(i = 0; i < count; ++i) {
    if(nva[i].namelen == 8 && !memcmp(nva[i].name, "priority", 8) &&
       nva[i].valuelen >= 3 && nva[i].value[0] == 'u' &&
       nva[i].value[1] == '=' && nva[i].value[2] >= '0' &&
       nva[i].value[2] <= '7')
      return weights[nva[i].value[2] - '0'];
  }
  return 256;
}

/* Chrome sends request HEADERS with the PRIORITY flag: exclusive, stream 0,
 * and the stream's weight (moli_chrome_weight, stored at submit). nghttp2
 * >= 1.61 ignores the priority spec on submit, so add the 5 priority bytes
 * to a complete, unpadded request HEADERS frame here. The frame is queued whole (the soft limit lets the one-chunk output queue
 * grow), so the caller can report the original frame as fully written.
 * Returns 1 when queued, 0 when not applicable, -1 on allocation failure. */
static int moli_chrome_queue_priority_headers(struct cf_h2_ctx *ctx,
                                              const uint8_t *buf,
                                              size_t blen)
{
  uint8_t priority[5] = { 0x80, 0, 0, 0, 255 };
  struct h2_stream_ctx *stream;
  int32_t sid;
  uint8_t hd[9];
  size_t flen, n;
  int opts;
  int failed;

  if(blen < 9 || buf[3] != NGHTTP2_HEADERS ||
     (buf[4] & (NGHTTP2_FLAG_PRIORITY | NGHTTP2_FLAG_PADDED)) ||
     !(buf[8] & 1))
    return 0;
  flen = ((size_t)buf[0] << 16) | ((size_t)buf[1] << 8) | buf[2];
  /* The enlarged frame must still fit the peer's SETTINGS_MAX_FRAME_SIZE. */
  if(flen != blen - 9 ||
     flen + sizeof(priority) > nghttp2_session_get_remote_settings(
       ctx->h2, NGHTTP2_SETTINGS_MAX_FRAME_SIZE))
    return 0;

  sid = (int32_t)(((uint32_t)(buf[5] & 0x7f) << 24) | ((uint32_t)buf[6] << 16) |
                  ((uint32_t)buf[7] << 8) | buf[8]);
  stream = nghttp2_session_get_stream_user_data(ctx->h2, sid);
  if(stream && stream->moli_weight)
    priority[4] = (uint8_t)(stream->moli_weight - 1);
  memcpy(hd, buf, sizeof(hd));
  flen += sizeof(priority);
  hd[0] = (uint8_t)(flen >> 16);
  hd[1] = (uint8_t)(flen >> 8);
  hd[2] = (uint8_t)flen;
  hd[4] |= NGHTTP2_FLAG_PRIORITY;
  opts = ctx->outbufq.opts;
  ctx->outbufq.opts |= BUFQ_OPT_SOFT_LIMIT;
  failed = Curl_bufq_write(&ctx->outbufq, hd, sizeof(hd), &n) ||
           n != sizeof(hd) ||
           Curl_bufq_write(&ctx->outbufq, priority, sizeof(priority), &n) ||
           n != sizeof(priority) ||
           Curl_bufq_write(&ctx->outbufq, buf + 9, blen - 9, &n) ||
           n != blen - 9;
  ctx->outbufq.opts = opts;
  return failed ? -1 : 1;
}
