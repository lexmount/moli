// Copyright 2026 the Moli authors. MIT license.

#include <cstddef>
#include <memory>

#include "support.h"
#include "v8-inspector.h"

namespace moli_v8 {
using namespace support;
using v8_inspector::DeepSerializationResult;
using v8_inspector::DeepSerializedValue;
using v8_inspector::StringBuffer;
using v8_inspector::StringView;
using v8_inspector::V8InspectorClient;
using v8_inspector::V8StackTrace;

// Chromium libc++ uses trivial-ABI unique_ptr. Its Itanium member functions
// return the owned pointer in a register even when this translation unit's
// standard library uses an indirect return. Keep the C++ declarations and
// let the compiler lay out the vtable. Bind just the affected entries to
// pointer-returning C functions. MSVC instance methods use indirect returns
// with either standard library, including on ARM64.
#if defined(MOLI_V8_CUSTOM_LIBCXX) && !defined(_MSC_VER) && \
    !defined(_LIBCPP_ABI_ENABLE_UNIQUE_PTR_TRIVIAL_ABI)
#define MOLI_INSPECTOR_POINTER_RETURN 1
#if defined(__APPLE__)
#define MOLI_INSPECTOR_SYMBOL_PREFIX "_"
#else
#define MOLI_INSPECTOR_SYMBOL_PREFIX ""
#endif
#define INSPECTOR_OWNED_RESULT(type, method, params) \
  std::unique_ptr<type> method params __asm__(MOLI_INSPECTOR_SYMBOL_PREFIX \
                                            "moli_v8_inspector_" #method)
#else
#define MOLI_INSPECTOR_POINTER_RETURN 0
#define INSPECTOR_OWNED_RESULT(type, method, params) \
  std::unique_ptr<type> method params override
#endif

extern "C" {
int64_t v8_inspector__V8InspectorClient__BASE__generateUniqueId(
    V8InspectorClient*);
void v8_inspector__V8InspectorClient__BASE__runMessageLoopOnPause(
    V8InspectorClient*, int);
void v8_inspector__V8InspectorClient__BASE__quitMessageLoopOnPause(
    V8InspectorClient*);
void v8_inspector__V8InspectorClient__BASE__runIfWaitingForDebugger(
    V8InspectorClient*, int);
void v8_inspector__V8InspectorClient__BASE__consoleAPIMessage(
    V8InspectorClient*, int, v8::Isolate::MessageErrorLevel, const StringView&,
    const StringView&, unsigned, unsigned, V8StackTrace*);
StringBuffer* v8_inspector__V8InspectorClient__BASE__valueSubtype(
    V8InspectorClient*, v8::Context*, v8::Value*);
StringBuffer* v8_inspector__V8InspectorClient__BASE__descriptionForValueSubtype(
    V8InspectorClient*, v8::Context*, v8::Value*);
v8::Context* v8_inspector__V8InspectorClient__BASE__ensureDefaultContextInGroup(
    V8InspectorClient*, int);
StringBuffer* v8_inspector__V8InspectorClient__BASE__resourceNameToUrl(
    V8InspectorClient*, const StringView&);
void moli_v8_inspector_install_command_line_api(
    V8InspectorClient*, v8::Context*, v8::Object*);
StringBuffer* moli_v8_inspector_deep_serialize(
    V8InspectorClient*, v8::Context*, v8::Value*, int, v8::Object*,
    const v8::Value**, bool*);
}

class InspectorClient final : public V8InspectorClient {
 public:
  ~InspectorClient() override;

  int64_t generateUniqueId() override {
    return v8_inspector__V8InspectorClient__BASE__generateUniqueId(this);
  }
  void runMessageLoopOnPause(int group) override {
    v8_inspector__V8InspectorClient__BASE__runMessageLoopOnPause(this, group);
  }
  void quitMessageLoopOnPause() override {
    v8_inspector__V8InspectorClient__BASE__quitMessageLoopOnPause(this);
  }
  void runIfWaitingForDebugger(int group) override {
    v8_inspector__V8InspectorClient__BASE__runIfWaitingForDebugger(this, group);
  }
  void consoleAPIMessage(int group, v8::Isolate::MessageErrorLevel level,
                         const StringView& message, const StringView& url,
                         unsigned line, unsigned column,
                         V8StackTrace* stack) override {
    v8_inspector__V8InspectorClient__BASE__consoleAPIMessage(
        this, group, level, message, url, line, column, stack);
  }
  v8::Local<v8::Context> ensureDefaultContextInGroup(int group) override {
    return ptr_to_local(
        v8_inspector__V8InspectorClient__BASE__ensureDefaultContextInGroup(
            this, group));
  }
  void installAdditionalCommandLineAPI(v8::Local<v8::Context> context,
                                       v8::Local<v8::Object> api) override {
    moli_v8_inspector_install_command_line_api(
        this, local_to_ptr(context), local_to_ptr(api));
  }

  INSPECTOR_OWNED_RESULT(DeepSerializationResult, deepSerialize,
                         (v8::Local<v8::Value>, int, v8::Local<v8::Object>));
  INSPECTOR_OWNED_RESULT(StringBuffer, valueSubtype, (v8::Local<v8::Value>));
  INSPECTOR_OWNED_RESULT(StringBuffer, descriptionForValueSubtype,
                         (v8::Local<v8::Context>, v8::Local<v8::Value>));
  INSPECTOR_OWNED_RESULT(StringBuffer, resourceNameToUrl, (const StringView&));
};

InspectorClient::~InspectorClient() = default;
static_assert(sizeof(InspectorClient) == sizeof(void*));
static_assert(alignof(InspectorClient) == alignof(void*));

// The returned V8 structs own only pointer-sized fields. Inspector destroys
// them using the same layout in the archive's standard library.
static_assert(sizeof(DeepSerializedValue) == 2 * sizeof(void*));
static_assert(offsetof(DeepSerializedValue, value) == sizeof(void*));
static_assert(offsetof(DeepSerializationResult, errorMessage) == sizeof(void*));
static_assert(offsetof(DeepSerializationResult, isSuccess) == 2 * sizeof(void*));

v8::Local<v8::Context> CurrentContext() {
  auto* isolate = v8::Isolate::GetCurrent();
  return isolate ? isolate->GetCurrentContext() : v8::Local<v8::Context>();
}

extern "C" {

void moli_v8_inspector_client_construct(uninit_t<InspectorClient>* storage) {
  construct_in_place<InspectorClient>(storage);
}

DeepSerializationResult* moli_v8_inspector_deepSerialize(
    V8InspectorClient* client, v8::Local<v8::Value> value, int max_depth,
    v8::Local<v8::Object> parameters) {
  auto context = CurrentContext();
  if (context.IsEmpty()) return nullptr;
  const v8::Value* payload = nullptr;
  bool success = false;
  std::unique_ptr<StringBuffer> buffer(moli_v8_inspector_deep_serialize(
      client, local_to_ptr(context), local_to_ptr(value), max_depth,
      parameters.IsEmpty() ? nullptr : local_to_ptr(parameters), &payload,
      &success));
  if (!buffer) return nullptr;
  if (!success) return new DeepSerializationResult(std::move(buffer));
  return new DeepSerializationResult(std::make_unique<DeepSerializedValue>(
      std::move(buffer), ptr_to_maybe_local(payload)));
}

StringBuffer* moli_v8_inspector_descriptionForValueSubtype(
    V8InspectorClient* client, v8::Local<v8::Context> context,
    v8::Local<v8::Value> value) {
  return v8_inspector__V8InspectorClient__BASE__descriptionForValueSubtype(
      client, local_to_ptr(context), local_to_ptr(value));
}

StringBuffer* moli_v8_inspector_valueSubtype(V8InspectorClient* client,
                                            v8::Local<v8::Value> value) {
  auto context = CurrentContext();
  return context.IsEmpty()
             ? nullptr
             : v8_inspector__V8InspectorClient__BASE__valueSubtype(
                   client, local_to_ptr(context), local_to_ptr(value));
}

StringBuffer* moli_v8_inspector_resourceNameToUrl(V8InspectorClient* client,
                                                 const StringView& name) {
  return v8_inspector__V8InspectorClient__BASE__resourceNameToUrl(client, name);
}

}  // extern "C"

#if !MOLI_INSPECTOR_POINTER_RETURN
std::unique_ptr<DeepSerializationResult> InspectorClient::deepSerialize(
    v8::Local<v8::Value> value, int depth, v8::Local<v8::Object> parameters) {
  return std::unique_ptr<DeepSerializationResult>(
      moli_v8_inspector_deepSerialize(this, value, depth, parameters));
}

std::unique_ptr<StringBuffer> InspectorClient::valueSubtype(
    v8::Local<v8::Value> value) {
  return std::unique_ptr<StringBuffer>(moli_v8_inspector_valueSubtype(this, value));
}

std::unique_ptr<StringBuffer> InspectorClient::descriptionForValueSubtype(
    v8::Local<v8::Context> context, v8::Local<v8::Value> value) {
  return std::unique_ptr<StringBuffer>(
      moli_v8_inspector_descriptionForValueSubtype(this, context, value));
}

std::unique_ptr<StringBuffer> InspectorClient::resourceNameToUrl(
    const StringView& name) {
  return std::unique_ptr<StringBuffer>(
      moli_v8_inspector_resourceNameToUrl(this, name));
}
#endif

}  // namespace moli_v8
