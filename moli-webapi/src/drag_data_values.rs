//! File and directory entry objects and item records for drag-data snapshots.

use crate::interfaces as web_api_interfaces;
use moli_v8_util::{new_null_prototype_object, set_private_value, v8str};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, WebApiObject};

pub const DATA_TRANSFER_ITEM_ENTRY_SLOT: &str = "__lmDataTransferItemEntry";
pub const DATA_TRANSFER_ITEM_FILE_SLOT: &str = "__lmDataTransferItemFile";
pub const DATA_TRANSFER_ITEM_KIND_SLOT: &str = "__lmDataTransferItemKind";
pub const DATA_TRANSFER_ITEM_OWNER_SLOT: &str = "__lmDataTransferItemOwner";
pub const DATA_TRANSFER_ITEM_RECORD_SLOT: &str = "__lmDataTransferItemRecord";
pub const DATA_TRANSFER_ITEM_STRING_SLOT: &str = "__lmDataTransferItemString";
pub const DATA_TRANSFER_ITEM_TYPE_SLOT: &str = "__lmDataTransferItemType";
pub const FILE_SYSTEM_DIRECTORY_ENTRY_ENTRIES_SLOT: &str = "__lmFileSystemDirectoryEntryEntries";
pub const FILE_SYSTEM_DIRECTORY_READER_ACTIVE_REQUEST_SLOT: &str =
    "__lmFileSystemDirectoryReaderActiveRequest";
pub const FILE_SYSTEM_DIRECTORY_READER_DONE_SLOT: &str = "__lmFileSystemDirectoryReaderDone";
pub const FILE_SYSTEM_DIRECTORY_READER_ENTRIES_SLOT: &str = "__lmFileSystemDirectoryReaderEntries";
pub const FILE_SYSTEM_DIRECTORY_READER_ERROR_SLOT: &str = "__lmFileSystemDirectoryReaderError";
pub const FILE_SYSTEM_DIRECTORY_READER_OFFSET_SLOT: &str = "__lmFileSystemDirectoryReaderOffset";
const FILE_SYSTEM_NAME_SLOT: &str = "__lmFileSystemName";
pub const FILE_SYSTEM_ROOT_SLOT: &str = "__lmFileSystemRoot";
const FILE_SYSTEM_ENTRY_FILESYSTEM_SLOT: &str = "__lmFileSystemEntryFilesystem";
const FILE_SYSTEM_ENTRY_FULL_PATH_SLOT: &str = "__lmFileSystemEntryFullPath";
const FILE_SYSTEM_ENTRY_IS_DIRECTORY_SLOT: &str = "__lmFileSystemEntryIsDirectory";
const FILE_SYSTEM_ENTRY_IS_FILE_SLOT: &str = "__lmFileSystemEntryIsFile";
const FILE_SYSTEM_ENTRY_NAME_SLOT: &str = "__lmFileSystemEntryName";
pub const FILE_SYSTEM_FILE_ENTRY_FILE_SLOT: &str = "__lmFileSystemFileEntryFile";

#[derive(WebApiObject)]
#[webapi(plain, scope_lifetime = 's)]
pub struct DataTransferFileItemObjectDeclaration<'s, 'item_type> {
    #[webapi(slot = DATA_TRANSFER_ITEM_KIND_SLOT, constructor_default = "file")]
    kind: &'static str,
    #[webapi(slot = DATA_TRANSFER_ITEM_TYPE_SLOT)]
    item_type: &'item_type str,
    #[webapi(slot = DATA_TRANSFER_ITEM_FILE_SLOT)]
    file: v8::Local<'s, v8::Object>,
    #[webapi(slot = DATA_TRANSFER_ITEM_ENTRY_SLOT)]
    entry: v8::Local<'s, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
pub struct DataTransferDirectoryItemObjectDeclaration<'s> {
    #[webapi(slot = DATA_TRANSFER_ITEM_KIND_SLOT, constructor_default = "file")]
    kind: &'static str,
    #[webapi(slot = DATA_TRANSFER_ITEM_TYPE_SLOT, constructor_default = "")]
    item_type: &'static str,
    #[webapi(slot = DATA_TRANSFER_ITEM_ENTRY_SLOT)]
    entry: v8::Local<'s, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct DataTransferStringItemObjectDeclaration<'item_type, 'data> {
    #[webapi(slot = DATA_TRANSFER_ITEM_KIND_SLOT, constructor_default = "string")]
    kind: &'static str,
    #[webapi(slot = DATA_TRANSFER_ITEM_TYPE_SLOT)]
    item_type: &'item_type str,
    #[webapi(slot = DATA_TRANSFER_ITEM_STRING_SLOT)]
    data: &'data str,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DataTransferItem, require_prototype)]
pub struct DataTransferItemViewDeclaration<'s> {
    #[webapi(slot = DATA_TRANSFER_ITEM_OWNER_SLOT)]
    owner: v8::Local<'s, v8::Object>,
    #[webapi(slot = DATA_TRANSFER_ITEM_RECORD_SLOT)]
    record: v8::Local<'s, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::FileSystem, require_prototype)]
struct FileSystemObjectDeclaration {
    #[webapi(slot = FILE_SYSTEM_NAME_SLOT)]
    name: String,
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::FileSystemFileEntry,
    scope_lifetime = 's,
    require_prototype
)]
pub struct FileSystemFileEntryObjectDeclaration<'s, 'full_path, 'name> {
    #[webapi(slot = FILE_SYSTEM_ENTRY_FILESYSTEM_SLOT)]
    filesystem: v8::Local<'s, v8::Object>,
    #[webapi(slot = FILE_SYSTEM_ENTRY_FULL_PATH_SLOT)]
    full_path: &'full_path str,
    #[webapi(slot = FILE_SYSTEM_ENTRY_IS_DIRECTORY_SLOT, constructor_default = false)]
    is_directory: bool,
    #[webapi(slot = FILE_SYSTEM_ENTRY_IS_FILE_SLOT, constructor_default = true)]
    is_file: bool,
    #[webapi(slot = FILE_SYSTEM_ENTRY_NAME_SLOT)]
    name: &'name str,
    #[webapi(slot = FILE_SYSTEM_FILE_ENTRY_FILE_SLOT)]
    file: v8::Local<'s, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::FileSystemDirectoryEntry,
    scope_lifetime = 's,
    require_prototype
)]
pub struct FileSystemDirectoryEntryObjectDeclaration<'s, 'full_path, 'name> {
    #[webapi(slot = FILE_SYSTEM_ENTRY_FILESYSTEM_SLOT)]
    filesystem: v8::Local<'s, v8::Object>,
    #[webapi(slot = FILE_SYSTEM_ENTRY_FULL_PATH_SLOT)]
    full_path: &'full_path str,
    #[webapi(slot = FILE_SYSTEM_ENTRY_IS_DIRECTORY_SLOT, constructor_default = true)]
    is_directory: bool,
    #[webapi(slot = FILE_SYSTEM_ENTRY_IS_FILE_SLOT, constructor_default = false)]
    is_file: bool,
    #[webapi(slot = FILE_SYSTEM_ENTRY_NAME_SLOT)]
    name: &'name str,
    #[webapi(slot = FILE_SYSTEM_DIRECTORY_ENTRY_ENTRIES_SLOT)]
    entries: Vec<v8::Local<'s, v8::Object>>,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::FileSystemDirectoryReader, require_prototype)]
struct FileSystemDirectoryReaderObjectDeclaration<'s> {
    #[webapi(slot = FILE_SYSTEM_DIRECTORY_READER_ENTRIES_SLOT)]
    entries: v8::Local<'s, v8::Array>,
    #[webapi(slot = FILE_SYSTEM_DIRECTORY_READER_OFFSET_SLOT, constructor_default = 0.0)]
    offset: f64,
    #[webapi(slot = FILE_SYSTEM_DIRECTORY_READER_ACTIVE_REQUEST_SLOT)]
    active_request: v8::Local<'s, v8::Value>,
    #[webapi(slot = FILE_SYSTEM_DIRECTORY_READER_DONE_SLOT, constructor_default = false)]
    done: bool,
    #[webapi(slot = FILE_SYSTEM_DIRECTORY_READER_ERROR_SLOT)]
    error: v8::Local<'s, v8::Value>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::FileSystem, enumerable, signature)]
struct FileSystemPrototypeAccessorsDeclaration {
    #[webapi(accessor_property, resolved_getter = entry_attribute, data = v8str(scope, FILE_SYSTEM_NAME_SLOT))]
    name: (),
    #[webapi(accessor_property, resolved_getter = entry_attribute, data = v8str(scope, FILE_SYSTEM_ROOT_SLOT))]
    root: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::FileSystemEntry, enumerable, signature)]
struct FileSystemEntryPrototypeAccessorsDeclaration {
    #[webapi(accessor_property, resolved_getter = entry_attribute, data = v8str(scope, FILE_SYSTEM_ENTRY_FILESYSTEM_SLOT))]
    filesystem: (),
    #[webapi(accessor_property, resolved_getter = entry_attribute, data = v8str(scope, FILE_SYSTEM_ENTRY_FULL_PATH_SLOT))]
    full_path: (),
    #[webapi(accessor_property, resolved_getter = entry_attribute, data = v8str(scope, FILE_SYSTEM_ENTRY_IS_DIRECTORY_SLOT))]
    is_directory: (),
    #[webapi(accessor_property, resolved_getter = entry_attribute, data = v8str(scope, FILE_SYSTEM_ENTRY_IS_FILE_SLOT))]
    is_file: (),
    #[webapi(accessor_property, resolved_getter = entry_attribute, data = v8str(scope, FILE_SYSTEM_ENTRY_NAME_SLOT))]
    name: (),
}

pub fn build_data_transfer_item_for_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mime_type: &str,
    data: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let record = new_null_prototype_object(scope);
    DataTransferStringItemObjectDeclaration::new(mime_type, data)
        .initialize(scope, record)
        .ok()?;
    Some(record)
}

pub fn build_file_system_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: String,
) -> Option<v8::Local<'s, v8::Object>> {
    // The virtual root and the FileSystem refer to one another. Link them
    // before either object is exposed to script.
    let filesystem = FileSystemObjectDeclaration::new(name).bind(scope).ok()?;
    let root = FileSystemDirectoryEntryObjectDeclaration::new(filesystem, "/", "", Vec::new())
        .bind(scope)
        .ok()?;
    set_private_value(scope, filesystem, FILE_SYSTEM_ROOT_SLOT, root.into());
    Some(filesystem)
}

pub fn build_file_system_directory_reader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: v8::Local<'s, v8::Array>,
) -> Option<v8::Local<'s, v8::Object>> {
    let no_active_request = v8::null(scope);
    let no_error = v8::null(scope);
    FileSystemDirectoryReaderObjectDeclaration::new(
        entries,
        no_active_request.into(),
        no_error.into(),
    )
    .bind(scope)
    .ok()
}

pub fn install_file_system_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    FileSystemPrototypeAccessorsDeclaration::initialize_prototype_template(scope, prototype);
}

pub fn install_file_system_entry_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    FileSystemEntryPrototypeAccessorsDeclaration::initialize_prototype_template(scope, prototype);
}

// File and directory factories store the final JS values in private slots.
fn entry_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let name = v8::Local::<v8::String>::try_from(args.data()).expect("entry attribute slot");
    let slot = v8::Private::for_api(scope, Some(name));
    if let Some(value) = instance.target().get_private(scope, slot) {
        rv.set(value);
    }
}
