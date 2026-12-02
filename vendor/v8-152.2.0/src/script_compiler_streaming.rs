// Copyright 2026 the Moli authors. MIT license.

use std::ffi::c_void;
use std::ptr::NonNull;

use crate::isolate::RealIsolate;
use crate::scope::PinScope;
use crate::{Context, Isolate, Local, Script, ScriptOrigin, String};

unsafe extern "C" {
  fn v8__ScriptStreamInput__new() -> *mut c_void;
  fn v8__ScriptStreamInput__delete(input: *mut c_void);
  fn v8__ScriptStreamInput__push(
    input: *mut c_void,
    bytes: *const u8,
    length: usize,
  );
  fn v8__ScriptStreamInput__finish(input: *mut c_void);
  fn v8__ScriptStreamInput__cancel(input: *mut c_void);
  fn v8__ScriptStreamInput__complete(input: *mut c_void, length: usize) -> bool;

  fn v8__StreamingScript__start(
    isolate: *mut RealIsolate,
    input: *mut c_void,
  ) -> *mut c_void;
  fn v8__StreamingScript__run(script: *mut c_void);
  fn v8__StreamingScript__compile(
    script: *mut c_void,
    context: *const Context,
    source: *const String,
    origin: *const ScriptOrigin,
  ) -> *const Script;
  fn v8__StreamingScript__delete(script: *mut c_void);
}

/// UTF-8 input for a classic script's background parser.
#[derive(Debug)]
pub struct ScriptStreamInput(NonNull<c_void>);

// The native input owns a mutex-protected byte queue without an isolate.
unsafe impl Send for ScriptStreamInput {}
unsafe impl Sync for ScriptStreamInput {}

impl Default for ScriptStreamInput {
  fn default() -> Self {
    Self(
      NonNull::new(unsafe { v8__ScriptStreamInput__new() })
        .expect("script stream input allocation"),
    )
  }
}

impl ScriptStreamInput {
  pub fn push(&self, bytes: &[u8]) {
    unsafe {
      v8__ScriptStreamInput__push(self.0.as_ptr(), bytes.as_ptr(), bytes.len());
    }
  }

  pub fn finish(&self) {
    unsafe { v8__ScriptStreamInput__finish(self.0.as_ptr()) }
  }

  pub fn cancel(&self) {
    unsafe { v8__ScriptStreamInput__cancel(self.0.as_ptr()) }
  }

  pub fn is_complete(&self, bytes: usize) -> bool {
    unsafe { v8__ScriptStreamInput__complete(self.0.as_ptr(), bytes) }
  }
}

impl Drop for ScriptStreamInput {
  fn drop(&mut self) {
    unsafe { v8__ScriptStreamInput__delete(self.0.as_ptr()) }
  }
}

/// One classic script streamed in an existing isolate.
#[derive(Debug)]
pub struct StreamingScript(NonNull<c_void>);

// V8 runs the parsing task on a worker. The owner retains the isolate and
// only compiles after that worker gives back exclusive access to the source.
unsafe impl Send for StreamingScript {}

impl StreamingScript {
  /// # Safety
  ///
  /// The caller must keep the isolate alive until this source and its
  /// background task have both been dropped.
  pub unsafe fn start(
    isolate: &mut Isolate,
    input: &ScriptStreamInput,
  ) -> Option<Self> {
    NonNull::new(unsafe {
      v8__StreamingScript__start(isolate.as_real_ptr(), input.0.as_ptr())
    })
    .map(Self)
  }

  /// # Safety
  ///
  /// Call once on a background thread. The stream input must eventually
  /// finish or cancel so V8 can leave its read loop.
  pub unsafe fn run(&mut self) {
    unsafe { v8__StreamingScript__run(self.0.as_ptr()) }
  }

  /// # Safety
  ///
  /// The task must have returned, the scope must belong to the originating
  /// isolate, and the full source must exactly match the complete UTF-8 input.
  /// A source may be compiled only once.
  pub unsafe fn compile<'s>(
    self,
    scope: &PinScope<'s, '_>,
    source: Local<'s, String>,
    origin: &ScriptOrigin,
  ) -> Option<Local<'s, Script>> {
    unsafe {
      scope.cast_local(|sd| {
        v8__StreamingScript__compile(
          self.0.as_ptr(),
          sd.get_current_context(),
          &*source,
          origin,
        )
      })
    }
  }
}

impl Drop for StreamingScript {
  fn drop(&mut self) {
    unsafe { v8__StreamingScript__delete(self.0.as_ptr()) }
  }
}
