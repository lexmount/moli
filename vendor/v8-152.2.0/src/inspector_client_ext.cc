// Copyright 2026 the Moli authors. MIT license.

#include <chrono>
#include <memory>

#include "support.h"
#include "v8-inspector.h"

using v8_inspector::StringBuffer;
using v8_inspector::StringView;
using v8_inspector::V8InspectorClient;
using v8_inspector::V8StackTrace;

#if !defined(_MSC_VER)
#define STRINGIFY_IMPL(value) #value
#define STRINGIFY(value) STRINGIFY_IMPL(value)
#define ARCHIVE_METHOD(symbol) __asm__(STRINGIFY(__USER_LABEL_PREFIX__) symbol)
#endif

extern "C" {
int64_t v8_inspector__V8InspectorClient__BASE__generateUniqueId(
    V8InspectorClient* self);
void v8_inspector__V8InspectorClient__BASE__runMessageLoopOnPause(
    V8InspectorClient* self, int context_group_id);
void v8_inspector__V8InspectorClient__BASE__quitMessageLoopOnPause(
    V8InspectorClient* self);
void v8_inspector__V8InspectorClient__BASE__runIfWaitingForDebugger(
    V8InspectorClient* self, int context_group_id);
void v8_inspector__V8InspectorClient__BASE__consoleAPIMessage(
    V8InspectorClient* self, int context_group_id,
    v8::Isolate::MessageErrorLevel level, const StringView& message,
    const StringView& url, unsigned line_number, unsigned column_number,
    V8StackTrace* stack_trace);
#if defined(_MSC_VER)
StringBuffer* v8_inspector__V8InspectorClient__BASE__valueSubtype(
    V8InspectorClient* self, v8::Context* context, v8::Value* value);
StringBuffer* v8_inspector__V8InspectorClient__BASE__descriptionForValueSubtype(
    V8InspectorClient* self, v8::Context* context, v8::Value* value);
StringBuffer* v8_inspector__V8InspectorClient__BASE__resourceNameToUrl(
    V8InspectorClient* self, const StringView& resource_name);
#endif
v8::Context* v8_inspector__V8InspectorClient__BASE__ensureDefaultContextInGroup(
    V8InspectorClient* self, int context_group_id);
}

namespace moli {

// Keep the upstream Rust callback ABI when using the prebuilt V8 archive.
class InspectorClient final : public V8InspectorClient {
 public:
  double currentTimeMS() override;

  int64_t generateUniqueId() override {
    return v8_inspector__V8InspectorClient__BASE__generateUniqueId(this);
  }

  void runMessageLoopOnPause(int context_group_id) override {
    v8_inspector__V8InspectorClient__BASE__runMessageLoopOnPause(
        this, context_group_id);
  }

  void quitMessageLoopOnPause() override {
    v8_inspector__V8InspectorClient__BASE__quitMessageLoopOnPause(this);
  }

  void runIfWaitingForDebugger(int context_group_id) override {
    v8_inspector__V8InspectorClient__BASE__runIfWaitingForDebugger(
        this, context_group_id);
  }

  void consoleAPIMessage(int context_group_id,
                         v8::Isolate::MessageErrorLevel level,
                         const StringView& message, const StringView& url,
                         unsigned line_number, unsigned column_number,
                         V8StackTrace* stack_trace) override {
    v8_inspector__V8InspectorClient__BASE__consoleAPIMessage(
        this, context_group_id, level, message, url, line_number, column_number,
        stack_trace);
  }

  v8::Local<v8::Context> ensureDefaultContextInGroup(
      int context_group_id) override {
    return support::ptr_to_local(
        v8_inspector__V8InspectorClient__BASE__ensureDefaultContextInGroup(
            this, context_group_id));
  }

#if defined(_MSC_VER)
  std::unique_ptr<StringBuffer> valueSubtype(
      v8::Local<v8::Value> value) override {
    v8::Isolate* isolate = v8::Isolate::GetCurrent();
    if (isolate == nullptr) return nullptr;
    v8::Local<v8::Context> context = isolate->GetCurrentContext();
    if (context.IsEmpty()) return nullptr;
    return std::unique_ptr<StringBuffer>(
        v8_inspector__V8InspectorClient__BASE__valueSubtype(
            this, support::local_to_ptr(context), support::local_to_ptr(value)));
  }

  std::unique_ptr<StringBuffer> descriptionForValueSubtype(
      v8::Local<v8::Context> context, v8::Local<v8::Value> value) override {
    return std::unique_ptr<StringBuffer>(
        v8_inspector__V8InspectorClient__BASE__descriptionForValueSubtype(
            this, support::local_to_ptr(context), support::local_to_ptr(value)));
  }

  std::unique_ptr<StringBuffer> resourceNameToUrl(
      const StringView& resource_name) override {
    return std::unique_ptr<StringBuffer>(
        v8_inspector__V8InspectorClient__BASE__resourceNameToUrl(
            this, resource_name));
  }
#else
  // The archive can use Chromium's libc++, where unique_ptr has a different
  // return ABI from the host standard library. Use the archive's own compiled
  // implementations for every virtual that returns a unique_ptr.
  std::unique_ptr<v8_inspector::DeepSerializationResult> deepSerialize(
      v8::Local<v8::Value>, int, v8::Local<v8::Object>) override
      ARCHIVE_METHOD("_ZN12v8_inspector17V8InspectorClient13deepSerialize"
                     "EN2v85LocalINS1_5ValueEEEiNS2_INS1_6ObjectEEE");
  std::unique_ptr<StringBuffer> valueSubtype(v8::Local<v8::Value>) override
      ARCHIVE_METHOD("_ZN37v8_inspector__V8InspectorClient__BASE12valueSubtype"
                     "EN2v85LocalINS0_5ValueEEE");
  std::unique_ptr<StringBuffer> descriptionForValueSubtype(
      v8::Local<v8::Context>, v8::Local<v8::Value>) override
      ARCHIVE_METHOD("_ZN37v8_inspector__V8InspectorClient__BASE26"
                     "descriptionForValueSubtypeEN2v85LocalINS0_7ContextEEENS1_INS0_5ValueEEE");
  std::unique_ptr<StringBuffer> resourceNameToUrl(const StringView&) override
      ARCHIVE_METHOD("_ZN37v8_inspector__V8InspectorClient__BASE17"
                     "resourceNameToUrlERKN12v8_inspector10StringViewE");
#endif
};

double InspectorClient::currentTimeMS() {
  const auto since_epoch = std::chrono::system_clock::now().time_since_epoch();
  return std::chrono::duration<double, std::milli>(since_epoch).count();
}

// Rust's RawV8InspectorClient reserves storage for one vtable pointer.
static_assert(sizeof(InspectorClient) == sizeof(void*));
static_assert(alignof(InspectorClient) == alignof(void*));

}  // namespace moli

extern "C" void v8_inspector__V8InspectorClient__MOLI__CONSTRUCT(
    support::uninit_t<moli::InspectorClient>* buf) {
  support::construct_in_place<moli::InspectorClient>(buf);
}
