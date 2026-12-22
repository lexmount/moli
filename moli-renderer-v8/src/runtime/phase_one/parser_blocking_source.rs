use super::super::script_preloads::{
    BufferedDocumentPreloadState, ParserBlockingPreloadDisposition,
};
use super::parser_blocking_owner::MainParserBlockingSourceResultOwner;
use super::parser_blocking_pending::{
    PendingParserBlockingSourceLoad, PendingParsingBlockingClassicScriptRunner,
};
use super::*;
use crate::content_security_policy::ContentSecurityPolicyScriptElementRequest;
use crate::parser_script::projection::ParserClassicScriptSourceResultApplication;
use crate::planning::{PreparedScript, ScriptFetchMetadata};

pub(super) enum MainParserBlockingSourceDisposition {
    Ready,
    External(PendingParserBlockingSourceLoad),
    Suppressed,
}

pub(super) fn prepare_main_parser_blocking_source_load(
    page_vm: &mut PageVm,
    buffered_document_preloads: &BufferedDocumentPreloadState,
    script: &PreparedScript,
) -> MainParserBlockingSourceDisposition {
    if !matches!(script.source, crate::parser::ScriptSource::External) {
        return MainParserBlockingSourceDisposition::Ready;
    }

    if !parser_blocking_script_can_start_external_source_load(page_vm, script) {
        return MainParserBlockingSourceDisposition::Suppressed;
    }

    let source = match buffered_document_preloads
        .parser_blocking_preload_disposition_for_script(page_vm, script)
    {
        ParserBlockingPreloadDisposition::ReusableSourceLoad(preload) => {
            PendingParserBlockingSourceLoad::ReusablePreload(preload)
        }
        ParserBlockingPreloadDisposition::ExistingButNotReusable
        | ParserBlockingPreloadDisposition::Missing => {
            let document_character_set = page_vm
                .vm()
                .document_runtime
                .document_character_set()
                .to_owned();
            let load = spawn_parser_blocking_script_source_load(
                page_vm,
                script.clone(),
                document_character_set,
            );
            PendingParserBlockingSourceLoad::ParserDiscovered(
                page_vm.observe_main_parser_blocking_source(&load),
            )
        }
    };
    MainParserBlockingSourceDisposition::External(source)
}

pub(super) fn apply_pending_parser_blocking_source_load_if_ready(
    page_vm: &mut PageVm,
    pending_runner: &mut PendingParsingBlockingClassicScriptRunner,
) -> bool {
    let mut owner = MainParserBlockingSourceResultOwner { page_vm };
    match pending_runner.apply_current_parser_blocking_source_result_if_ready_with_owner(&mut owner)
    {
        ParserClassicScriptSourceResultApplication::Applied(_)
        | ParserClassicScriptSourceResultApplication::NoSourceLoad => true,
        ParserClassicScriptSourceResultApplication::Waiting => false,
    }
}

pub(super) fn parser_blocking_script_can_start_external_source_load(
    page_vm: &PageVm,
    script: &PreparedScript,
) -> bool {
    if !page_vm.main_document_scripting_enabled() {
        return false;
    }
    if script.source_kind != crate::types::ScriptSourceKind::External {
        return false;
    }
    if page_vm
        .vm()
        .document_runtime
        .script_element_request_csp_violation_with_request(
            &script.url,
            parser_blocking_script_element_csp_request(&script.fetch_metadata),
        )
        .is_some()
    {
        return false;
    }
    true
}

fn parser_blocking_script_element_csp_request(
    fetch_metadata: &ScriptFetchMetadata,
) -> ContentSecurityPolicyScriptElementRequest<'_> {
    ContentSecurityPolicyScriptElementRequest {
        nonce: fetch_metadata.nonce.as_deref(),
        integrity: fetch_metadata.integrity.as_deref(),
        parser_inserted: true,
    }
}

fn spawn_parser_blocking_script_source_load(
    page_vm: &mut PageVm,
    script: PreparedScript,
    document_character_set: String,
) -> crate::planning::SharedScriptSourceLoad {
    let request_resource_type = moli_fetch::RequestResourceType::ParserBlockingScript;
    let resource_loader = page_vm.main_document_resource_loader();
    let resource_task_runner = resource_loader.task_runner();
    let loader = resource_loader.request_client().clone();
    let Some((browser_context_runtime, client_id)) = page_vm
        .vm()
        .service_worker_subresource_fetch_context(&script.url)
    else {
        return crate::planning::SharedScriptSourceLoad::spawn_with_request_resource_type(
            script,
            resource_loader.fetch_context().request_origin(),
            loader,
            resource_task_runner,
            Some(document_character_set),
            Some(request_resource_type),
        );
    };

    crate::planning::spawn_service_worker_aware_external_script_source_load(
        script,
        resource_loader.fetch_context().request_origin(),
        loader,
        resource_task_runner,
        Some(document_character_set),
        Some(request_resource_type),
        resource_loader.service_worker_context(browser_context_runtime, client_id),
        None,
    )
}
