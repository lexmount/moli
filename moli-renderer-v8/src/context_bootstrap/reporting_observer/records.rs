//! Chromium's legacy Report surface has a shared prototype without a global
//! constructor. The stored payload remains an immutable native JSON snapshot.
use super::*;

const REPORT_PROTOTYPE: &str = "__moliReportingReportPrototype";
const REPORT_URL: &str = "__moliReportingReportUrl";
const REPORT_BODY: &str = "__moliReportingReportBody";
const BODY_JSON: &str = "__moliReportingBodyJson";
const BODY_FIELDS: &str = "__moliReportingBodyFields";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Report)]
struct ReportDeclaration<'s> {
    #[webapi(prototype)]
    prototype: v8::Local<'s, v8::Object>,
    #[webapi(slot = BODY_JSON)]
    body_snapshot: v8::Local<'s, v8::String>,
    #[webapi(slot = REPORT_TYPE)]
    kind: v8::Local<'s, v8::Value>,
    #[webapi(slot = REPORT_URL)]
    url: v8::Local<'s, v8::Value>,
    #[webapi(slot = REPORT_BODY)]
    body: v8::Local<'s, v8::Value>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::ReportBody)]
struct ReportBodyDeclaration<'s> {
    #[webapi(slot = BODY_JSON)]
    snapshot: v8::Local<'s, v8::String>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSPViolationReportBody)]
struct CspViolationReportBodyDeclaration<'s> {
    #[webapi(slot = BODY_JSON)]
    snapshot: v8::Local<'s, v8::String>,
    #[webapi(slot = BODY_FIELDS)]
    fields: v8::Local<'s, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::PermissionsPolicyViolationReportBody)]
struct PermissionsPolicyViolationReportBodyDeclaration<'s> {
    #[webapi(slot = BODY_JSON)]
    snapshot: v8::Local<'s, v8::String>,
    #[webapi(slot = BODY_FIELDS)]
    fields: v8::Local<'s, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::Report,
    enumerable,
    prototype_to_string_tag = "Report"
)]
struct ReportPrototypeDeclaration {
    #[webapi(accessor_property = "type", resolved_getter = slot_getter, data = v8_string(scope, REPORT_TYPE).unwrap())]
    kind: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8_string(scope, REPORT_URL).unwrap())]
    url: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8_string(scope, REPORT_BODY).unwrap())]
    body: (),
    #[webapi(method = "toJSON", length = 0, resolved_callback = report_to_json)]
    to_json: (),
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable, no_dynamic_constructor)]
struct ReportSnapshotDeclaration<'s> {
    r#type: v8::Local<'s, v8::Value>,
    url: v8::Local<'s, v8::Value>,
    body: v8::Local<'s, v8::Value>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ReportBody, enumerable, signature)]
struct ReportBodyPrototypeDeclaration {
    #[webapi(method = "toJSON", length = 0, callback = body_to_json)]
    to_json: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSPViolationReportBody, enumerable, signature)]
struct CspViolationReportBodyPrototypeDeclaration {
    #[webapi(accessor_property = "documentURL", resolved_getter = body_attribute, data = crate::util::v8str(scope, "documentURL"))]
    document_url: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "referrer"))]
    referrer: (),
    #[webapi(accessor_property = "blockedURL", resolved_getter = body_attribute, data = crate::util::v8str(scope, "blockedURL"))]
    blocked_url: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "effectiveDirective"))]
    effective_directive: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "originalPolicy"))]
    original_policy: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "sourceFile"))]
    source_file: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "sample"))]
    sample: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "disposition"))]
    disposition: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "statusCode"))]
    status_code: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "lineNumber"))]
    line_number: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "columnNumber"))]
    column_number: (),
    #[webapi(method = "toJSON", length = 0, callback = body_to_json)]
    to_json: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::PermissionsPolicyViolationReportBody, enumerable, signature)]
struct PermissionsPolicyViolationReportBodyPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "featureId"))]
    feature_id: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "sourceFile"))]
    source_file: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "lineNumber"))]
    line_number: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "columnNumber"))]
    column_number: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "disposition"))]
    disposition: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "allowAttribute"))]
    allow_attribute: (),
    #[webapi(accessor_property, resolved_getter = body_attribute, data = crate::util::v8str(scope, "srcAttribute"))]
    src_attribute: (),
    #[webapi(method = "toJSON", length = 0, callback = body_to_json)]
    to_json: (),
}

pub(in crate::context_bootstrap) fn install_body_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface: &str,
) {
    let proto = template.prototype_template(scope);
    match interface {
        "ReportBody" => ReportBodyPrototypeDeclaration::initialize_prototype_template(scope, proto),
        "CSPViolationReportBody" => {
            CspViolationReportBodyPrototypeDeclaration::initialize_prototype_template(scope, proto);
        }
        "PermissionsPolicyViolationReportBody" => {
            PermissionsPolicyViolationReportBodyPrototypeDeclaration::initialize_prototype_template(
                scope, proto,
            );
        }
        _ => unreachable!("unknown report body interface"),
    }
}

pub(super) fn create_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    report: &BufferedReport,
) -> v8::Local<'s, v8::Object> {
    let record = crate::util::new_null_prototype_object(scope);
    let kind = v8_string(scope, &report.kind).expect("report type should allocate");
    let url = v8_string(scope, &report.url).expect("report URL should allocate");
    let body = v8_string(scope, &report.body_json).expect("report body should allocate");
    set_private_value(scope, record, REPORT_TYPE, kind.into());
    set_private_value(scope, record, REPORT_URL, url.into());
    set_private_value(scope, record, BODY_JSON, body.into());
    record
}

fn report_prototype<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    let global = scope.get_current_context().global(scope);
    if let Some(value) = get_private_value(scope, global, REPORT_PROTOTYPE) {
        return v8::Local::<v8::Object>::try_from(value).expect("Report prototype is an object");
    }
    let template = v8::ObjectTemplate::new(scope);
    ReportPrototypeDeclaration::initialize_prototype_template(scope, template);
    let prototype = template
        .new_instance(scope)
        .expect("Report prototype should allocate");
    set_private_value(scope, global, REPORT_PROTOTYPE, prototype.into());
    prototype
}

fn snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> v8::Local<'s, v8::Value> {
    let json = v8::Local::<v8::String>::try_from(
        get_private_value(scope, object, slot).expect("native report snapshot"),
    )
    .expect("report snapshot is a string");
    v8::json::parse(scope, json).expect("native report JSON should parse")
}

pub(super) fn expose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    record: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let kind = get_private_value(scope, record, REPORT_TYPE).expect("native report type");
    let url = get_private_value(scope, record, REPORT_URL).expect("native report URL");
    let body_json = v8::Local::<v8::String>::try_from(
        get_private_value(scope, record, BODY_JSON).expect("native report body JSON"),
    )
    .expect("report body JSON is a string");
    let kind_name = kind.to_rust_string_lossy(scope);
    let body = match kind_name.as_str() {
        "csp-violation" => {
            let fields = v8::Local::<v8::Object>::try_from(snapshot(scope, record, BODY_JSON))
                .expect("CSP violation fields are a dictionary");
            CspViolationReportBodyDeclaration::new(body_json, fields)
                .bind(scope)
                .expect("native CSPViolationReportBody should bind")
                .into()
        }
        "permissions-policy-violation" => {
            let fields = v8::Local::<v8::Object>::try_from(snapshot(scope, record, BODY_JSON))
                .expect("permissions policy violation fields are a dictionary");
            PermissionsPolicyViolationReportBodyDeclaration::new(body_json, fields)
                .bind(scope)
                .expect("native PermissionsPolicyViolationReportBody should bind")
                .into()
        }
        "coep" | "dip" => ReportBodyDeclaration::new(body_json)
            .bind(scope)
            .expect("native ReportBody should bind")
            .into(),
        // Synthetic diagnostic report families have arbitrary dictionary data;
        // keep those payloads as independent ordinary records for each consumer.
        _ => snapshot(scope, record, BODY_JSON),
    };
    let prototype = report_prototype(scope);
    let object = web_api_interfaces::Report::DESCRIPTOR
        .new_private_instance(scope)
        .expect("native Report should allocate");
    // Report has no global constructor. Initialize the explicit prototype
    // directly instead of resolving an author-defined global Report property.
    ReportDeclaration::new(prototype, body_json, kind, url, body)
        .initialize(scope, object)
        .expect("native Report should initialize");
    object
}

fn slot_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    let slot = args.data().to_rust_string_lossy(scope);
    rv.set(get_private_value(scope, receiver, &slot).expect("native Report attribute"));
}

fn report_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = instance.target();
    let kind = get_private_value(scope, receiver, REPORT_TYPE).expect("native Report type");
    let url = get_private_value(scope, receiver, REPORT_URL).expect("native Report URL");
    let body = snapshot(scope, receiver, BODY_JSON);
    let snapshot = ReportSnapshotDeclaration {
        r#type: kind,
        url,
        body,
    }
    .bind(scope)
    .expect("Report snapshot should bind");
    rv.set(snapshot.into());
}

fn body_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let receiver = args.this();
    rv.set(snapshot(scope, receiver, BODY_JSON));
}

fn body_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let receiver = instance.target();
    let fields = slot_object(scope, receiver, BODY_FIELDS);
    let key = v8::Local::<v8::Name>::try_from(args.data()).expect("CSP report field name");
    if let Some(value) = fields.get_real_named_property(scope, key) {
        rv.set(value);
    }
}
