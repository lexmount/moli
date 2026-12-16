// Copyright 2026 the Moli authors. MIT license.

#include "support.h"
#include "v8.h"

using namespace support;

extern "C" {

const v8::Value* v8__Module__GetResourceName(const v8::Module& self) {
  return local_to_ptr(self.GetResourceName());
}

}  // extern "C"
