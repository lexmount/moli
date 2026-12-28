use super::*;

#[cfg(feature = "devtools")]
fn install_transfer_view_for_test(
    vm: &mut StandaloneScriptVmHarness,
    store: &crate::context_bootstrap::NativeDragDataStore,
    name: &str,
    mode: crate::context_bootstrap::DragDataStoreMode,
    drop_effect: &str,
) {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let view = crate::context_bootstrap::create_drag_data_transfer_view(
            scope,
            store,
            mode,
            drop_effect,
        )
        .unwrap();
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8_string(scope, name).unwrap();
        assert_eq!(
            global.create_data_property(scope, key.into(), view.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
}

#[cfg(feature = "devtools")]
fn finish_transfer_view_for_test(vm: &mut StandaloneScriptVmHarness, name: &str) -> String {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8_string(scope, name).unwrap();
        let view =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        Ok(crate::context_bootstrap::finish_drag_data_transfer_view(
            scope, view,
        ))
    })
    .unwrap()
}

#[test]
fn data_transfer_items_use_the_owner_realm_after_borrowed_mutations() {
    let mut vm = new_storage_html_test_vm("https://transfer-item-realm.test/");
    let result = vm.eval(r#"
        (() => {
            const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
            for (const realm of [window, child]) {
                const other = realm === window ? child : window;
                const store = new other.DataTransfer();
                const list = store.items;
                const add = realm.DataTransferItemList.prototype.add;
                const rightRealm = item => Object.getPrototypeOf(item) === other.DataTransferItem.prototype;
                const string = add.call(list, 'hello', 'text/plain');
                if (!rightRealm(string) || !rightRealm(list[0])) return 'string realm';
                const file = new other.File(['1'], 'a');
                const added = add.call(list, file);
                if (!rightRealm(added) || !rightRealm(list[1])) return 'file realm';
                realm.DataTransfer.prototype.setData.call(store, 'text/html', '<p>ok</p>');
                if (!rightRealm(list[2])) return 'setData realm';
                let error;
                try { add.call(list, 'other', 'text/plain'); } catch (e) { error = e; }
                if (!(error instanceof realm.DOMException) || error.name !== 'NotSupportedError') {
                    return 'exception realm';
                }
            }
            return 'ok';
        })()
        "#).unwrap();
    assert_eq!(result, "ok");
}

#[cfg(feature = "devtools")]
#[test]
fn native_drag_store_initialization_is_distinct_from_external_all_mask() {
    use crate::context_bootstrap::DragDataStoreMode;
    let mut vm = new_storage_test_vm("https://native-drag-store-initialization.test/");
    vm.eval("globalThis.DataTransfer = function() { throw Error('author constructor'); }")
        .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let native_store = crate::context_bootstrap::create_native_drag_data_store(scope).unwrap();
        let external_store = crate::context_bootstrap::create_external_drag_data_store(
            scope,
            &crate::runtime::RendererDragData {
                items: Vec::new(),
                files: Vec::new(),
                directories: Vec::new(),
                drag_operations_mask: 19,
            },
        )
        .unwrap();
        let native = crate::context_bootstrap::create_drag_data_transfer_view(
            scope,
            &native_store,
            DragDataStoreMode::ReadWrite,
            "none",
        )
        .expect("native view must not call the author constructor");
        let external = crate::context_bootstrap::create_drag_data_transfer_view(
            scope,
            &external_store,
            DragDataStoreMode::Protected,
            "none",
        )
        .unwrap();
        let global = scope.get_current_context().global(scope);
        for (name, view) in [("nativeTransfer", native), ("externalTransfer", external)] {
            let key = crate::util::v8str(scope, name);
            assert_eq!(
                global.create_data_property(scope, key.into(), view.into()),
                Some(true)
            );
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval("JSON.stringify([nativeTransfer.effectAllowed, nativeTransfer.dropEffect, externalTransfer.effectAllowed, externalTransfer.dropEffect])").unwrap(),
        r#"["uninitialized","none","all","none"]"#);
}

#[cfg(feature = "devtools")]
#[test]
fn native_drag_store_views_gate_access_without_reviving_retained_items() {
    use crate::context_bootstrap::DragDataStoreMode;
    let mut vm = new_storage_test_vm("https://native-drag-store-modes.test/");
    let store = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            Ok(crate::context_bootstrap::create_native_drag_data_store(scope).unwrap())
        })
        .unwrap();
    install_transfer_view_for_test(
        &mut vm,
        &store,
        "sourceTransfer",
        DragDataStoreMode::ReadWrite,
        "none",
    );
    vm.eval(r#"
        globalThis.assertTransfer = (condition, message) => {
          if (!condition) throw Error(message);
        };
        sourceTransfer.setData('text/plain', 'seed');
        globalThis.sourceString = sourceTransfer.items[0];
        globalThis.dragFile = new File(['payload'], 'drag.txt', {type:'text/plain'});
        globalThis.sourceFile = sourceTransfer.items.add(dragFile);
        globalThis.sourceFiles = sourceTransfer.files;
        sourceTransfer.effectAllowed = 'copyMove';
        assertTransfer(sourceTransfer.getData('text/plain') === 'seed', 'writable data');
        assertTransfer(sourceFile.getAsFile() === dragFile && sourceFiles[0] === dragFile, 'writable files');
        globalThis.tryForbiddenWrites = transfer => {
          transfer.setData('text/plain', 'changed');
          transfer.clearData();
          transfer.items.clear();
          assertTransfer(transfer.items.add('extra', 'text/html') === null, 'add outside writable');
          let name = '';
          try { transfer.items.remove(0); } catch (error) { name = error.name; }
          assertTransfer(name === 'InvalidStateError', 'remove outside writable');
          transfer.effectAllowed = 'none';
          assertTransfer(transfer.effectAllowed === 'copyMove', 'effectAllowed outside writable');
        };
    "#).unwrap();
    finish_transfer_view_for_test(&mut vm, "sourceTransfer");
    install_transfer_view_for_test(
        &mut vm,
        &store,
        "protectedTransfer",
        DragDataStoreMode::Protected,
        "none",
    );
    vm.eval(r#"
        tryForbiddenWrites(protectedTransfer);
        globalThis.protectedString = protectedTransfer.items[0];
        globalThis.protectedFile = protectedTransfer.items[1];
        globalThis.protectedItems = protectedTransfer.items;
        globalThis.protectedFiles = protectedTransfer.files;
        globalThis.protectedTypes = protectedTransfer.types;
        assertTransfer(protectedTransfer !== sourceTransfer, 'distinct event view');
        assertTransfer(protectedTransfer.getData('text/plain') === '' && protectedFiles.length === 0, 'protected data');
        assertTransfer(protectedFile.getAsFile() === null && protectedFile.webkitGetAsEntry() === null, 'protected file item');
        assertTransfer(protectedItems.length === 2 && protectedString !== sourceString, 'fresh item wrappers');
        assertTransfer(protectedString.kind === 'string' && protectedString.type === 'text/plain', 'protected item metadata');
        assertTransfer(protectedTypes === protectedTransfer.types && protectedTypes.join() === 'text/plain,Files', 'protected cached types');
        assertTransfer(sourceTransfer.items.length === 0 && sourceFiles.length === 0 && sourceString.kind === '', 'source view remains disabled');
        protectedTransfer.dropEffect = 'move';
    "#).unwrap();
    assert_eq!(
        finish_transfer_view_for_test(&mut vm, "protectedTransfer"),
        "move"
    );
    install_transfer_view_for_test(
        &mut vm,
        &store,
        "dropTransfer",
        DragDataStoreMode::ReadOnly,
        "move",
    );
    vm.eval(r#"
        tryForbiddenWrites(dropTransfer);
        globalThis.dropString = dropTransfer.items[0];
        globalThis.dropFile = dropTransfer.items[1];
        assertTransfer(dropTransfer.getData('text/plain') === 'seed', 'drop original string');
        assertTransfer(dropTransfer.files !== sourceFiles && dropTransfer.files !== protectedFiles, 'fresh file list');
        assertTransfer(dropTransfer.files.length === 1 && dropTransfer.files[0] === dragFile && dropFile.getAsFile() === dragFile, 'shared file data');
        assertTransfer(dropString !== sourceString && dropString !== protectedString, 'distinct readable item wrapper');
        assertTransfer(sourceString.kind === '' && protectedString.kind === '' && protectedFile.getAsFile() === null, 'old items never revive');
        assertTransfer(protectedItems.length === 0 && protectedFiles.length === 0, 'old live views remain empty');
        assertTransfer(dropTransfer.dropEffect === 'move', 'accepted operation is explicitly carried to drop');
    "#).unwrap();
    finish_transfer_view_for_test(&mut vm, "dropTransfer");
    vm.eval(r#"
        tryForbiddenWrites(dropTransfer);
        assertTransfer(dropTransfer.getData('text/plain') === '' && dropTransfer.items.length === 0 && dropTransfer.types.length === 0 && dropTransfer.files.length === 0, 'finished drop view is disabled');
        assertTransfer(dropString.kind === '' && dropString.type === '' && dropFile.getAsFile() === null, 'finished items are disabled');
        sourceTransfer.dropEffect = 'copy';
        assertTransfer(sourceTransfer.dropEffect === 'copy', 'dropEffect remains settable after disabling');
    "#).unwrap();
    install_transfer_view_for_test(
        &mut vm,
        &store,
        "nextTransfer",
        DragDataStoreMode::ReadOnly,
        "none",
    );
    assert_eq!(vm.eval("JSON.stringify([sourceTransfer.items.length, protectedTransfer.items.length, dropTransfer.items.length, nextTransfer.getData('text/plain')])").unwrap(), r#"[0,0,0,"seed"]"#);
    finish_transfer_view_for_test(&mut vm, "nextTransfer");
}

#[cfg(feature = "devtools")]
#[test]
fn native_drag_payload_replacement_preserves_store_and_isolates_event_views() {
    use crate::context_bootstrap::DragDataStoreMode;
    use crate::runtime::{
        RendererDragData, RendererDragDataItem, RendererDraggedDirectory, RendererDraggedFile,
    };
    let mut vm = new_storage_test_vm("https://native-drag-payload-replacement.test/");
    let store = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            Ok(crate::context_bootstrap::create_native_drag_data_store(scope).unwrap())
        })
        .unwrap();
    install_transfer_view_for_test(
        &mut vm,
        &store,
        "previousTransfer",
        DragDataStoreMode::ReadWrite,
        "none",
    );
    vm.eval(r#"
        previousTransfer.setData('text/plain', 'original');
        globalThis.previousString = previousTransfer.items[0];
        globalThis.previousFile = previousTransfer.items.add(new File(['old'], 'old.txt'));
        globalThis.previousItems = previousTransfer.items;
        globalThis.previousFiles = previousTransfer.files;
        previousTransfer.clearData = previousTransfer.setData = () => { throw Error('author method'); };
        previousTransfer.items.clear = previousTransfer.items.add = () => { throw Error('author item method'); };
    "#).unwrap();
    finish_transfer_view_for_test(&mut vm, "previousTransfer");
    let incoming = RendererDragData {
        items: vec![RendererDragDataItem {
            mime_type: "TEXT".to_owned(),
            data: "client".to_owned(),
            title: None,
            base_url: None,
        }],
        files: vec![RendererDraggedFile {
            bytes: b"new".to_vec(),
            mime_type: "text/plain".to_owned(),
            name: "client.txt".to_owned(),
            last_modified: 9.0,
        }],
        directories: vec![RendererDraggedDirectory {
            name: "client-directory".to_owned(),
            files: Vec::new(),
            directories: Vec::new(),
        }],
        drag_operations_mask: 17,
    };
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        crate::context_bootstrap::replace_drag_data_store_contents(scope, &store, &incoming)
            .unwrap();
        Ok(())
    })
    .unwrap();
    install_transfer_view_for_test(
        &mut vm,
        &store,
        "overTransfer",
        DragDataStoreMode::Protected,
        "none",
    );
    assert_eq!(vm.eval("JSON.stringify([overTransfer === previousTransfer, overTransfer.items === previousItems, overTransfer.files === previousFiles, overTransfer.getData('text/plain'), overTransfer.items.length, overTransfer.files.length, previousString.kind, previousFile.kind, overTransfer.effectAllowed, overTransfer.dropEffect])").unwrap(),
        r#"[false,false,false,"",3,0,"","","copyMove","none"]"#);
    finish_transfer_view_for_test(&mut vm, "overTransfer");
    install_transfer_view_for_test(
        &mut vm,
        &store,
        "dropTransfer",
        DragDataStoreMode::ReadOnly,
        "move",
    );
    assert_eq!(vm.eval("JSON.stringify([dropTransfer.getData('text/plain'), dropTransfer.types.join(','), dropTransfer.files.length, dropTransfer.files[0].name, dropTransfer.items[1].getAsFile() === dropTransfer.files[0], dropTransfer.items[2].webkitGetAsEntry().name, previousString.kind, previousFile.getAsFile(), overTransfer.items.length])").unwrap(),
        r#"["client","text/plain,Files",1,"client.txt",true,"client-directory","",null,0]"#);
    finish_transfer_view_for_test(&mut vm, "dropTransfer");
    let empty = RendererDragData {
        items: Vec::new(),
        files: Vec::new(),
        directories: Vec::new(),
        drag_operations_mask: 2,
    };
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        crate::context_bootstrap::replace_drag_data_store_contents(scope, &store, &empty).unwrap();
        Ok(())
    })
    .unwrap();
    install_transfer_view_for_test(
        &mut vm,
        &store,
        "emptyTransfer",
        DragDataStoreMode::ReadOnly,
        "none",
    );
    assert_eq!(vm.eval("JSON.stringify([emptyTransfer.items.length, emptyTransfer.types.length, emptyTransfer.files.length, emptyTransfer.getData('text/plain'), emptyTransfer.effectAllowed, dropTransfer.items.length, previousItems.length, previousFiles.length])").unwrap(),
        r#"[0,0,0,"","link",0,0,0]"#);
    finish_transfer_view_for_test(&mut vm, "emptyTransfer");
}

#[cfg(feature = "devtools")]
#[test]
fn drop_default_actions_do_not_expose_private_views_to_author_readers() {
    use crate::runtime::{RendererDragData, RendererDragDataItem, RendererDraggedFile};

    for markup in [
        "<input id=target>",
        "<textarea id=target></textarea>",
        "<div id=target contenteditable=true></div>",
        "<input id=target type=file>",
    ] {
        let is_file = markup.contains("type=file");
        let mut vm = new_rendered_test_vm(
            "https://drop-native-readers.test/",
            &format!(
                "<html><head><style>body{{margin:0}}#target{{position:absolute;left:0;top:0;width:200px;height:80px}}</style></head><body>{markup}</body></html>"
            ),
        );
        vm.eval(r#"
            window.__readerCalls = [];
            window.__leakedView = null;
            window.__dropView = null;
            window.__dropData = '';
            window.__dropFiles = 0;
            window.__beforeInputs = [];
            window.__inputs = [];
            window.__editingViews = [];
            const originalGetData = DataTransfer.prototype.getData;
            const originalFiles = Object.getOwnPropertyDescriptor(DataTransfer.prototype, 'files').get;
            DataTransfer.prototype.getData = function(format) {
              __readerCalls.push('getData');
              __leakedView = this;
              return originalGetData.call(this, format);
            };
            Object.defineProperty(FileList.prototype, '0', {
              configurable: true,
              set(file) {
                __readerCalls.push('FileList[0]');
                __leakedView = this;
              }
            });
            for (const name of ['files', 'dropEffect', 'effectAllowed']) {
              const descriptor = Object.getOwnPropertyDescriptor(DataTransfer.prototype, name);
              Object.defineProperty(DataTransfer.prototype, name, {
                ...descriptor,
                get() {
                  __readerCalls.push(name);
                  __leakedView = this;
                  return descriptor.get.call(this);
                }
              });
            }
            const target = document.getElementById('target');
            target.addEventListener('drop', event => {
              __dropView = event.dataTransfer;
              __dropData = originalGetData.call(__dropView, 'text/plain');
              __dropFiles = originalFiles.call(__dropView).length;
            });
            const closedDrop = () => originalGetData.call(__dropView, 'text/plain') === ''
              && originalFiles.call(__dropView).length === 0 && __leakedView === null;
            target.addEventListener('beforeinput', event => {
              __beforeInputs.push(closedDrop());
              if (event.dataTransfer) __editingViews.push(event.dataTransfer);
            });
            target.addEventListener('input', event => {
              __inputs.push(closedDrop());
              if (event.dataTransfer) __editingViews.push(event.dataTransfer);
            });
        "#).unwrap();
        let data = RendererDragData {
            items: if is_file {
                Vec::new()
            } else {
                vec![RendererDragDataItem {
                    mime_type: "text/plain".to_owned(),
                    data: "payload".to_owned(),
                    title: None,
                    base_url: None,
                }]
            },
            files: if is_file {
                vec![RendererDraggedFile {
                    bytes: b"file payload".to_vec(),
                    mime_type: "text/plain".to_owned(),
                    name: "probe.txt".to_owned(),
                    last_modified: 7.0,
                }]
            } else {
                Vec::new()
            },
            directories: Vec::new(),
            drag_operations_mask: 1,
        };
        for event in ["dragenter", "dragover", "drop"] {
            vm.dispatch_drag_event_at_point(20.0, 20.0, event, data.clone(), 0)
                .unwrap();
        }
        let observed: serde_json::Value = serde_json::from_str(&vm.eval(r#"(() => {
            const target = document.getElementById('target');
            const isFile = target.type === 'file';
            return JSON.stringify({
              readerCalls: __readerCalls,
              leaked: __leakedView !== null,
              dropData: __dropData,
              dropFiles: __dropFiles,
              beforeInputs: __beforeInputs,
              inputs: __inputs,
              editingTransfers: __editingViews.map(transfer => ({
                text: originalGetData.call(transfer, 'text/plain'),
                sameAsDrop: transfer === __dropView,
              })),
              sharedEditingTransfer: __editingViews.length === 2 && __editingViews[0] === __editingViews[1],
              value: isFile ? target.files[0]?.name : ('value' in target ? target.value : target.textContent),
            });
        })()"#).unwrap()).unwrap();
        assert_eq!(
            observed["readerCalls"],
            serde_json::json!([]),
            "{markup}: native readers"
        );
        assert_eq!(
            observed["leaked"], false,
            "{markup}: private view must stay private"
        );
        assert_eq!(observed["dropData"], if is_file { "" } else { "payload" });
        assert_eq!(observed["dropFiles"], usize::from(is_file));
        let rich = markup.contains("contenteditable");
        assert_eq!(
            observed["editingTransfers"],
            if rich {
                serde_json::json!([
                    {"text": "payload", "sameAsDrop": false},
                    {"text": "payload", "sameAsDrop": false},
                ])
            } else {
                serde_json::json!([])
            },
            "{markup}: public editing snapshot remains readable independently"
        );
        assert_eq!(observed["sharedEditingTransfer"], rich);
        assert_eq!(
            observed["value"],
            if is_file { "probe.txt" } else { "payload" }
        );
        let before = observed["beforeInputs"].as_array().unwrap();
        assert_eq!(
            before.is_empty(),
            is_file,
            "{markup}: beforeinput should run only for text editing"
        );
        assert!(
            before.iter().all(|value| value.as_bool() == Some(true)),
            "{markup}: closed drop at beforeinput"
        );
        let inputs = observed["inputs"].as_array().unwrap();
        assert!(
            !inputs.is_empty() && inputs.iter().all(|value| value.as_bool() == Some(true)),
            "{markup}: closed drop at input"
        );
    }
}

#[test]
fn file_constructor_reads_last_modified_after_type_getter_side_effects() {
    let mut vm = new_parsed_test_vm(
        "https://file-late-metadata-read.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const options = {
    lastModified: 1,
    get type() {
      this.lastModified = -9.75;
      return 'TeXT/PLAIN';
    },
  };
  const file = new File(['q'], 'q\ud800', options);
  return [file.lastModified, file.name.charCodeAt(1) === 0xfffd, file.type].join('|');
})()
"#,
        )
        .expect("read File timestamps after earlier option getters");
    assert_eq!(result, "-9|true|text/plain");
}

#[test]
fn file_constructor_preserves_declared_metadata_slots() {
    let mut vm = new_storage_test_vm("https://file-metadata-declaration.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const descriptorReport = (prototype, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    return [
      name,
      typeof descriptor?.get,
      descriptor?.get?.name,
      descriptor?.get?.length,
      typeof descriptor?.set,
      descriptor?.enumerable,
      descriptor?.configurable
    ].join(":");
  };
  const defaultFile = new File(["a"], "default.txt");
  const explicitFile = new File([new Uint8Array([104, 105])], "note.txt", {
    type: "text/plain",
    lastModified: 7
  });
  const weirdFile = new File(["x"], "weird.txt", { lastModified: Infinity });
  const dt = new DataTransfer();
  const item = dt.items.add(explicitFile);
  const roundTrip = item && item.getAsFile && item.getAsFile();
  const nameDescriptor = Object.getOwnPropertyDescriptor(File.prototype, "name");
  const lastModifiedDescriptor = Object.getOwnPropertyDescriptor(File.prototype, "lastModified");
  const lengthDescriptor = Object.getOwnPropertyDescriptor(FileList.prototype, "length");
  const fileInternalNames = Object.getOwnPropertyNames(explicitFile)
    .filter(name => name.startsWith("__lmFile"))
    .sort();
  const fileListInternalNames = Object.getOwnPropertyNames(dt.files)
    .filter(name => name.startsWith("__lmFile"))
    .sort();
  const fakeFile = {
    __lmFileName: "spoofed.txt",
    __lmFileLastModified: 99
  };
  const fakeFileList = { __lmFileListLength: 99 };
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };
  return JSON.stringify({
    fileDescriptors: [
      descriptorReport(File.prototype, "name"),
      descriptorReport(File.prototype, "lastModified")
    ],
    fileListDescriptors: [
      descriptorReport(FileList.prototype, "length")
    ],
    fileInternalNames,
    fileListInternalNames,
    defaultName: defaultFile.name,
    defaultLastModifiedFinite: Number.isFinite(defaultFile.lastModified),
    explicitName: explicitFile.name,
    explicitLastModified: explicitFile.lastModified,
    explicitType: explicitFile.type,
    roundTripName: roundTrip && roundTrip.name,
    roundTripLastModified: roundTrip && roundTrip.lastModified,
    roundTripType: roundTrip && roundTrip.type,
    tag: Object.prototype.toString.call(explicitFile),
    ctor: explicitFile instanceof File,
    weirdLastModifiedFinite: Number.isFinite(weirdFile.lastModified),
    constructFileListThrows: throwsTypeError(() => new FileList()),
    fakeNameThrows: throwsTypeError(() => nameDescriptor.get.call(fakeFile)),
    fakeLastModifiedThrows: throwsTypeError(() => lastModifiedDescriptor.get.call(fakeFile)),
    fakeLengthThrows: throwsTypeError(() => lengthDescriptor.get.call(fakeFileList)),
    fakeItemThrows: throwsTypeError(() => FileList.prototype.item.call(fakeFileList, 0))
  });
})()
"#,
        )
        .expect("File metadata declaration should preserve script-visible slots");

    assert_eq!(
        result,
        r#"{"fileDescriptors":["name:function:get name:0:undefined:true:true","lastModified:function:get lastModified:0:undefined:true:true"],"fileListDescriptors":["length:function:get length:0:undefined:true:true"],"fileInternalNames":[],"fileListInternalNames":[],"defaultName":"default.txt","defaultLastModifiedFinite":true,"explicitName":"note.txt","explicitLastModified":7,"explicitType":"text/plain","roundTripName":"note.txt","roundTripLastModified":7,"roundTripType":"text/plain","tag":"[object File]","ctor":true,"weirdLastModifiedFinite":true,"constructFileListThrows":true,"fakeNameThrows":true,"fakeLastModifiedThrows":true,"fakeLengthThrows":true,"fakeItemThrows":true}"#
    );
}

#[test]
fn data_transfer_and_input_files_support_playwright_style_upload_assignment() {
    let mut vm = new_storage_test_vm("https://input-files-upload.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const input = document.createElement('input');
  input.type = 'file';
  host.appendChild(input);

  const seen = [];
  input.addEventListener('input', () => {
    seen.push(`input:${input.files.length}:${input.files[0].name}:${input.value}`);
  });
  input.addEventListener('change', () => {
    seen.push(`change:${input.files[0].type}:${input.files[0].lastModified}`);
  });

  const dt = new DataTransfer();
  const file = new File([new Uint8Array([104, 105])], 'note.txt', {
    type: 'text/plain',
    lastModified: 7
  });
  dt.items.add(file);
  input.files = dt.files;
  input.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
  input.dispatchEvent(new Event('change', { bubbles: true }));

  return [
    typeof DataTransfer,
    dt.items.length,
    Object.prototype.toString.call(dt.files),
    input.files.length,
    input.files[0].name,
    input.files[0].type,
    input.files[0].lastModified,
    input.value,
    typeof input.files[Symbol.iterator],
    Array.from(input.files).map(file => file.name).join(','),
    seen.join(',')
  ].join('|');
})()
"#,
        )
        .expect("DataTransfer-backed file assignment should succeed");

    assert_eq!(
        result,
        "function|1|[object FileList]|1|note.txt|text/plain|7|C:\\fakepath\\note.txt|function|note.txt|input:1:note.txt:C:\\fakepath\\note.txt,change:text/plain:7"
    );
}

#[test]
fn input_files_nullable_setter_preserves_current_file_list() {
    let mut vm = new_storage_test_vm("https://input-files-nullable-setter.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const input = document.createElement('input');
  input.type = 'file';
  const transfer = new DataTransfer();
  transfer.items.add(new File(['data'], 'note.txt'));
  input.files = transfer.files;
  const files = input.files;

  input.files = null;
  const afterNull = input.files === files && input.files[0].name;
  input.files = undefined;
  const afterUndefined = input.files === files && input.files[0].name;

  const assignmentError = value => {
    try {
      input.files = value;
      return 'none';
    } catch (error) {
      return error.name;
    }
  };
  return [
    afterNull,
    afterUndefined,
    assignmentError([]),
    assignmentError([new File([], 'other.txt')])
  ].join('|');
})()
"#,
        )
        .expect("nullable input files setter probe should evaluate");

    assert_eq!(result, "note.txt|note.txt|TypeError|TypeError");
}

#[cfg(feature = "devtools")]
#[test]
fn input_file_list_cache_refreshes_after_external_file_selection_replacement() {
    let mut vm = new_storage_test_vm("https://input-files-external-replace.test/");

    let initial = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const input = document.createElement('input');
  input.id = 'upload';
  input.type = 'file';
  host.appendChild(input);
  globalThis.__emptyFiles = input.files;
  return [input.files.length, input.files === globalThis.__emptyFiles].join('|');
})()
"#,
        )
        .expect("initial file input cache probe should run");
    assert_eq!(initial, "0|true");

    let upload = vm
        .document_runtime
        .get_element_by_id("upload")
        .expect("upload input should exist");
    assert!(
        vm.set_file_input_files(
            upload,
            vec![crate::dom::native::SelectedFile {
                relative_path: String::new(),
                data: b"alpha".to_vec().into(),
                mime_type: "text/plain".to_owned(),
                name: "first.txt".to_owned(),
                last_modified: 1.0,
            }],
            false,
        )
        .expect("first external file selection should run")
    );
    let first = vm
        .eval(
            r#"
(() => {
  const input = document.getElementById('upload');
  globalThis.__firstFiles = input.files;
  return [
    input.files.length,
    input.files[0].name,
    input.files === globalThis.__emptyFiles,
    input.files === globalThis.__firstFiles
  ].join('|');
})()
"#,
        )
        .expect("first file input cache probe should run");
    assert_eq!(first, "1|first.txt|false|true");

    assert!(
        vm.set_file_input_files(
            upload,
            vec![crate::dom::native::SelectedFile {
                relative_path: String::new(),
                data: b"bravo".to_vec().into(),
                mime_type: "text/plain".to_owned(),
                name: "second.txt".to_owned(),
                last_modified: 2.0,
            }],
            false,
        )
        .expect("second external file selection should run")
    );
    let second = vm
        .eval(
            r#"
(() => {
  const input = document.getElementById('upload');
  const files = input.files;
  return [
    globalThis.__firstFiles[0].name,
    files.length,
    files[0].name,
    files === globalThis.__firstFiles,
    input.files === files
  ].join('|');
})()
"#,
        )
        .expect("second file input cache probe should run");
    assert_eq!(second, "first.txt|1|second.txt|false|true");
}

#[test]
fn data_transfer_item_list_add_returns_item_with_get_as_file() {
    let mut vm = new_storage_test_vm("https://data-transfer-item-add.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const dt = new DataTransfer();
  const file = new File(['hi'], 'note.txt', { type: 'text/plain', lastModified: 7 });
  const item = dt.items.add(file);
  const roundTrip = item && item.getAsFile && item.getAsFile();
  return [
    item !== null,
    item && item.kind,
    item && item.type,
    roundTrip && roundTrip.name,
    roundTrip && roundTrip.type,
    roundTrip && roundTrip.lastModified
  ].join('|');
})()
"#,
        )
        .expect("DataTransferItemList.add return value should evaluate");

    assert_eq!(result, "true|file|text/plain|note.txt|text/plain|7");
}

#[test]
fn constructed_data_transfer_defaults_to_none_effects() {
    let mut vm = new_storage_test_vm("https://data-transfer-constructor-defaults.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const transfer = new DataTransfer();
  return [transfer.dropEffect, transfer.effectAllowed].join('|');
})()
"#,
        )
        .expect("constructed DataTransfer defaults should evaluate");

    assert_eq!(result, "none|none");
}

#[test]
fn data_transfer_set_data_disables_the_replaced_item_and_appends_a_new_one() {
    let mut vm = new_storage_test_vm("https://data-transfer-replacement.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const dt = new DataTransfer();
  const items = dt.items;
  const old = items.add("old", "text/plain");
  const html = items.add("<b>text</b>", "text/html");
  const file = new File(["file"], "a.txt", {type: "text/plain"});
  const fileItem = items.add(file);
  const before = dt.types;
  dt.setData("Text", "new");
  return JSON.stringify([
    [old.kind, old.type, items[2] !== old],
    [items === dt.items, items.length, items[0] === html, items[1] === fileItem, dt.files[0] === file],
    [items[2].kind, items[2].type, dt.getData("text/plain")],
    before, dt.types
  ]);
})()
"#,
        )
        .expect("setData should replace only the matching string item");

    assert_eq!(
        result,
        r#"[["","",true],[true,3,true,true,true],["string","text/plain","new"],["text/plain","text/html","Files"],["text/html","text/plain","Files"]]"#
    );
}

#[test]
fn data_transfer_item_removals_disable_existing_wrappers() {
    let mut vm = new_storage_test_vm("https://data-transfer-item-disabled-mode.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const removedTransfer = new DataTransfer();
  const removedItem = removedTransfer.items.add(
    new File(['file'], 'removed.txt', { type: 'text/plain' })
  );
  removedTransfer.items.remove(0);

  const clearedTransfer = new DataTransfer();
  const clearedItem = clearedTransfer.items.add('cleared', 'text/plain');
  clearedTransfer.items.clear();
  let clearedCallbackCalled = false;
  clearedItem.getAsString(() => { clearedCallbackCalled = true; });

  const clearDataTransfer = new DataTransfer();
  const clearDataItem = clearDataTransfer.items.add('clear-data', 'text/plain');
  clearDataTransfer.clearData('text/plain');
  let clearDataCallbackCalled = false;
  clearDataItem.getAsString(() => { clearDataCallbackCalled = true; });

  return JSON.stringify({
    removed: [
      removedItem.kind,
      removedItem.type,
      removedItem.getAsFile() === null,
      removedItem.webkitGetAsEntry() === null,
      removedTransfer.items.length
    ],
    cleared: [
      clearedItem.kind,
      clearedItem.type,
      clearedCallbackCalled,
      clearedTransfer.items.length
    ],
    clearData: [
      clearDataItem.kind,
      clearDataItem.type,
      clearDataCallbackCalled,
      clearDataTransfer.items.length
    ]
  });
})()
"#,
        )
        .expect("removed DataTransferItem wrappers should enter disabled mode");

    assert_eq!(
        result,
        r#"{"removed":["","",true,true,0],"cleared":["","",false,0],"clearData":["","",false,0]}"#
    );
}

#[test]
fn blob_slices_use_the_combined_byte_extents_of_offset_views() {
    let mut vm = new_parsed_test_vm(
        "https://blob-view-slice-extents.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const bytes = new Uint8Array([0, 1, 2, 3, 4, 5]);
  const view = new DataView(bytes.buffer, 1, 2);
  const tail = new Uint8Array(bytes.buffer, 3, 2);
  const blob = new Blob([view, tail], { type: 'TEXT/PLAIN' });
  const slice = blob.slice(-3, 99, 'IMAGE/PNG');
  return [
    blob.size, blob.type, slice.size, slice.type,
    blob.slice(3, 1).size, blob.slice(0, 1, 'a\u007f').type, blob.slice().type,
  ].join('|');
})()
"#,
        )
        .expect("slice across Blob parts with nonzero view offsets");
    assert_eq!(result, "4|text/plain|3|image/png|0||");
}

#[test]
fn data_transfer_item_list_exposes_read_only_live_indices() {
    let mut vm = new_storage_test_vm("https://data-transfer-indexed.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const list = new DataTransfer().items;
  const first = list.add("a", "text/plain");
  const second = list.add("b", "text/html");
  const descriptor = Object.getOwnPropertyDescriptor(list, "0");
  const before = [
    "item" in list, descriptor.value === first, descriptor.writable,
    descriptor.enumerable, descriptor.configurable, Object.keys(list)
  ];
  Reflect.set(list, 0, second);
  Reflect.deleteProperty(list, 1);
  Reflect.defineProperty(list, 0, {value: second});
  Reflect.set(list, 8, first);
  const afterWrites = [list[0] === first, list[1] === second, !Object.hasOwn(list, 8)];
  list.remove(0);
  const after = [list[0] === second, list[1] === undefined, Object.keys(list)];
  list.clear();
  return JSON.stringify([before, afterWrites, after, list[0] === undefined, Object.keys(list)]);
})()
"#,
        )
        .expect("DataTransferItemList indices should follow the current item views");
    assert_eq!(
        result,
        r#"[[false,true,false,true,true,["0","1"]],[true,true,true],[true,true,["0"]],true,[]]"#
    );
}

#[test]
fn data_transfer_item_and_list_use_stable_interface_wrappers() {
    let mut vm = new_storage_test_vm("https://data-transfer-item-wrapper.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const dt = new DataTransfer();
  const file = new File(['hi'], 'note.txt', { type: 'text/plain', lastModified: 7 });
  const item = dt.items.add(file);
  const indexed = dt.items[0];
  const descriptor = Object.getOwnPropertyDescriptor(dt.items, "0");
  return [
    item instanceof DataTransferItem,
    dt.items instanceof DataTransferItemList,
    indexed === item,
    descriptor.value === item,
    indexed && indexed.getAsFile && indexed.getAsFile().name,
    dt.items.length
  ].join('|');
})()
"#,
        )
        .expect("DataTransferItem wrappers should evaluate");

    assert_eq!(result, "true|true|true|true|note.txt|1");
}

#[test]
fn data_transfer_declared_slots_ignore_prototype_spoofing() {
    let mut vm = new_storage_test_vm("https://data-transfer-declared-slots.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const accessorDescriptor = (prototype, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    const setter = descriptor && descriptor.set;
    return [
      name,
      typeof descriptor?.get,
      descriptor?.get?.name,
      descriptor?.get?.length,
      typeof setter,
      setter ? setter.name : 'none',
      setter ? setter.length : 'none',
      descriptor?.enumerable,
      descriptor?.configurable
    ].join(':');
  };
  const dt = new DataTransfer();
  dt.setData('text/plain', 'alpha');
  const file = new File(['hi'], 'note.txt', { type: 'text/plain', lastModified: 7 });
  const item = dt.items.add(file);
  const entry = item.webkitGetAsEntry();
  const internalNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name.startsWith('__lmDataTransfer') || name.startsWith('__lmFileSystem'))
    .sort();
  const ownNamesBefore = {
    dataTransfer: internalNames(dt),
    itemList: internalNames(dt.items),
    item: internalNames(item),
    entry: internalNames(entry)
  };

  DataTransfer.prototype.__lmDataTransferItems = dt.items;
  DataTransfer.prototype.__lmDataTransferTypes = ['prototype/type'];
  DataTransfer.prototype.__lmDataTransferDropEffect = 'copy';
  DataTransfer.prototype.__lmDataTransferEffectAllowed = 'all';
  DataTransferItemList.prototype.__lmDataTransferItemArray = [item, item];
  DataTransferItem.prototype.__lmDataTransferItemKind = 'string';
  DataTransferItem.prototype.__lmDataTransferItemType = 'prototype/type';
  DataTransferItem.prototype.__lmDataTransferItemFile = new File(['bad'], 'bad.txt');
  FileSystemEntry.prototype.__lmFileSystemEntryName = 'prototype.txt';
  FileSystemEntry.prototype.__lmFileSystemEntryFullPath = '/prototype.txt';
  FileSystemEntry.prototype.__lmFileSystemEntryIsFile = false;
  FileSystemEntry.prototype.__lmFileSystemEntryIsDirectory = true;

  const fakeDataTransfer = Object.create(DataTransfer.prototype);
  const fakeList = Object.create(DataTransferItemList.prototype);
  const fakeItem = Object.create(DataTransferItem.prototype);
  const fakeEntry = Object.create(FileSystemEntry.prototype);
  const entryNameGetter = Object.getOwnPropertyDescriptor(FileSystemEntry.prototype, 'name').get;
  const entryPathGetter = Object.getOwnPropertyDescriptor(FileSystemEntry.prototype, 'fullPath').get;
  const original = Object.getPrototypeOf(entry);
  Object.setPrototypeOf(entry, null);
  for (const name of ['filesystem', 'fullPath', 'isDirectory', 'isFile', 'name']) {
    const get = Object.getOwnPropertyDescriptor(FileSystemEntry.prototype, name).get;
    if (get.call(entry) === undefined) throw new Error(name + ' lost its slot');
    for (const receiver of [{}, fakeEntry, new Proxy(entry, {})]) {
      try { get.call(receiver); throw new Error(name + ' accepted a fake receiver'); }
      catch (e) { if (!(e instanceof TypeError)) throw e; }
    }
  }
  Object.setPrototypeOf(entry, original);
  const descriptors = {
    dataTransfer: [
      accessorDescriptor(DataTransfer.prototype, 'files'),
      accessorDescriptor(DataTransfer.prototype, 'items'),
      accessorDescriptor(DataTransfer.prototype, 'types'),
      accessorDescriptor(DataTransfer.prototype, 'dropEffect'),
      accessorDescriptor(DataTransfer.prototype, 'effectAllowed')
    ],
    itemList: [
      accessorDescriptor(DataTransferItemList.prototype, 'length')
    ],
    item: [
      accessorDescriptor(DataTransferItem.prototype, 'kind'),
      accessorDescriptor(DataTransferItem.prototype, 'type')
    ],
    entry: [
      accessorDescriptor(FileSystemEntry.prototype, 'filesystem'),
      accessorDescriptor(FileSystemEntry.prototype, 'fullPath'),
      accessorDescriptor(FileSystemEntry.prototype, 'isDirectory'),
      accessorDescriptor(FileSystemEntry.prototype, 'isFile'),
      accessorDescriptor(FileSystemEntry.prototype, 'name')
    ]
  };

  dt.__lmDataTransferItems = fakeList;
  dt.__lmDataTransferTypes = ['own/type'];
  dt.__lmDataTransferDropEffect = 'move';
  dt.__lmDataTransferEffectAllowed = 'copyMove';
  dt.items.__lmDataTransferItemArray = [item, item, item];
  dt.items.__lmDataTransferItemListIndexedLength = 9;
  item.__lmDataTransferItemKind = 'string';
  item.__lmDataTransferItemType = 'own/type';
  item.__lmDataTransferItemFile = new File(['bad'], 'bad.txt');
  entry.__lmFileSystemEntryName = 'own.txt';
  entry.__lmFileSystemEntryFullPath = '/own.txt';
  entry.__lmFileSystemEntryIsFile = false;
  entry.__lmFileSystemEntryIsDirectory = true;

  const receiverError = action => {
    try { action(); return "no error"; } catch (error) { return error.name; }
  };
  return JSON.stringify({
    ownNamesBefore,
    descriptors,
    real: [
      dt.getData('text/plain'),
      dt.types.join(','),
      dt.dropEffect,
      dt.effectAllowed,
      dt.items.length,
      item.kind,
      item.type,
      item.getAsFile().name,
      entry.name,
      entry.fullPath,
      entry.isFile,
      entry.isDirectory
    ].join('|'),
    fake: [
      receiverError(() => DataTransfer.prototype.getData.call(fakeDataTransfer, 'text/plain')),
      receiverError(() => fakeDataTransfer.types === undefined ? 'undefined' : fakeDataTransfer.types.join(',')),
      receiverError(() => fakeDataTransfer.dropEffect),
      receiverError(() => fakeDataTransfer.effectAllowed),
      receiverError(() => fakeList.length),
      receiverError(() => fakeItem.kind),
      receiverError(() => fakeItem.type),
      receiverError(() => fakeItem.getAsFile()),
      receiverError(() => entryNameGetter.call(fakeEntry)),
      receiverError(() => entryPathGetter.call(fakeEntry))
    ].map(value => value === null ? 'null' : String(value)).join('|')
  });
})()
"#,
        )
        .expect("DataTransfer declared slots should ignore prototype spoofing");

    assert_eq!(
        result,
        r#"{"ownNamesBefore":{"dataTransfer":[],"itemList":[],"item":[],"entry":[]},"descriptors":{"dataTransfer":["files:function:get files:0:undefined:none:none:true:true","items:function:get items:0:undefined:none:none:true:true","types:function:get types:0:undefined:none:none:true:true","dropEffect:function:get dropEffect:0:function:set dropEffect:1:true:true","effectAllowed:function:get effectAllowed:0:function:set effectAllowed:1:true:true"],"itemList":["length:function:get length:0:undefined:none:none:true:true"],"item":["kind:function:get kind:0:undefined:none:none:true:true","type:function:get type:0:undefined:none:none:true:true"],"entry":["filesystem:function:get filesystem:0:undefined:none:none:true:true","fullPath:function:get fullPath:0:undefined:none:none:true:true","isDirectory:function:get isDirectory:0:undefined:none:none:true:true","isFile:function:get isFile:0:undefined:none:none:true:true","name:function:get name:0:undefined:none:none:true:true"]},"real":"alpha|text/plain,Files|none|none|2|file|text/plain|note.txt|note.txt|/note.txt|true|false","fake":"TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError"}"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn data_transfer_directory_entries_use_private_slots_for_reflection_and_spoofing() {
    use crate::runtime::{RendererDragData, RendererDraggedDirectory, RendererDraggedFile};

    let mut vm = new_rendered_test_vm(
        "https://data-transfer-directory-slots.test/",
        r#"<html><body><div id="drop" style="width: 100px; height: 100px">drop</div></body></html>"#,
    );

    vm.eval(
        r#"
(() => {
  const target = document.getElementById('drop');
  target.addEventListener('dragover', event => event.preventDefault());
  const internalNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name.startsWith('__lmDataTransfer') || name.startsWith('__lmFileSystem'))
    .sort();
  window.__directoryDropReport = 'missing';
  target.addEventListener('drop', event => {
    const item = event.dataTransfer.items[0];
    const types = event.dataTransfer.types;
    const entry = item.webkitGetAsEntry();
    const readName = Object.getOwnPropertyDescriptor(FileSystemEntry.prototype, 'name').get;
    if (readName.call(entry) !== 'docs') throw new Error('directory receiver');
    const reader = entry.createReader();

    const ownNamesBefore = {
      dataTransfer: internalNames(event.dataTransfer),
      itemList: internalNames(event.dataTransfer.items),
      item: internalNames(item),
      entry: internalNames(entry),
      reader: internalNames(reader)
    };

    event.dataTransfer.__lmDataTransferItems = null;
    event.dataTransfer.__lmDataTransferTypes = ['own/type'];
    event.dataTransfer.items.__lmDataTransferItemArray = [];
    item.__lmDataTransferItemKind = 'string';
    item.__lmDataTransferItemType = 'own/type';
    entry.__lmFileSystemEntryName = 'own';
    entry.__lmFileSystemEntryFullPath = '/own';
    entry.__lmFileSystemEntryIsDirectory = false;
    entry.__lmFileSystemEntryIsFile = true;
    entry.__lmFileSystemDirectoryEntryEntries = [];
    reader.__lmFileSystemDirectoryReaderEntries = [];
    reader.__lmFileSystemDirectoryReaderOffset = 0;

    const create = FileSystemDirectoryEntry.prototype.createReader;
    const read = FileSystemDirectoryReader.prototype.readEntries;
    for (const [method, target] of [[create, entry], [read, reader]]) {
      for (const invalid of [Object.create(target), new Proxy(target, {})]) {
        try { method.call(invalid, () => {}); }
        catch (error) { if (error instanceof TypeError) continue; throw error; }
        throw new Error('accepted invalid ' + method.name + ' receiver');
      }
    }
    const original = Object.getPrototypeOf(entry);
    Object.setPrototypeOf(entry, null);
    const reader2 = create.call(entry);
    Object.setPrototypeOf(entry, original);
    Object.setPrototypeOf(reader2, null);
    read.call(reader2, () => {});

    window.__directoryDropReport = JSON.stringify({
      ownNamesBefore,
      transfer: [
        types.join(','),
        types === event.dataTransfer.types,
        Object.isFrozen(types),
        event.dataTransfer.items.length,
        item.kind,
        item.type,
        entry.name,
        entry.fullPath,
        entry.isDirectory,
        entry.isFile
      ].join('|'),
      freshReaderOwnNames: internalNames(reader2)
    });
  });
})()
"#,
    )
    .expect("directory drop listener setup should evaluate");

    let drag_data = RendererDragData {
        items: Vec::new(),
        files: Vec::new(),
        directories: vec![RendererDraggedDirectory {
            name: "docs".to_owned(),
            files: vec![RendererDraggedFile {
                bytes: b"hello".to_vec(),
                mime_type: "text/plain".to_owned(),
                name: "child.txt".to_owned(),
                last_modified: 7.0,
            }],
            directories: vec![RendererDraggedDirectory {
                name: "nested".to_owned(),
                files: Vec::new(),
                directories: Vec::new(),
            }],
        }],
        drag_operations_mask: 1,
    };
    for event_name in ["dragenter", "dragover"] {
        vm.dispatch_drag_event_at_point(10.0, 10.0, event_name, drag_data.clone(), 0)
            .expect("directory drag target should accept the drag");
    }
    vm.dispatch_drag_event_at_point(10.0, 10.0, "drop", drag_data, 0)
        .expect("directory drop should dispatch");

    let result = vm
        .eval("window.__directoryDropReport")
        .expect("directory drop report should be readable");

    assert_eq!(
        result,
        r#"{"ownNamesBefore":{"dataTransfer":[],"itemList":[],"item":[],"entry":[],"reader":[]},"transfer":"Files|true|true|1|file||docs|/docs|true|false","freshReaderOwnNames":[]}"#
    );
}

#[test]
fn data_transfer_url_alias_reads_the_first_url_without_changing_the_uri_list() {
    let mut vm = new_storage_test_vm("https://data-transfer-url.test/");
    let result = vm
        .eval(
            r##"
(() => {
  const dt = new DataTransfer();
  const list = "# source\r\n\r\ninvalid\n https://EXAMPLE.org:443/a b#here \r\nhttps://example.org/next";
  dt.setData("url", list);
  const url = dt.getData("\tUrL ");
  const raw = dt.getData("TEXT/URI-LIST");
  const parameterized = "text/uri-list;charset=utf-8";
  const missing = dt.getData(parameterized);
  dt.setData(parameterized, "separate");
  const independent = dt.getData(parameterized);
  dt.setData("text/uri-list", "\n# comment\nnot a URL");
  return JSON.stringify([url, raw === list, missing, independent, dt.getData("url")]);
})()
"##,
        )
        .expect("the URL alias should read a single URL from the URI list");

    assert_eq!(
        result,
        r#"["https://example.org/a%20b#here",true,"","separate",""]"#
    );
}

#[test]
fn data_transfer_string_surface_and_drag_event_constructor_work() {
    let mut vm = new_storage_test_vm("https://drag-event-data-transfer.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const dt = new DataTransfer();
  dt.setData('text', 'alpha');
  const htmlItem = dt.items.add('<b>beta</b>', 'text/html');
  let stringPayload = '';
  htmlItem.getAsString(value => {
    stringPayload = value;
  });
  const event = new DragEvent('drop', {
    dataTransfer: dt,
    clientX: 12,
    clientY: 34
  });
  const typesBeforeClear = dt.types.join(',');
  dt.clearData('text/html');
  return [
    typeof DragEvent,
    event instanceof DragEvent,
    event instanceof MouseEvent,
    event.dataTransfer === dt,
    dt.getData('text/plain'),
    typesBeforeClear,
    dt.types.join(','),
    htmlItem.kind,
    htmlItem.type,
    stringPayload,
    dt.dropEffect,
    dt.effectAllowed,
    event.clientX,
    event.clientY,
    dt.items.length
  ].join('|');
})()
"#,
        )
        .expect("DragEvent/DataTransfer string surface should evaluate");

    assert_eq!(
        result,
        "function|true|true|true|alpha|text/plain,text/html|text/plain||||none|none|12|34|1"
    );
}

#[test]
fn input_and_drag_event_data_transfer_init_enforce_nullable_interface_conversion() {
    let mut vm = new_storage_test_vm("https://drag-event-data-transfer-conversion.test/");

    let result = vm
        .eval(
            r#"
JSON.stringify([DragEvent, InputEvent].map(EventConstructor => {
  const outcome = dataTransfer => {
    try {
      new EventConstructor('drop', { dataTransfer });
      return 'accepted';
    } catch (error) {
      return error.name;
    }
  };
  const transfer = new DataTransfer();
  const fakeTransfer = Object.create(DataTransfer.prototype);
  let getterError = 'missing';
  try {
    new EventConstructor('drop', {
      get dataTransfer() {
        throw new RangeError('sentinel');
      }
    });
  } catch (error) {
    getterError = `${error.name}:${error.message}`;
  }
  return [
    new EventConstructor('drop').dataTransfer === null,
    new EventConstructor('drop', { dataTransfer: null }).dataTransfer === null,
    new EventConstructor('drop', { dataTransfer: undefined }).dataTransfer === null,
    new EventConstructor('drop', { dataTransfer: transfer }).dataTransfer === transfer,
    outcome({}),
    outcome(fakeTransfer),
    outcome(1),
    getterError
  ].join('|');
}))
"#,
        )
        .expect("DragEvent dataTransfer conversion should evaluate");

    assert_eq!(
        result,
        r#"["true|true|true|true|TypeError|TypeError|TypeError|RangeError:sentinel","true|true|true|true|TypeError|TypeError|TypeError|RangeError:sentinel"]"#
    );
}

#[test]
fn readonly_input_data_transfer_retains_native_items_after_source_changes() {
    let mut vm = new_storage_test_vm("https://input-transfer-snapshot.test/");
    vm.eval(
        r#"
        globalThis.sourceTransfer = new DataTransfer();
        sourceTransfer.setData('text/plain', 'alpha');
        globalThis.sourceItems = sourceTransfer.items;
        globalThis.sourceFile = new File(['payload'], 'a.txt', {type: 'text/plain'});
        sourceItems.add(sourceFile);
        for (const key of ['getData', 'items', 'types', 'files', 'effectAllowed']) {
            Object.defineProperty(sourceTransfer, key, {get() { throw new Error('page getter'); }});
        }
    "#,
    )
    .expect("source DataTransfer fixture");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "sourceTransfer").unwrap();
        let source = global.get(scope, key.into()).unwrap();
        let source = v8::Local::<v8::Object>::try_from(source).unwrap();
        let snapshot = crate::context_bootstrap::readonly_data_transfer_for_input(scope, source)
            .expect("copy native DataTransfer state without page getters");
        let key = v8::String::new(scope, "snapshotTransfer").unwrap();
        assert_eq!(global.set(scope, key.into(), snapshot.into()), Some(true));
        Ok(())
    })
    .expect("input transfer snapshot");
    assert_eq!(
        vm.eval(
            r#"(() => {
        sourceItems.clear();
        sourceTransfer.setData('text/plain', 'beta');
        const retainedFile = snapshotTransfer.items[1].getAsFile();
        snapshotTransfer.items.clear();
        snapshotTransfer.setData('text/plain', 'changed');
        return [snapshotTransfer instanceof DataTransfer,
            snapshotTransfer.getData('text/plain'), snapshotTransfer.types.join(','),
            snapshotTransfer.items.length, snapshotTransfer.files.length,
            retainedFile === sourceFile, snapshotTransfer.files[0] === sourceFile,
            retainedFile.size, retainedFile.name].join('|');
    })()"#
        )
        .expect("read-only retained payload"),
        "true|alpha|text/plain,Files|2|1|true|true|7|a.txt"
    );
}

#[test]
fn data_transfer_types_is_a_cached_frozen_array_per_item_list_mutation() {
    let mut vm = new_storage_test_vm("https://data-transfer-types-cache.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const transfer = new DataTransfer();
  const otherTransfer = new DataTransfer();
  const initial = transfer.types;
  const otherInitial = otherTransfer.types;
  transfer.types = ['replacement'];
  const afterReadonlyAssignment = transfer.types;

  transfer.clearData();
  transfer.items.clear();
  transfer.items.remove(0);
  const afterEmptyNoOps = transfer.types;

  transfer.setData('text/plain', 'alpha');
  const afterAdd = transfer.types;
  transfer.clearData('text/html');
  const afterMissingClear = transfer.types;
  transfer.setData('text/plain', 'beta');
  const afterReplace = transfer.types;
  transfer.items.clear();
  const afterClear = transfer.types;
  transfer.items.clear();

  return JSON.stringify({
    arrays: [Array.isArray(initial), Object.isFrozen(initial)],
    initialIdentity: [transfer !== otherTransfer, initial !== otherInitial],
    readonlyIdentity: initial === afterReadonlyAssignment,
    emptyNoOpsPreserveIdentity: initial === afterEmptyNoOps,
    addReplacesIdentity: initial !== afterAdd,
    missingClearPreservesIdentity: afterAdd === afterMissingClear,
    replacementReplacesIdentity: afterMissingClear !== afterReplace,
    clearReplacesIdentity: afterReplace !== afterClear,
    finalNoOpPreservesIdentity: afterClear === transfer.types,
    snapshots: [initial.join(','), afterAdd.join(','), afterReplace.join(','), afterClear.join(',')],
    frozenAfterMutations: [afterAdd, afterReplace, afterClear].every(Object.isFrozen)
  });
})()
"#,
        )
        .expect("DataTransfer types FrozenArray semantics should evaluate");

    assert_eq!(
        result,
        r#"{"arrays":[true,true],"initialIdentity":[true,true],"readonlyIdentity":true,"emptyNoOpsPreserveIdentity":true,"addReplacesIdentity":true,"missingClearPreservesIdentity":true,"replacementReplacesIdentity":true,"clearReplacesIdentity":true,"finalNoOpPreservesIdentity":true,"snapshots":["","text/plain","text/plain",""],"frozenAfterMutations":true}"#
    );
}

#[test]
fn data_transfer_types_lazily_publishes_first_snapshot_after_mutation() {
    let mut vm = new_storage_test_vm("https://data-transfer-types-lazy-cache.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const transfer = new DataTransfer();
  transfer.setData('text/plain', 'alpha');
  const first = transfer.types;
  return [first.join(','), Object.isFrozen(first), first === transfer.types].join('|');
})()
"#,
        )
        .expect("DataTransfer types should publish its first snapshot lazily");

    assert_eq!(result, "text/plain|true|true");
}

#[test]
fn borrowed_data_transfer_types_freezes_replacements_in_the_owner_realm() {
    let mut vm = new_parsed_test_vm(
        "https://datatransfer-types-owner.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const w = document.body.appendChild(document.createElement('iframe')).contentWindow;
  for (const [owner, caller] of [[w, window], [window, w]]) {
    const transfer = new owner.DataTransfer();
    transfer.setData('text/plain', 'first');
    const read = Object.getOwnPropertyDescriptor(caller.DataTransfer.prototype, 'types').get;
    const first = read.call(transfer);
    if (!(first instanceof owner.Array) || first !== transfer.types || !Object.isFrozen(first)) return 'snapshot';
    transfer.setData('text/html', '<b>second</b>');
    const next = read.call(transfer);
    if (next === first || next !== transfer.types || !Object.isFrozen(next) || !(next instanceof owner.Array)) return 'next';
    if (first.join() !== 'text/plain' || next.join() !== 'text/plain,text/html') return 'contents';
  }
  return 'ok';
})()
"##,
        )
        .expect("freeze DataTransfer types in the owner realm");
    assert_eq!(result, "ok");
}

#[test]
fn data_transfer_types_snapshot_tracks_file_and_failed_item_mutations() {
    let mut vm = new_storage_test_vm("https://data-transfer-file-types-cache.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const transfer = new DataTransfer();
  const files = transfer.files;
  const initial = transfer.types;
  const firstFile = new File(['first'], 'first.txt');
  const secondFile = new File(['second'], 'second.txt');

  transfer.items.add(firstFile);
  const afterFirstFile = transfer.types;
  transfer.setData('text/plain', 'alpha');
  const afterText = transfer.types;

  let duplicateError = '';
  try {
    transfer.items.add('duplicate', 'text/plain');
  } catch (error) {
    duplicateError = error.name;
  }
  const afterDuplicate = transfer.types;
  let invalidAdd;
  try { transfer.items.add({}); } catch (error) { invalidAdd = error; }
  const afterInvalidAdd = transfer.types;
  transfer.items.remove(99);
  const afterInvalidRemoval = transfer.types;

  transfer.items.add(secondFile);
  const afterSecondFile = transfer.types;
  transfer.items.remove(0);
  const afterFirstRemoval = transfer.types;
  transfer.items.remove(1);
  const afterLastFileRemoval = transfer.types;

  return JSON.stringify({
    values: [
      initial.join(','),
      afterFirstFile.join(','),
      afterText.join(','),
      afterSecondFile.join(','),
      afterFirstRemoval.join(','),
      afterLastFileRemoval.join(',')
    ],
    identities: [
      initial !== afterFirstFile,
      afterFirstFile !== afterText,
      afterText === afterDuplicate,
      afterDuplicate === afterInvalidAdd,
      afterInvalidAdd === afterInvalidRemoval,
      afterInvalidRemoval !== afterSecondFile,
      afterSecondFile !== afterFirstRemoval,
      afterFirstRemoval !== afterLastFileRemoval
    ],
    frozen: [
      initial,
      afterFirstFile,
      afterText,
      afterSecondFile,
      afterFirstRemoval,
      afterLastFileRemoval
    ].every(Object.isFrozen),
    failures: [duplicateError, invalidAdd instanceof TypeError],
    liveFiles: [transfer.files === files, files.length]
  });
})()
"#,
        )
        .expect("DataTransfer file types FrozenArray semantics should evaluate");

    assert_eq!(
        result,
        r#"{"values":["","Files","text/plain,Files","text/plain,Files","text/plain,Files","text/plain"],"identities":[true,true,true,true,true,true,true,true],"frozen":true,"failures":["NotSupportedError",true],"liveFiles":[true,0]}"#
    );
}

#[test]
fn data_transfer_file_list_reference_tracks_item_mutations() {
    let mut vm = new_storage_test_vm("https://data-transfer-live-files.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const transfer = new DataTransfer();
  const files = transfer.files;
  const first = new File(["first"], "first.txt");
  const second = new File(["second"], "second.txt");
  transfer.items.add(first);
  transfer.items.add(second);
  const afterAdd = [
    transfer.files === files,
    files.length,
    files[0] === first,
    files.item(1) === second
  ].join(":");
  transfer.items.remove(0);
  const afterRemove = [
    transfer.files === files,
    files.length,
    files[0] === second,
    files[1] === undefined,
    files.item(1) === null
  ].join(":");
  return `${afterAdd}|${afterRemove}`;
})()
"#,
        )
        .expect("live DataTransfer FileList probe should evaluate");

    assert_eq!(result, "true:2:true:true|true:1:true:true:true");
}

#[cfg(feature = "devtools")]
#[test]
fn mouse_dragstart_bubbles_to_window_once() {
    let mut vm = new_rendered_test_vm(
        "https://dragstart-bubbles-once.test/",
        r#"<html><body><div id="drag" draggable="true">drag</div></body></html>"#,
    );
    vm.eval(
        r#"
(() => {
  window.__dragStarts = 0;
  window.__dragStartLog = [];
  window.addEventListener('dragstart', event => {
    window.__dragStarts += 1;
    window.__dragStartLog.push([
      event.type,
      event.currentTarget === window,
      !!event.dataTransfer
    ].join(':'));
  });
})()
"#,
    )
    .expect("dragstart listener setup should evaluate");

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");

    vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousedown", 0, None, 0.0, 0.0)
        .expect("mousedown should dispatch");
    vm.dispatch_mouse_event_at_point(30.0, 20.0, "mousemove", 0, Some(1), 0.0, 0.0)
        .expect("mousemove should start drag");

    let result = vm
        .eval(
            r#"
(() => [window.__dragStarts, window.__dragStartLog.join('|')].join('|'))()
"#,
        )
        .expect("dragstart log should evaluate");
    assert_eq!(result, "1|dragstart:true:true");
}

#[test]
fn file_last_modified_date_uses_native_millis_and_returns_independent_dates() {
    let mut vm = new_parsed_test_vm(
        "https://file-last-modified-date.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const file = new File([], 'test.txt', {lastModified: -12345});
  const date = file.lastModifiedDate;
  if (!(date instanceof Date) || date.valueOf() !== -12345) return 'timestamp';
  date.setTime(0);
  Object.defineProperty(file, 'lastModified', {get(){ throw Error('shadow'); }});
  if (file.lastModifiedDate === date || file.lastModifiedDate.valueOf() !== -12345) return 'alias';
  const w = document.body.appendChild(document.createElement('iframe')).contentWindow;
  const get = Object.getOwnPropertyDescriptor(w.File.prototype, 'lastModifiedDate').get;
  if (!(get.call(file) instanceof Date)) return 'borrowed';
  const foreign = new w.File([], 'foreign', {lastModified: 0});
  const local = Object.getOwnPropertyDescriptor(File.prototype, 'lastModifiedDate').get;
  if (!(local.call(foreign) instanceof w.Date) || local.call(foreign).getTime() !== 0) return 'realm';
  try { get.call(new Blob()); return 'brand'; }
  catch (e) { return e instanceof w.TypeError ? 'ok' : 'exception'; }
})()
"##,
        )
        .expect("expose a fresh lastModifiedDate from native file metadata");
    assert_eq!(result, "ok");
}

#[test]
fn file_list_uses_illegal_constructor_and_native_file_sources() {
    let mut vm = new_storage_test_vm("https://file-list-construction.test/");
    let result = vm
        .eval(
            r#"
      (() => {
        let reads = 0;
        const input = {get length() { reads++; return 0; }};
        let rejected = false;
        try { new FileList(input); } catch (error) { rejected = error instanceof TypeError; }
        const transfer = new DataTransfer();
        const file = new File(['payload'], 'example.txt');
        transfer.items.add(file);
        const native = transfer.files;
        return JSON.stringify([rejected, reads, native instanceof FileList,
          native.length, native.item(0) === file, native.item(1) === null]);
      })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "[true,0,true,1,true,true]");
}

#[test]
fn blob_converts_each_string_part_to_scalar_values_before_concatenation() {
    let mut vm = new_parsed_test_vm(
        "https://blob-scalar-part-boundaries.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const high = '\ud83d';
  const low = '\ude00';
  const scalar = new Blob([high + low]);
  const split = new Blob([high, low]);
  const file = new File([split, scalar], 'smile');
  const suffix = file.slice(split.size);
  return [
    scalar.size, split.size, file.size, suffix.size,
    suffix instanceof Blob, suffix instanceof File,
  ].join('|');
})()
"#,
        )
        .expect("keep Unicode replacement local to each Blob part");
    assert_eq!(result, "4|6|10|4|true|false");
}

#[test]
fn data_transfer_add_uses_arity_and_converts_string_arguments_left_to_right() {
    let mut vm = new_storage_html_test_vm("https://drag-item-overloads.test/");
    let result = vm.eval(r##"
        (() => {
            const dt = new DataTransfer();
            const list = dt.items;
            for (const args of [[], [{}], ['one'], [null]]) {
              try { list.add(...args); return 'invalid file'; }
              catch (e) { if (!(e instanceof TypeError)) return e.name; }
            }
            const seen = [];
            const marker = new Error();
            const type = {toString() { seen.push('type'); return 'text/plain'; }};
            try { list.add({toString() { throw marker; }}, type); return 'abrupt'; }
            catch (e) { if (e !== marker || seen.length || list.length) return 'order'; }
            const added = list.add({toString() { seen.push('data'); return 'value'; }}, type);
            if (seen.join() !== 'data,type' || added.kind !== 'string' || dt.getData('text') !== 'value') return 'string';
            if (list.add('x', undefined).type !== 'undefined') return 'undefined';
            const f = new File(['a'], 'a.txt');
            if (list.add(f).getAsFile() !== f) return 'file';
            return list.add.length === 1 && dt.clearData.length === 0 ? 'ok' : 'length';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn file_system_attributes_live_on_the_prototype_and_require_file_systems() {
    let mut vm = new_parsed_test_vm("https://entries.test/", "<!doctype html><body>");
    let result = vm.eval(
        r#"
        (() => {
            const item = new DataTransfer().items.add(new File(['data'], 'note.txt'));
            const entry = item.webkitGetAsEntry();
            const fs = entry.filesystem;
            const proto = FileSystem.prototype;
            const values = [fs.name, fs.root];
            if (Object.getPrototypeOf(fs) !== proto || values.includes(undefined)) return false;
            for (const [i, name] of ['name', 'root'].entries()) {
                const {get, set, enumerable, configurable} = Object.getOwnPropertyDescriptor(proto, name);
                if (!enumerable || !configurable || set || Object.hasOwn(fs, name)) return false;
                if (Reflect.set(fs, name, 'other') || get.call(fs) !== values[i]) return false;
                for (const receiver of [{}, Object.create(proto), new Proxy(fs, {}), entry]) {
                    try { get.call(receiver); return false; }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                }
                Object.defineProperty(fs, name, {value: 'shadow'});
            }
            Object.setPrototypeOf(fs, null);
            return ['name', 'root'].every((name, i) =>
                Object.getOwnPropertyDescriptor(proto, name).get.call(fs) === values[i]);
        })()
        "#,
    ).expect("FileSystem getter checks");
    assert_eq!(result, "true");
}

#[test]
fn constructed_transfer_remains_writable_after_synthetic_event_dispatch() {
    let mut vm = new_storage_test_vm("https://synthetic-transfer.test/");
    assert_eq!(
        vm.eval(
            r#"
      const dt = new DataTransfer();
      const item = dt.items.add('before', 'text/plain');
      document.dispatchEvent(new DragEvent('drop', {dataTransfer: dt}));
      const retained = dt.items[0] === item && item.kind === 'string';
      dt.setData('text/plain', 'after');
      JSON.stringify([retained, dt.getData('text/plain'), dt.items[0] === item, item.kind, dt.items.length])
    "#
        )
        .unwrap(),
        r#"[true,"after",false,"",1]"#
    );
}
