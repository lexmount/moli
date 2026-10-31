use super::*;
use crate::context_bootstrap::indexed_db::{
    idb_database_name_getter, idb_database_object_store_names_getter, idb_database_version_getter,
    idb_transaction_db_getter, idb_transaction_durability_getter, idb_transaction_error_getter,
    idb_transaction_mode_getter, idb_transaction_object_store_names_getter,
};
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiFunctionTemplate;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::IDBDatabase, enumerable, signature)]
struct IdbDatabasePrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = idb_database_name_getter)]
    name: (),
    #[webapi(accessor_property, resolved_getter = idb_database_version_getter)]
    version: (),
    #[webapi(accessor_property, resolved_getter = idb_database_object_store_names_getter)]
    object_store_names: (),
    #[webapi(method, length = 1, resolved_callback = idb_database_create_object_store_callback)]
    create_object_store: (),
    #[webapi(method, length = 1, resolved_callback = idb_database_delete_object_store_callback)]
    delete_object_store: (),
    #[webapi(method, length = 1, resolved_callback = idb_database_transaction_callback)]
    transaction: (),
    #[webapi(method, length = 0, resolved_callback = idb_database_close_callback)]
    close: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::IDBTransaction, enumerable, signature)]
struct IdbTransactionPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = idb_transaction_db_getter)]
    db: (),
    #[webapi(accessor_property, resolved_getter = idb_transaction_mode_getter)]
    mode: (),
    #[webapi(accessor_property, resolved_getter = idb_transaction_durability_getter)]
    durability: (),
    #[webapi(accessor_property, resolved_getter = idb_transaction_error_getter)]
    error: (),
    #[webapi(accessor_property, resolved_getter = idb_transaction_object_store_names_getter)]
    object_store_names: (),
    #[webapi(method, length = 1, resolved_callback = idb_transaction_object_store_callback)]
    object_store: (),
    #[webapi(method, length = 0, resolved_callback = idb_transaction_abort_callback)]
    abort: (),
    #[webapi(method, length = 0, resolved_callback = idb_transaction_commit_callback)]
    commit: (),
}

pub(super) fn install_database_and_transaction_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
    interface_name: &str,
) {
    match interface_name {
        "IDBDatabase" => {
            IdbDatabasePrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        "IDBTransaction" => {
            IdbTransactionPrototypeDeclaration::initialize_prototype_template(scope, prototype);
        }
        _ => {}
    }
}
