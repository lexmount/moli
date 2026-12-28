// Keep the typed V8 callback specializations on the C++ side. The pinned
// Rust binding does not expose indexed indexOf or the boolean overload of
// PropertyCallbackInfo::ShouldThrowOnError.
#include "src/support.h"

extern "C" uint32_t moli_static_list_index_of(
    const v8::PropertyCallbackInfo<void>* info,
    const v8::Object* holder, const v8::Value* needle,
    uint32_t start, uint32_t end, uint32_t* actual_length);

extern "C" uint32_t moli_child_list_index_of(
    const v8::PropertyCallbackInfo<void>* info,
    const v8::Object* holder, const v8::Value* needle,
    uint32_t start, uint32_t end, uint32_t* actual_length);

extern "C" void moli_static_list_to_array(
    const v8::PropertyCallbackInfo<v8::Value>* info,
    const v8::Object* holder);

namespace {
void ToArray(const v8::PropertyCallbackInfo<v8::Value>& info) {
  moli_static_list_to_array(&info, *info.Holder());
}

uint32_t IndexOf(v8::Local<v8::Value> value, uint32_t start, uint32_t end,
                 uint32_t* actual_length,
                 const v8::PropertyCallbackInfo<void>& info) {
  return moli_static_list_index_of(&info, *info.Holder(), *value, start, end,
                                   actual_length);
}

uint32_t ChildIndexOf(v8::Local<v8::Value> value, uint32_t start, uint32_t end,
                      uint32_t* actual_length,
                      const v8::PropertyCallbackInfo<void>& info) {
  return moli_child_list_index_of(&info, *info.Holder(), *value, start, end,
                                  actual_length);
}

// Web IDL ignores non-throwing indexed writes to a readonly NodeList.
// Let V8 report strict assignment and throwing DefineOwnProperty failures.
v8::Intercepted Set(uint32_t, v8::Local<v8::Value>,
                    const v8::PropertyCallbackInfo<v8::Boolean>& info) {
  info.GetReturnValue().Set(!info.ShouldThrowOnError());
  return v8::Intercepted::kYes;
}

v8::Intercepted Define(uint32_t, const v8::PropertyDescriptor&,
                       const v8::PropertyCallbackInfo<v8::Boolean>& info) {
  info.GetReturnValue().Set(!info.ShouldThrowOnError());
  return v8::Intercepted::kYes;
}

}  // namespace

extern "C" void moli_install_static_list_handlers(
    const v8::ObjectTemplate* instance, bool iterable,
    v8::IndexedPropertyGetterCallback getter,
    v8::IndexedPropertyQueryCallback query,
    v8::IndexedPropertyDeleterCallback deleter,
    v8::IndexedPropertyEnumeratorCallback enumerator,
    v8::IndexedPropertyDescriptorCallback descriptor) {
  support::ptr_to_local(instance)->SetHandler(
      v8::IndexedPropertyHandlerConfiguration(
          getter, Set, query, deleter, enumerator, Define, descriptor, IndexOf,
          iterable ? ToArray : nullptr, v8::Local<v8::Value>(),
          v8::PropertyHandlerFlags::kNone));
}

// Only the two private child-list templates have this native binding.
// Keep live setters and definers distinct from the static NodeList handlers.
extern "C" void moli_install_child_list_handlers(
    const v8::ObjectTemplate* instance,
    v8::IndexedPropertyGetterCallback getter,
    v8::IndexedPropertySetterCallback setter,
    v8::IndexedPropertyQueryCallback query,
    v8::IndexedPropertyDeleterCallback deleter,
    v8::IndexedPropertyEnumeratorCallback enumerator,
    v8::IndexedPropertyDefinerCallback definer,
    v8::IndexedPropertyDescriptorCallback descriptor) {
  support::ptr_to_local(instance)->SetHandler(
      v8::IndexedPropertyHandlerConfiguration(
          getter, setter, query, deleter, enumerator, definer, descriptor,
          ChildIndexOf, v8::Local<v8::Value>(), v8::PropertyHandlerFlags::kNone));
}
