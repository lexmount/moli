/* Moli: which easy handles use the opt-in Chrome network profile.
 *
 * Inserted into a temporary copy of lib/http.c by build.rs. moli-curl installs
 * one SSL_CTX callback on every `--net-profile chrome` handle and registers
 * that callback's address here once, so a handle's own CURLOPT_SSL_CTX_FUNCTION
 * says which profile it uses: no new CURLOPT, no struct change, and no
 * process-wide switch. Default handles never match, so libcurl behaves exactly
 * like upstream for them. Read by the patched libcurl sources (see build.rs). */

static curl_ssl_ctx_callback moli_chrome_ssl_ctx;

CURL_EXTERN void curl_moli_set_chrome_profile_marker(curl_ssl_ctx_callback cb);

CURL_EXTERN void curl_moli_set_chrome_profile_marker(curl_ssl_ctx_callback cb)
{
#if defined(__GNUC__) || defined(__clang__)
  __atomic_store_n(&moli_chrome_ssl_ctx, cb, __ATOMIC_RELEASE);
#else
  /* MSVC: aligned pointer stores are atomic. */
  moli_chrome_ssl_ctx = cb;
#endif
}

int Curl_moli_chrome_profile(const struct Curl_easy *data);

int Curl_moli_chrome_profile(const struct Curl_easy *data)
{
  curl_ssl_ctx_callback marker;
#if defined(__GNUC__) || defined(__clang__)
  marker = __atomic_load_n(&moli_chrome_ssl_ctx, __ATOMIC_ACQUIRE);
#else
  marker = moli_chrome_ssl_ctx;
#endif
  return marker && data && data->set.ssl_fsslctx == marker;
}
