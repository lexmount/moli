// The pinned Rust binding exposes ObjectTemplate::NewInstance but not
// Object::Clone. Use the same Local conversion as the rest of that binding.
#include "src/support.h"

extern "C" const v8::Object* moli_clone_node_wrapper(
    v8::Isolate* isolate, const v8::Object* boilerplate) {
  return support::local_to_ptr(
      support::ptr_to_local(boilerplate)->Clone(isolate));
}
