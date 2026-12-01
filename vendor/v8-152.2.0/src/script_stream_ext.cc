// Copyright 2026 the Moli authors. MIT license.

#include <algorithm>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <memory>
#include <mutex>
#include <vector>

#include "support.h"
#include "v8-script.h"

namespace {
using StreamedSource = v8::ScriptCompiler::StreamedSource;
using ExternalSourceStream = v8::ScriptCompiler::ExternalSourceStream;
using support::maybe_local_to_ptr;
using support::ptr_to_local;

constexpr size_t kMinScriptChunkBytes = 4096;
constexpr size_t kMaxScriptStreamBytes = 8 * 1024 * 1024;

class ScriptInput {
 public:
  void Push(const uint8_t* bytes, size_t length) {
    std::lock_guard lock(mutex_);
    if (closed_ || length == 0) return;
    if (length > kMaxScriptStreamBytes - length_) {
      CancelLocked();
      return;
    }
    length_ += length;
    // Coalesce tiny writes and keep a UTF-8 character from spanning more
    // than two of the chunks passed to V8.
    if (chunks_.empty() || chunks_.back().size() >= kMinScriptChunkBytes) {
      chunks_.emplace_back();
    }
    chunks_.back().insert(chunks_.back().end(), bytes, bytes + length);
    changed_.notify_one();
  }

  void Finish() {
    std::lock_guard lock(mutex_);
    closed_ = true;
    changed_.notify_one();
  }

  void Cancel() {
    std::lock_guard lock(mutex_);
    CancelLocked();
  }

  bool Complete(size_t length) {
    std::lock_guard lock(mutex_);
    return closed_ && !cancelled_ && length_ == length;
  }

  size_t Read(const uint8_t** out) {
    std::unique_lock lock(mutex_);
    changed_.wait(lock, [this] {
      return closed_ || (!chunks_.empty() && chunks_.front().size() >= kMinScriptChunkBytes);
    });
    if (chunks_.empty()) return 0;
    std::vector<uint8_t> chunk = std::move(chunks_.front());
    chunks_.pop_front();
    lock.unlock();
    auto bytes = new uint8_t[chunk.size()];
    std::copy(chunk.begin(), chunk.end(), bytes);
    *out = bytes;
    return chunk.size();
  }

 private:
  void CancelLocked() {
    cancelled_ = closed_ = true;
    chunks_.clear();
    changed_.notify_one();
  }

  std::mutex mutex_;
  std::condition_variable changed_;
  std::deque<std::vector<uint8_t>> chunks_;
  size_t length_ = 0;
  bool closed_ = false;
  bool cancelled_ = false;
};

class SourceStream final : public ExternalSourceStream {
 public:
  explicit SourceStream(std::shared_ptr<ScriptInput> input)
      : input_(std::move(input)) {}
  size_t GetMoreData(const uint8_t** out) override { return input_->Read(out); }

 private:
  std::shared_ptr<ScriptInput> input_;
};

// The prebuilt archive uses Chromium's std::__Cr::unique_ptr. Match the
// constructor symbol and parameter ABI when compiling with host C++ headers.
#if defined(MOLI_V8_CUSTOM_LIBCXX) && \
    (defined(_MSC_VER) || !defined(_LIBCPP_ABI_ENABLE_UNIQUE_PTR_TRIVIAL_ABI))
#if defined(_MSC_VER)
// Both Windows archives pass this nontrivial parameter indirectly. The
// constructor moves out of the pointer-sized argument and clears it.
extern "C" StreamedSource* ConstructStreamedSource(
    StreamedSource*, ExternalSourceStream**, StreamedSource::Encoding)
    __asm__("??0StreamedSource@ScriptCompiler@v8@@QEAA@"
            "V?$unique_ptr@VExternalSourceStream@ScriptCompiler@v8@@"
            "U?$default_delete@VExternalSourceStream@ScriptCompiler@v8@@"
            "@__Cr@std@@@__Cr@std@@W4Encoding@012@@Z");
#else
// Chromium's Itanium ABI passes a trivial-ABI unique_ptr in a register.
#if defined(__APPLE__)
#define MOLI_V8_SYMBOL_PREFIX "_"
#else
#define MOLI_V8_SYMBOL_PREFIX ""
#endif
extern "C" void ConstructStreamedSource(
    StreamedSource*, ExternalSourceStream*, StreamedSource::Encoding)
    __asm__(MOLI_V8_SYMBOL_PREFIX
            "_ZN2v814ScriptCompiler14StreamedSourceC1ENSt4__Cr10unique_ptrINS0_"
            "20ExternalSourceStreamENS2_14default_deleteIS4_EEEENS1_8EncodingE");
#endif
#endif

std::unique_ptr<StreamedSource> NewStreamedSource(
    std::unique_ptr<ExternalSourceStream> stream) {
#if defined(MOLI_V8_CUSTOM_LIBCXX) && \
    (defined(_MSC_VER) || !defined(_LIBCPP_ABI_ENABLE_UNIQUE_PTR_TRIVIAL_ABI))
  struct ArchiveLayout {
    void* impl;
    v8::ScriptCompiler::CompilationDetails details;
  };
  static_assert(sizeof(StreamedSource) == sizeof(ArchiveLayout));
  static_assert(alignof(StreamedSource) == alignof(ArchiveLayout));
  auto* result =
      static_cast<StreamedSource*>(::operator new(sizeof(StreamedSource)));
  auto* source = stream.release();
#if defined(_MSC_VER)
  ConstructStreamedSource(result, &source, StreamedSource::UTF8);
#else
  ConstructStreamedSource(result, source, StreamedSource::UTF8);
#endif
  return std::unique_ptr<StreamedSource>(result);
#else
  return std::make_unique<StreamedSource>(std::move(stream), StreamedSource::UTF8);
#endif
}

struct StreamingScript {
  std::unique_ptr<StreamedSource> source;
  std::unique_ptr<v8::ScriptCompiler::ScriptStreamingTask> task;
};
using InputHandle = std::shared_ptr<ScriptInput>;
}  // namespace

extern "C" {
InputHandle* v8__ScriptStreamInput__new() {
  return new InputHandle(std::make_shared<ScriptInput>());
}
void v8__ScriptStreamInput__delete(InputHandle* input) { delete input; }
void v8__ScriptStreamInput__push(InputHandle* input, const uint8_t* bytes,
                                size_t length) {
  (*input)->Push(bytes, length);
}
void v8__ScriptStreamInput__finish(InputHandle* input) { (*input)->Finish(); }
void v8__ScriptStreamInput__cancel(InputHandle* input) { (*input)->Cancel(); }
bool v8__ScriptStreamInput__complete(InputHandle* input, size_t length) {
  return (*input)->Complete(length);
}

StreamingScript* v8__StreamingScript__start(v8::Isolate* isolate,
                                           InputHandle* input) {
  auto source = NewStreamedSource(std::make_unique<SourceStream>(*input));
  std::unique_ptr<v8::ScriptCompiler::ScriptStreamingTask> task(
      v8::ScriptCompiler::StartStreaming(isolate, source.get()));
  if (!task) return nullptr;
  return new StreamingScript{std::move(source), std::move(task)};
}
void v8__StreamingScript__run(StreamingScript* script) {
  script->task->Run();
  script->task.reset();
}
const v8::Script* v8__StreamingScript__compile(
    StreamingScript* script, const v8::Context* context,
    const v8::String* source, const v8::ScriptOrigin* origin) {
  return maybe_local_to_ptr(v8::ScriptCompiler::Compile(
      ptr_to_local(context), script->source.get(), ptr_to_local(source), *origin));
}
void v8__StreamingScript__delete(StreamingScript* script) { delete script; }
}  // extern "C"
