#include "molio_browser.h"
#include <napi/native_api.h>
#include <stdlib.h>
#include <string.h>
static MolioBrowser *b;
typedef struct {
  napi_env env;
  napi_value result;
} Result;
static void state(void *p, const uint8_t *s, size_t n) {
  Result *r = p;
  napi_create_string_utf8(r->env, (char *)s, n, &r->result);
}
static bool frame(void *p, const uint8_t *s, uint32_t w, uint32_t h) {
  Result *r = p;
  uint8_t *d;
  if (napi_create_arraybuffer(r->env, w * h * 4, (void **)&d, &r->result) !=
      napi_ok)
    return false;
  for (size_t i = 0; i < w * h * 4; i += 4) {
    d[i] = s[i + 2];
    d[i + 1] = s[i + 1];
    d[i + 2] = s[i];
    d[i + 3] = s[i + 3];
  }
  return true;
}
static napi_value call(napi_env e, napi_callback_info info) {
  napi_value a[1];
  size_t n = 1, len = 0;
  Result r = {e, NULL};
  napi_get_cb_info(e, info, &n, a, NULL, NULL);
  napi_get_undefined(e, &r.result);
  if (!n || napi_get_value_string_utf8(e, a[0], NULL, 0, &len) != napi_ok)
    return r.result;
  char *s = malloc(len + 1);
  if (!s)
    return r.result;
  napi_get_value_string_utf8(e, a[0], s, len + 1, &len);
  if (!b && *s == '/')
    b = molio_browser_open(s);
  else if (b) {
    if (*s == 's')
      molio_browser_state(b, strtoull(s + 1, NULL, 10), state, &r);
    else if (*s == 'f')
      molio_browser_frame(b, frame, &r);
    else
      napi_get_boolean(e, molio_browser_send(b, s), &r.result);
  }
  free(s);
  return r.result;
}
static napi_value init(napi_env e, napi_value exports) {
  napi_value fn;
  napi_create_function(e, "call", 4, call, NULL, &fn);
  napi_set_named_property(e, exports, "call", fn);
  return exports;
}
static napi_module mod = {
    .nm_version = 1, .nm_register_func = init, .nm_modname = "molio"};
__attribute__((constructor)) static void reg(void) {
  napi_module_register(&mod);
}
