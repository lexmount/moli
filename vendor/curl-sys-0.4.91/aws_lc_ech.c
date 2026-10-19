/* AWS-LC accepts well-formed ECHConfigLists with no supported configuration.
 * In that case it would send a regular ClientHello. In hard mode, allow the
 * first outbound TLS bytes only after AWS-LC constructs ClientHelloInner.
 * The BIO and callback are per connection. No DNS or TLS parsing here. */
static long ech_block_write(BIO *bio, int op, const char *buf, size_t len,
                            int argi, long argl, int ret, size_t *processed)
{
  (void)buf;
  (void)len;
  (void)argi;
  (void)argl;
  (void)processed;
  if(op == BIO_CB_WRITE) {
    struct Curl_cfilter *cf = BIO_get_data(bio);
    struct Curl_easy *data = CF_DATA_CURRENT(cf);
    failf(data, "ECH: no supported ECH configuration");
    return -1;
  }
  return ret;
}

static void ech_observe_offer(int direction, int version, int type,
                              const void *buf, size_t len, SSL *ssl, void *arg)
{
  if(direction && type == SSL3_RT_CLIENT_HELLO_INNER)
    BIO_set_callback_ex(SSL_get_wbio(ssl), NULL);
  if(arg)
    ossl_trace(direction, version, type, buf, len, ssl, arg);
}

static void require_ech_offer(SSL *ssl, struct Curl_cfilter *cf,
                              struct Curl_easy *data)
{
  BIO_set_callback_ex(SSL_get_wbio(ssl), ech_block_write);
  SSL_set_msg_callback(ssl, ech_observe_offer);
  SSL_set_msg_callback_arg(ssl, data->set.fdebug && data->set.verbose ? cf : NULL);
}
