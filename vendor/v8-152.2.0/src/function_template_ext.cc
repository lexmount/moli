// Copyright 2026 the Moli authors. MIT license.

#include "support.h"
#include "v8-isolate.h"
#include "v8-template.h"

using namespace support;

extern "C" {

bool v8__FunctionTemplate__HasInstance(const v8::FunctionTemplate& self,
                                       const v8::Value& value) {
  return ptr_to_local(&self)->HasInstance(ptr_to_local(&value));
}

void v8__FunctionTemplate__RequireConstructCheck(
    const v8::FunctionTemplate& self) {
  ptr_to_local(&self)->RequireConstructCheck();
}

void v8__Isolate__SetFunctionTemplateConstructCheckCallback(
    v8::Isolate* isolate, v8::FunctionTemplateConstructCheckCallback callback) {
  isolate->SetFunctionTemplateConstructCheckCallback(callback);
}

void v8__Isolate__SetDynamicFunctionArgumentTrustCallback(
    v8::Isolate* isolate, v8::DynamicFunctionArgumentTrustCallback callback) {
  isolate->SetDynamicFunctionArgumentTrustCallback(callback);
}

}  // extern "C"
