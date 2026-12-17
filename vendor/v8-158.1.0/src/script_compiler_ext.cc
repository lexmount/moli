// Copyright 2026 the Moli authors. MIT license.

#include "v8.h"

extern "C" int v8__ScriptCompiler__Source__GetCompilationDetails(
    const v8::ScriptCompiler::Source& source, int64_t* foreground_us,
    int64_t* background_us) {
  const auto& details = source.GetCompilationDetails();
  *foreground_us = details.foreground_time_in_microseconds;
  *background_us = details.background_time_in_microseconds;
  return static_cast<int>(details.in_memory_cache_result);
}
