use super::{AppState, BrowserInstanceControl, InstanceCommand, ProtocolServer, SHUTDOWN_BUDGET};
use crate::{cdp_frontend::CdpFrontendEndpoint, cdp_writer::spawn_socket_sink};
use anyhow::{Context, Result};
use axum::{body::Bytes, extract::ws::Message};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use moli_protocol_cdp::CdpFrontendRequest;

/// Match the WebSocket and Chromium pipe inbound message limit.
pub const MAX_INBOUND_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

impl ProtocolServer {
    /// Serve one browser session on a stream of complete JSON messages.
    /// No listener is opened. EOF, Browser.close or the control handle shuts
    /// down the session, including when a command is waiting for queue space.
    pub async fn serve_cdp_messages(
        &self,
        input: impl Stream<Item = Result<String>>,
        output: impl Sink<Bytes> + Send + 'static,
        mut control: BrowserInstanceControl,
    ) -> Result<()> {
        control.expose_command_line = self.config.enable_automation;
        let state = AppState::new_with_storage_partition_and_runtime_config(
            ([127, 0, 0, 1], 0).into(),
            self.storage_partition.clone(),
            self.navigation_runtime_config.clone(),
            self.config.screencast_interval_ms,
            control.clone(),
        )?;
        let endpoint = state.cdp_owner_registry.shared_owner()?;
        #[cfg(feature = "ace-protocol")]
        self.notify_runtime_ready(&state);
        let result = run_messages(input, output, endpoint, control.clone()).await;
        control.request(InstanceCommand::Shutdown);
        // Like `serve_listener`: stop the CDP owner, then flush storage and
        // report a failed flush instead of leaving it to `Drop`.
        let storage_partition = state.storage_partition.clone();
        let stopped = tokio::time::timeout(SHUTDOWN_BUDGET, async {
            state.cdp_owner_registry.shutdown().await;
            control.drained().await;
            tokio::task::spawn_blocking(move || storage_partition.shutdown())
                .await
                .context("storage shutdown worker stopped")?
        })
        .await
        .context("CDP transport shutdown timed out; storage may be incomplete")
        .and_then(|stopped| stopped);
        match (result, stopped) {
            (Err(error), Err(stop)) => {
                Err(error.context(format!("shutdown also failed: {stop:#}")))
            }
            (Err(error), Ok(())) => Err(error),
            (Ok(()), stopped) => stopped,
        }
    }
}

pub(super) async fn run_messages(
    input: impl Stream<Item = Result<String>>,
    output: impl Sink<Bytes> + Send + 'static,
    endpoint: CdpFrontendEndpoint,
    control: BrowserInstanceControl,
) -> Result<()> {
    let writer = futures_util::sink::unfold(Box::pin(output), |mut output, message| async move {
        if let Message::Text(text) = message {
            output.send(Bytes::from(text)).await.map_err(|_| ())?;
        }
        Ok::<_, ()>(output)
    });
    let (sink, mut finished) = spawn_socket_sink(Box::pin(writer));
    let frontend_id = endpoint.attach_browser(sink.clone()).await?;
    tokio::pin!(input);
    let result = tokio::select! {
        biased;
        _ = &mut finished => Ok(()),
        _ = control.shutdown_requested() => Ok(()),
        _ = endpoint.wait_for_shutdown() => Ok(()),
        result = async {
            while let Some(text) = input.next().await {
                let text = text?;
                anyhow::ensure!(text.len() <= MAX_INBOUND_MESSAGE_BYTES, "CDP message too large");
                if !endpoint
                    .command(frontend_id, CdpFrontendRequest::parse_str(&text))
                    .await
                {
                    break;
                }
            }
            Ok(())
        } => result,
    };
    endpoint.detach_browser(frontend_id);
    sink.close();
    result
}
