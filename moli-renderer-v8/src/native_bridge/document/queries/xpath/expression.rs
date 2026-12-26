use std::rc::Rc;

use moli_webapi_declare::WebApiObject;
use moli_xpath::Expression;

use crate::{native_value_slot::NativeValueSlot, web_api_interfaces};

const EXPRESSION: NativeValueSlot<Rc<Expression>> = NativeValueSlot::new("__moliXPathExpressionId");

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::XPathExpression)]
struct XPathExpressionDeclaration {}

pub(super) fn new_xpath_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    expression: Expression,
) -> Option<v8::Local<'s, v8::Object>> {
    let object = XPathExpressionDeclaration::new().bind(scope).ok()?;
    EXPRESSION.set(scope, object, Rc::new(expression));
    Some(object)
}

pub(super) fn expression_for_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<Rc<Expression>> {
    EXPRESSION.get(scope, object)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_xpath_lifetime_follows_wrapper_gc_and_isolate_teardown() {
        moli_v8_test_util::ensure_v8();
        for collect in [true, false] {
            let weak_expression = {
                let mut isolate = v8::Isolate::new(Default::default());
                let (wrapper, weak_expression) = {
                    let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
                    let scope = &mut scope.init();
                    let context = v8::Context::new(scope, Default::default());
                    let scope = &mut v8::ContextScope::new(scope, context);
                    let object = v8::Object::new(scope);
                    EXPRESSION.set(scope, object, Rc::new(Expression::ContextItem));
                    let expression = expression_for_receiver(scope, object).expect("stored AST");
                    (v8::Global::new(scope, object), Rc::downgrade(&expression))
                };
                isolate.low_memory_notification();
                assert!(
                    weak_expression.upgrade().is_some(),
                    "live wrapper retains AST"
                );
                drop(wrapper);
                if collect {
                    isolate.low_memory_notification();
                    assert!(weak_expression.upgrade().is_none(), "GC releases AST");
                }
                weak_expression
            };
            assert!(
                weak_expression.upgrade().is_none(),
                "isolate teardown releases AST"
            );
        }
    }
}
