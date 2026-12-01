use super::{callbacks, invoke_and_report, state::*};

#[derive(Clone, Copy)]
pub(super) enum Notification<'s> {
    Next(v8::Local<'s, v8::Value>),
    Error(v8::Local<'s, v8::Value>),
    Complete,
}

pub(super) fn notify<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observer: v8::Local<'s, v8::Object>,
    notification: Notification<'s>,
) {
    match notification {
        Notification::Next(value) => {
            if let Some(callback) = object_slot(scope, observer, NEXT) {
                invoke_and_report(scope, callback, &[value]);
            }
        }
        Notification::Error(error) => {
            if let Some(callback) = object_slot(scope, observer, ERROR) {
                invoke_and_report(scope, callback, &[error]);
            } else {
                callbacks::report_default_error(scope, error);
            }
        }
        Notification::Complete => {
            if let Some(callback) = object_slot(scope, observer, COMPLETE) {
                invoke_and_report(scope, callback, &[]);
            }
        }
    }
}
