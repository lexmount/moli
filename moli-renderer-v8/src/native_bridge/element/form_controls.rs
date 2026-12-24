use super::*;

pub(super) fn install_form_control_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    interface_name: &str,
) {
    // A shared implementation still belongs to a specific interface. Let
    // the derive check that interface before the callback converts arguments.
    macro_rules! members {
        ($($owner:ident)|+ => $fields:tt) => {
            match interface_name {
                $(stringify!($owner) => {
                    #[derive(WebApiFunctionTemplate)]
                    #[webapi(interface = web_api_interfaces::$owner, enumerable, signature)]
                    struct Members $fields
                    Members::initialize_prototype_template(scope, prototype);
                })+
                _ => {}
            }
        };
    }

    members! {
        HTMLButtonElement | HTMLFieldSetElement | HTMLRangeGroupElement | HTMLInputElement
        | HTMLObjectElement | HTMLOutputElement | HTMLSelectElement | HTMLTextAreaElement => {
            #[webapi(accessor_property, getter = form_associated_form_getter_function)]
            form: (),
        }
    }
    members! {
        HTMLButtonElement | HTMLInputElement | HTMLMeterElement | HTMLOutputElement
        | HTMLProgressElement | HTMLSelectElement | HTMLTextAreaElement => {
            #[webapi(accessor_property, getter = control_labels_getter_function)]
            labels: (),
        }
    }
    members! {
        HTMLInputElement | HTMLTextAreaElement => {
            #[webapi(method, length = 2, callback = text_control_set_selection_range_callback)]
            set_selection_range: (),
            #[webapi(method, length = 1, callback = text_control_set_range_text_callback)]
            set_range_text: (),
            #[webapi(method, length = 0, callback = text_control_select_callback)]
            select: (),
            #[webapi(
                accessor_property,
                getter = text_control_selection_start_getter_function,
                setter = text_control_selection_start_setter_function
            )]
            selection_start: (),
            #[webapi(
                accessor_property,
                getter = text_control_selection_end_getter_function,
                setter = text_control_selection_end_setter_function
            )]
            selection_end: (),
            #[webapi(
                accessor_property,
                getter = text_control_selection_direction_getter_function,
                setter = text_control_selection_direction_setter_function
            )]
            selection_direction: (),
        }
    }
    members! {
        HTMLButtonElement | HTMLFieldSetElement | HTMLRangeGroupElement | HTMLInputElement
        | HTMLObjectElement | HTMLOutputElement | HTMLSelectElement | HTMLTextAreaElement => {
            #[webapi(accessor_property, getter = control_validity_getter_function)]
            validity: (),
            #[webapi(accessor_property, getter = control_validation_message_getter_function)]
            validation_message: (),
            #[webapi(accessor_property, getter = control_will_validate_getter_function)]
            will_validate: (),
            #[webapi(method, length = 0, callback = control_check_validity_callback)]
            check_validity: (),
            #[webapi(method, length = 0, callback = control_report_validity_callback)]
            report_validity: (),
            #[webapi(method, length = 1, callback = control_set_custom_validity_callback)]
            set_custom_validity: (),
        }
    }
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLFieldSetElement, enumerable, signature)]
pub(super) struct HtmlFieldSetElementPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = fieldset_disabled_getter_function,
        setter = fieldset_disabled_setter_function
    )]
    disabled: (),
    #[webapi(accessor_property = "type", getter = fieldset_type_getter_function)]
    type_: (),
    #[webapi(accessor_property, getter = fieldset_elements_getter_function)]
    elements: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLRangeGroupElement, enumerable)]
pub(super) struct HtmlRangeGroupElementPrototypeDeclaration {
    #[webapi(accessor_property, getter = reflected_disabled_getter, setter = reflected_disabled_setter)]
    disabled: (),
    #[webapi(accessor_property = "type", getter = range_group_type_getter)]
    type_: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::RangeGroupMin
    )]
    min: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::RangeGroupMax
    )]
    max: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::RangeGroupStepBetween
    )]
    step_between: (),
}

fn range_group_type_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set(v8str(scope, "rangegroup").into());
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLDataListElement, enumerable, signature)]
pub(super) struct HtmlDataListElementPrototypeDeclaration {
    #[webapi(accessor_property, getter = datalist_options_getter_function)]
    options: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLLegendElement, enumerable, signature)]
pub(super) struct HtmlLegendElementPrototypeDeclaration {
    #[webapi(accessor_property, getter = legend_form_getter_function)]
    form: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLButtonElement, enumerable, signature)]
pub(super) struct HtmlButtonElementValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = button_command_getter_function,
        setter = button_command_setter_function
    )]
    command: (),
    #[webapi(
        accessor_property,
        getter = button_disabled_getter_function,
        setter = button_disabled_setter_function
    )]
    disabled: (),
    #[webapi(
        accessor_property,
        getter = button_form_action_getter_function,
        setter = button_form_action_setter_function
    )]
    form_action: (),
    #[webapi(
        accessor_property,
        getter = button_form_enctype_getter_function,
        setter = button_form_enctype_setter_function
    )]
    form_enctype: (),
    #[webapi(
        accessor_property,
        getter = button_form_method_getter_function,
        setter = button_form_method_setter_function
    )]
    form_method: (),
    #[webapi(
        accessor_property,
        getter = button_form_no_validate_getter_function,
        setter = button_form_no_validate_setter_function
    )]
    form_no_validate: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::ButtonFormTarget
    )]
    form_target: (),
    #[webapi(
        accessor_property = "type",
        getter = button_type_getter_function,
        setter = button_type_setter_function
    )]
    type_: (),
    #[webapi(
        accessor_property,
        getter = button_command_for_element_getter_function,
        setter = button_command_for_element_setter_function
    )]
    command_for_element: (),
    #[webapi(
        accessor_property,
        getter = popover_target_element_getter_function,
        setter = popover_target_element_setter_function,
        setter_data = ElementReflectionInterface::HtmlButtonElement
    )]
    popover_target_element: (),
    #[webapi(
        accessor_property,
        getter = popover_target_action_getter_function,
        setter = popover_target_action_setter_function,
        setter_data = ElementReflectionInterface::HtmlButtonElement
    )]
    popover_target_action: (),
    #[webapi(
        accessor_property,
        getter = interest_for_element_getter_function,
        setter = interest_for_element_setter_function
    )]
    interest_for_element: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::ButtonValue
    )]
    value: (),
}

fn input_incremental_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    reflection::boolean_attribute_property_getter_from_object_or_detached(
        scope,
        instance.target(),
        "incremental",
        rv,
    );
}

fn input_incremental_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    reflection::set_boolean_attribute_property_on_object_or_detached(
        scope,
        instance.target(),
        "incremental",
        args.get(0),
    );
    rv.set_undefined();
}

macro_rules! checkable_menu_item {
    ($name:ident, $interface:ident) => {
        #[derive(WebApiFunctionTemplate)]
        #[webapi(interface = web_api_interfaces::$interface, enumerable)]
        pub(super) struct $name {
            #[webapi(accessor_property, getter = reflected_disabled_getter, setter = reflected_disabled_setter)]
            disabled: (),
            #[webapi(accessor_property, getter = menu_item_default_checked_getter, setter = menu_item_default_checked_setter)]
            default_checked: (),
            #[webapi(accessor_property, getter = input_checked_getter_function, setter = input_checked_setter_function)]
            checked: (),
        }
    };
}
checkable_menu_item!(
    HtmlMenuItemCheckboxElementPrototypeDeclaration,
    HTMLMenuItemCheckboxElement
);
checkable_menu_item!(
    HtmlMenuItemRadioElementPrototypeDeclaration,
    HTMLMenuItemRadioElement
);

fn reflected_disabled_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    boolean_attribute_property_getter_from_object_or_detached(scope, args.this(), "disabled", rv);
}

fn reflected_disabled_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_boolean_attribute_property_on_object_or_detached(
        scope,
        args.this(),
        "disabled",
        args.get(0),
    );
}

fn menu_item_default_checked_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    boolean_attribute_property_getter_from_object_or_detached(
        scope,
        args.this(),
        "defaultchecked",
        rv,
    );
}

fn menu_item_default_checked_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_boolean_attribute_property_on_object_or_detached(
        scope,
        args.this(),
        "defaultchecked",
        args.get(0),
    );
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLInputElement, enumerable, signature)]
pub(super) struct HtmlInputElementValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = input_accept_getter_function,
        setter = input_accept_setter_function
    )]
    accept: (),
    #[webapi(accessor_property, getter = input_alpha_getter, setter = input_alpha_setter)]
    alpha: (),
    #[webapi(
        accessor_property,
        getter = input_alt_getter_function,
        setter = input_alt_setter_function
    )]
    alt: (),
    #[webapi(
        accessor_property = "colorSpace",
        getter = input_color_space_getter,
        setter = input_color_space_setter
    )]
    color_space: (),
    #[webapi(
        accessor_property,
        getter = input_default_checked_getter_function,
        setter = input_default_checked_setter_function
    )]
    default_checked: (),
    #[webapi(
        accessor_property,
        getter = input_default_indeterminate_getter,
        setter = input_default_indeterminate_setter
    )]
    default_indeterminate: (),
    #[webapi(
        accessor_property,
        getter = input_default_value_getter_function,
        setter = input_default_value_setter_function
    )]
    default_value: (),
    #[webapi(
        accessor_property,
        getter = input_disabled_getter_function,
        setter = input_disabled_setter_function
    )]
    disabled: (),
    #[webapi(
        accessor_property,
        getter = input_dir_name_getter_function,
        setter = input_dir_name_setter_function
    )]
    dir_name: (),
    #[webapi(
        accessor_property,
        getter = input_files_getter_function,
        setter = input_files_setter_function
    )]
    files: (),
    #[webapi(
        accessor_property,
        getter = input_form_action_getter_function,
        setter = input_form_action_setter_function
    )]
    form_action: (),
    #[webapi(
        accessor_property,
        getter = input_form_enctype_getter_function,
        setter = input_form_enctype_setter_function
    )]
    form_enctype: (),
    #[webapi(
        accessor_property,
        getter = input_form_method_getter_function,
        setter = input_form_method_setter_function
    )]
    form_method: (),
    #[webapi(
        accessor_property,
        getter = input_form_no_validate_getter_function,
        setter = input_form_no_validate_setter_function
    )]
    form_no_validate: (),
    #[webapi(
        accessor_property,
        getter = dom_string_reflection_getter_function,
        setter = dom_string_reflection_setter_function,
        data = DomStringReflection::InputFormTarget
    )]
    form_target: (),
    #[webapi(
        accessor_property,
        getter = input_height_getter_function,
        setter = input_height_setter_function
    )]
    height: (),
    #[webapi(
        accessor_property,
        getter = html_hspace_getter_function,
        setter = unsigned_long_reflection_setter_function,
        setter_data = UnsignedLongReflection::InputHspace
    )]
    hspace: (),
    #[webapi(accessor_property, getter = input_list_getter_function)]
    list: (),
    #[webapi(
        accessor_property,
        getter = input_max_length_getter_function,
        setter = input_max_length_setter_function
    )]
    max_length: (),
    #[webapi(
        accessor_property,
        getter = input_max_getter_function,
        setter = input_max_setter_function
    )]
    max: (),
    #[webapi(
        accessor_property,
        getter = input_min_length_getter_function,
        setter = input_min_length_setter_function
    )]
    min_length: (),
    #[webapi(
        accessor_property,
        getter = input_min_getter_function,
        setter = input_min_setter_function
    )]
    min: (),
    #[webapi(
        accessor_property,
        getter = input_multiple_getter_function,
        setter = input_multiple_setter_function
    )]
    multiple: (),
    #[webapi(
        accessor_property = "incremental",
        resolved_getter = input_incremental_getter,
        resolved_setter = input_incremental_setter
    )]
    incremental: (),
    #[webapi(
        accessor_property,
        getter = input_webkitdirectory_getter_function,
        setter = input_webkitdirectory_setter_function
    )]
    webkitdirectory: (),
    #[webapi(
        accessor_property,
        getter = input_pattern_getter_function,
        setter = input_pattern_setter_function
    )]
    pattern: (),
    #[webapi(
        accessor_property,
        getter = input_placeholder_getter_function,
        setter = input_placeholder_setter_function
    )]
    placeholder: (),
    #[webapi(
        accessor_property,
        getter = popover_target_element_getter_function,
        setter = popover_target_element_setter_function,
        setter_data = ElementReflectionInterface::HtmlInputElement
    )]
    popover_target_element: (),
    #[webapi(
        accessor_property,
        getter = popover_target_action_getter_function,
        setter = popover_target_action_setter_function,
        setter_data = ElementReflectionInterface::HtmlInputElement
    )]
    popover_target_action: (),
    #[webapi(
        accessor_property,
        getter = input_read_only_getter_function,
        setter = input_read_only_setter_function
    )]
    read_only: (),
    #[webapi(
        accessor_property,
        getter = input_required_getter_function,
        setter = input_required_setter_function
    )]
    required: (),
    #[webapi(
        accessor_property,
        getter = input_size_getter_function,
        setter = input_size_setter_function
    )]
    size: (),
    #[webapi(
        accessor_property,
        getter = generic_src_getter_function,
        setter = input_src_setter_function
    )]
    src: (),
    #[webapi(
        accessor_property = "useMap",
        getter = html_use_map_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::InputUseMap
    )]
    use_map: (),
    #[webapi(
        accessor_property,
        getter = input_step_getter_function,
        setter = input_step_setter_function
    )]
    step: (),
    #[webapi(accessor_property, getter = input_switch_getter, setter = input_switch_setter)]
    switch: (),
    #[webapi(
        accessor_property = "type",
        getter = input_type_getter_function,
        setter = input_type_setter_function
    )]
    type_: (),
    #[webapi(
        accessor_property,
        getter = input_value_as_date_getter_function,
        setter = input_value_as_date_setter_function
    )]
    value_as_date: (),
    #[webapi(
        accessor_property,
        getter = input_value_as_number_getter_function,
        setter = input_value_as_number_setter_function
    )]
    value_as_number: (),
    #[webapi(
        accessor_property,
        getter = input_value_getter_function,
        setter = input_value_setter_function
    )]
    value: (),
    #[webapi(
        accessor_property,
        getter = html_vspace_getter_function,
        setter = unsigned_long_reflection_setter_function,
        setter_data = UnsignedLongReflection::InputVspace
    )]
    vspace: (),
    #[webapi(
        accessor_property,
        getter = input_width_getter_function,
        setter = input_width_setter_function
    )]
    width: (),
    #[webapi(
        accessor_property,
        getter = input_checked_getter_function,
        setter = input_checked_setter_function
    )]
    checked: (),
    #[webapi(
        accessor_property,
        getter = input_indeterminate_getter_function,
        setter = input_indeterminate_setter_function
    )]
    indeterminate: (),
}

fn input_alpha_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    boolean_attribute_property_getter_from_object_or_detached(scope, args.this(), "alpha", rv);
}

fn input_alpha_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_boolean_attribute_property_on_object_or_detached(scope, args.this(), "alpha", args.get(0));
}

fn input_switch_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    boolean_attribute_property_getter_from_object_or_detached(scope, args.this(), "switch", rv);
}

fn input_switch_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_boolean_attribute_property_on_object_or_detached(scope, args.this(), "switch", args.get(0));
}

fn input_color_space_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok((runtime_ptr, handle)) =
        node_runtime_and_handle_from_object_or_detached(scope, args.this())
    else {
        return;
    };
    let attribute = reflected_attribute(unsafe { &*runtime_ptr }, handle, "colorspace");
    let space = moli_css_parse::ColorWellSpace::from_attribute(attribute.as_deref());
    rv.set(v8str(scope, space.keyword()).into());
}

fn input_color_space_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_dom_string_attribute_property_on_object(
        scope,
        args.this(),
        "colorspace",
        args.get(0),
        "HTMLInputElement",
        "colorSpace",
    );
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLOutputElement, enumerable, signature)]
pub(super) struct HtmlOutputElementValuePrototypeDeclaration {
    #[webapi(
        accessor_property = "htmlFor",
        getter = output_html_for_getter_function,
        setter = output_html_for_setter_function
    )]
    html_for: (),
    #[webapi(
        accessor_property,
        getter = output_default_value_getter_function,
        setter = output_default_value_setter_function
    )]
    default_value: (),
    #[webapi(
        accessor_property,
        getter = output_value_getter_function,
        setter = output_value_setter_function
    )]
    value: (),
    #[webapi(accessor_property = "type", getter = output_type_getter_function)]
    type_: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLMeterElement, enumerable, signature)]
pub(super) struct HtmlMeterElementPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = meter_value_getter_function,
        setter = meter_value_setter_function
    )]
    value: (),
    #[webapi(
        accessor_property,
        getter = meter_min_getter_function,
        setter = meter_min_setter_function
    )]
    min: (),
    #[webapi(
        accessor_property,
        getter = meter_max_getter_function,
        setter = meter_max_setter_function
    )]
    max: (),
    #[webapi(
        accessor_property,
        getter = meter_low_getter_function,
        setter = meter_low_setter_function
    )]
    low: (),
    #[webapi(
        accessor_property,
        getter = meter_high_getter_function,
        setter = meter_high_setter_function
    )]
    high: (),
    #[webapi(
        accessor_property,
        getter = meter_optimum_getter_function,
        setter = meter_optimum_setter_function
    )]
    optimum: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLProgressElement, enumerable, signature)]
pub(super) struct HtmlProgressElementPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = progress_value_getter_function,
        setter = progress_value_setter_function
    )]
    value: (),
    #[webapi(
        accessor_property,
        getter = progress_max_getter_function,
        setter = progress_max_setter_function
    )]
    max: (),
    #[webapi(accessor_property, getter = progress_position_getter_function)]
    position: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLTextAreaElement, enumerable, signature)]
pub(super) struct HtmlTextAreaElementValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = textarea_disabled_getter_function,
        setter = textarea_disabled_setter_function
    )]
    disabled: (),
    #[webapi(
        accessor_property,
        getter = textarea_dir_name_getter_function,
        setter = textarea_dir_name_setter_function
    )]
    dir_name: (),
    #[webapi(
        accessor_property,
        getter = textarea_max_length_getter_function,
        setter = textarea_max_length_setter_function
    )]
    max_length: (),
    #[webapi(
        accessor_property,
        getter = textarea_min_length_getter_function,
        setter = textarea_min_length_setter_function
    )]
    min_length: (),
    #[webapi(
        accessor_property,
        getter = textarea_required_getter_function,
        setter = textarea_required_setter_function
    )]
    required: (),
    #[webapi(accessor_property, getter = textarea_text_length_getter_function)]
    text_length: (),
    #[webapi(accessor_property = "type", getter = textarea_type_getter_function)]
    type_: (),
    #[webapi(
        accessor_property,
        getter = textarea_cols_getter_function,
        setter = textarea_cols_setter_function
    )]
    cols: (),
    #[webapi(
        accessor_property,
        getter = textarea_rows_getter_function,
        setter = textarea_rows_setter_function
    )]
    rows: (),
    #[webapi(
        accessor_property,
        getter = textarea_wrap_getter_function,
        setter = textarea_wrap_setter_function
    )]
    wrap: (),
    #[webapi(
        accessor_property,
        getter = textarea_placeholder_getter_function,
        setter = textarea_placeholder_setter_function
    )]
    placeholder: (),
    #[webapi(
        accessor_property,
        getter = textarea_read_only_getter_function,
        setter = textarea_read_only_setter_function
    )]
    read_only: (),
    #[webapi(
        accessor_property,
        getter = textarea_default_value_getter_function,
        setter = textarea_default_value_setter_function
    )]
    default_value: (),
    #[webapi(
        accessor_property,
        getter = textarea_value_getter_function,
        setter = textarea_value_setter_function
    )]
    value: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLOptionElement, enumerable, signature)]
pub(super) struct HtmlOptionElementValuePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = option_value_getter_function,
        setter = option_value_setter_function
    )]
    value: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLOptionElement, enumerable, signature)]
pub(super) struct HtmlOptionElementStatePrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = option_default_selected_getter_function,
        setter = option_default_selected_setter_function
    )]
    default_selected: (),
    #[webapi(
        accessor_property,
        getter = option_disabled_getter_function,
        setter = option_disabled_setter_function
    )]
    disabled: (),
    #[webapi(accessor_property, getter = option_form_getter_function)]
    form: (),
    #[webapi(accessor_property, getter = option_index_getter_function)]
    index: (),
    #[webapi(
        accessor_property,
        getter = option_selected_getter_function,
        setter = option_selected_setter_function
    )]
    selected: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLOptGroupElement, enumerable, signature)]
pub(super) struct HtmlOptGroupElementDisabledPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = optgroup_disabled_getter_function,
        setter = optgroup_disabled_setter_function
    )]
    disabled: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLOptGroupElement, enumerable, signature)]
pub(super) struct HtmlOptGroupElementLabelPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = html_label_getter_function,
        setter = dom_string_reflection_setter_function,
        setter_data = DomStringReflection::OptgroupLabel
    )]
    label: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::HTMLOptionElement, enumerable, signature)]
pub(super) struct HtmlOptionElementLabelPrototypeDeclaration {
    #[webapi(
        accessor_property,
        getter = option_label_getter_function,
        setter = option_label_setter_function
    )]
    label: (),
}

fn input_default_indeterminate_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    boolean_attribute_property_getter_from_object_or_detached(
        scope,
        args.this(),
        "defaultindeterminate",
        rv,
    );
}

fn input_default_indeterminate_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_boolean_attribute_property_on_object_or_detached(
        scope,
        args.this(),
        "defaultindeterminate",
        args.get(0),
    );
}
