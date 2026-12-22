use crate::util::v8str;

use super::super::{BODY_LEGACY_PROTOTYPE_ACCESSORS, InstanceCleanup};

pub(in crate::native_bridge) fn install_specialized_instance_properties<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    cleanup: InstanceCleanup,
) {
    // All removals depend on the native interface, never the individual node.
    let names: &[&'static str] = match cleanup {
        InstanceCleanup::None => return,
        InstanceCleanup::HtmlBody => BODY_LEGACY_PROTOTYPE_ACCESSORS,
        InstanceCleanup::SvgGeometry => &["pathLength"],
        InstanceCleanup::SvgRect => &[
            "x",
            "y",
            "width",
            "height",
            "rx",
            "ry",
            "transform",
            "pathLength",
        ],
        InstanceCleanup::SvgTextPositioning => &["x", "y", "dx", "dy", "rotate"],
        InstanceCleanup::SvgPattern => &["patternTransform"],
        InstanceCleanup::SvgGradient => &["gradientTransform"],
    };
    for name in names {
        let _ = wrapper.delete(scope, v8str(scope, name).into());
    }
}
