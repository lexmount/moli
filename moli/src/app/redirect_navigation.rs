//! CLI policy for waiting for the initial Document to navigate.
//!
//! HTTP status interpretation and timeout configuration belong to the CLI
//! layer. The renderer receives only the generic lifecycle-target decision.

use crate::cli::DEFAULT_REDIRECT_WAIT_MS;
use anyhow::{Context, Result};
use moli_core::runtime::{
    Browser, FetchDeadline, FetchedDocument, RawDocumentFetchPolicy, RenderedDomWaitUntil,
    RendererLifecycleDecision,
};
use moli_fetch::Request;
use std::time::{Duration, Instant};

fn redirect_wait_ms(status: u16, initial_document: bool, configured: Option<u64>) -> Option<u64> {
    match status {
        // A script can navigate before the first lifecycle target is reached.
        // In that case the 200 page at the target is already the destination.
        200 if initial_document => configured,
        300..=599 => configured.or(Some(DEFAULT_REDIRECT_WAIT_MS)),
        _ => None,
    }
}

pub(super) async fn fetch_with_redirect_wait(
    browser: &Browser,
    request: Request,
    wait_until: RenderedDomWaitUntil,
    deadline: FetchDeadline,
    configured_wait_ms: Option<u64>,
    raw_document_policy: RawDocumentFetchPolicy,
) -> Result<FetchedDocument> {
    // Loading the initial document consumes the redirect window. The outer
    // readiness deadline still caps this wait and the successor lifecycle.
    let started = Instant::now();
    browser
        .fetch_document_with_lifecycle_decider_and_deadline(
            request,
            wait_until,
            deadline,
            raw_document_policy,
            move |target| {
                let Some(wait_ms) = redirect_wait_ms(
                    target.status,
                    target.document.is_initial_document(),
                    configured_wait_ms,
                ) else {
                    return Ok(RendererLifecycleDecision::Finish);
                };
                let redirect_deadline = started
                    .checked_add(Duration::from_millis(wait_ms))
                    .context("response replacement-navigation wait exceeds the supported range")?;
                Ok(RendererLifecycleDecision::FollowNextDocumentOrFinish {
                    navigation_grace_ms: remaining_wait_milliseconds(
                        redirect_deadline,
                        Instant::now(),
                    ),
                })
            },
        )
        .await
}

fn remaining_wait_milliseconds(deadline: Instant, now: Instant) -> u64 {
    deadline
        .saturating_duration_since(now)
        .as_nanos()
        .div_ceil(1_000_000)
        .min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
mod tests {
    use super::{redirect_wait_ms, remaining_wait_milliseconds};
    use std::time::{Duration, Instant};

    #[test]
    fn redirect_wait_includes_only_the_initial_200_page_when_explicit() {
        for configured in [None, Some(0), Some(1_000), Some(5_000)] {
            assert_eq!(redirect_wait_ms(200, true, configured), configured);
            assert_eq!(redirect_wait_ms(200, false, configured), None);
        }
    }

    #[test]
    fn redirect_wait_keeps_the_default_for_executable_3xx_through_5xx_pages() {
        for initial in [true, false] {
            for status in [201, 299, 600] {
                assert_eq!(redirect_wait_ms(status, initial, Some(5_000)), None);
            }
            for status in [300, 304, 399, 400, 499, 500, 599] {
                assert_eq!(redirect_wait_ms(status, initial, None), Some(1_000));
                assert_eq!(redirect_wait_ms(status, initial, Some(0)), Some(0));
                assert_eq!(redirect_wait_ms(status, initial, Some(5_000)), Some(5_000));
            }
        }
    }

    #[test]
    fn replacement_wait_is_the_unconsumed_minimum_from_fetch_start() {
        let started = Instant::now();
        let deadline = started + Duration::from_millis(1_000);

        assert_eq!(remaining_wait_milliseconds(deadline, started), 1_000);
        assert_eq!(
            remaining_wait_milliseconds(deadline, started + Duration::from_millis(275)),
            725
        );
        assert_eq!(
            remaining_wait_milliseconds(deadline, started + Duration::from_millis(1_000)),
            0
        );
        assert_eq!(
            remaining_wait_milliseconds(deadline, started + Duration::from_millis(1_500)),
            0
        );
    }

    #[test]
    fn replacement_wait_rounds_up_a_partial_millisecond() {
        let now = Instant::now();
        let deadline = now + Duration::from_nanos(1_000_001);

        assert_eq!(remaining_wait_milliseconds(deadline, now), 2);
    }
}
