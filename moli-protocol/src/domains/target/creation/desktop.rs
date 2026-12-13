use super::*;

pub(crate) fn create_viewport_target(
    conn: &mut CdpConnection,
    window: moli_core::page::RendererPageWindowIdentity,
    popup: Option<Box<moli_core::page::RendererPopupActivationParts>>,
) -> Result<(String, TargetCreationCommit), DevToolsError> {
    let command = DevToolsCreateTargetCommand {
        context: crate::automation::AutomationContext {
            protocol: crate::automation::FrontendProtocol::Cdp,
            session_id: None,
            target_id: None,
            browser_context_id: None,
        },
        browser_context_id: Some(DevToolsBrowserContextId::from(
            conn.default_browser_context_id(),
        )),
        url: default_blank(),
        activate: popup
            .as_ref()
            .is_none_or(|p| p.disposition != moli_core::page::RendererPopupDisposition::Background),
    };
    let destination = match popup {
        Some(popup) => TargetWindow::Popup(window.clone(), popup),
        None => TargetWindow::Current,
    };
    let execution = execute_devtools_create_target_command_in_window(conn, command, destination)?;
    conn.browser_context_by_id_mut(conn.default_browser_context_id())
        .and_then(|bc| bc.page_target_mut(execution.result.target_id.as_str()))
        .expect("staged viewport")
        .bind_viewport_window(window);
    Ok((
        execution.result.target_id.as_str().to_owned(),
        execution.commit,
    ))
}
