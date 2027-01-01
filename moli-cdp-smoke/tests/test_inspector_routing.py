from __future__ import annotations

import unittest
from unittest.mock import AsyncMock, patch

from moli_cdp_smoke.assertions import SmokeError
from moli_cdp_smoke.groups import inspector_routing as routing
from moli_cdp_smoke.raw_cdp import RawCdpClient


class CaptureCloseTests(unittest.IsolatedAsyncioTestCase):
    closed = {"id": 6, "result": {"success": True}}
    detached = {"method": "Inspector.detached", "sessionId": "page"}
    version = {"id": 7, "result": {"product": "Test"}}
    canceled = {
        "id": 3,
        "sessionId": "page",
        "error": {"code": -32000, "message": "Target closed"},
    }

    async def run_close(self, *messages, tail=()) -> None:
        page = routing.InspectorRoutingPage("context", "target", "page", "other")
        # Install and navigate are 1 and 2. Captures 3-5 are still pending at close.
        client = RawCdpClient(websocket=AsyncMock())
        with (
            patch.object(client, "recv", side_effect=[{"id": 1}, {"id": 2}, *messages]),
            patch.object(routing, "_reset_witness"),
            patch.object(routing, "_wait_for_witness"),
            patch.object(routing, "_recv_for", side_effect=[[], tail]),
        ):
            await routing._capture_after_client_timeout(
                client, page, "http://fixture", [], close_target=True
            )

    async def test_detach_allows_missing_or_partial_replies(self) -> None:
        await self.run_close(self.detached, self.closed, self.version)
        await self.run_close(self.canceled, self.closed, self.detached, self.version)

    async def test_duplicate_across_close_and_late_drain_fails(self) -> None:
        with self.assertRaisesRegex(SmokeError, "response count"):
            await self.run_close(
                self.canceled, self.closed, self.detached, self.version, tail=[self.canceled]
            )

    async def test_wrong_session_while_waiting_for_detach_fails(self) -> None:
        wrong = {**self.canceled, "sessionId": "other"}
        with self.assertRaisesRegex(SmokeError, "id=3 session"):
            await self.run_close(self.closed, wrong, self.detached, self.version)

    async def test_success_or_unrelated_error_during_browser_probe_fails(self) -> None:
        for outcome in ({"result": {}}, {"error": {"code": -32000, "message": "Capture timeout"}}):
            with self.subTest(outcome=outcome), self.assertRaisesRegex(SmokeError, "closure error"):
                reply = {"id": 5, "sessionId": "page", **outcome}
                await self.run_close(self.closed, self.detached, reply, self.version)


class CaptureInterruptTests(unittest.IsolatedAsyncioTestCase):
    async def run_interrupt(self, *, early=(), error=None) -> None:
        page = routing.InspectorRoutingPage("context", "target", "page", "other")
        client = RawCdpClient(websocket=AsyncMock())
        replies = [
            {"id": 5, "result": {}},
            {"id": 2, "sessionId": "page", "result": {"data": "png"}},
            {
                "id": 1,
                "sessionId": "other",
                "error": error or {"code": -32000, "message": "Execution was terminated"},
            },
            {"id": 4, "sessionId": "page", "result": {"documents": [{}]}},
            {"id": 3, "sessionId": "page", "result": {"data": "mhtml"}},
            {"id": 6, "result": {"data": "fresh"}},
        ]
        with (
            patch.object(client, "recv", side_effect=replies),
            patch.object(routing, "_reset_witness"),
            patch.object(routing, "_wait_for_witness"),
            patch.object(routing, "_best_effort_terminate_execution"),
            patch.object(routing, "_recv_for", return_value=early) as wait,
        ):
            await routing._capture_after_client_timeout(
                client, page, "http://fixture", [], close_target=False
            )
            wait.assert_awaited_once_with(client, 11.0)

    async def test_capture_can_arrive_before_evaluation_termination_reply(self) -> None:
        await self.run_interrupt()

    async def test_replies_before_the_interrupt_fail(self) -> None:
        for request_id in (1, 2, 3, 4):
            with self.subTest(request_id=request_id), self.assertRaises(SmokeError):
                await self.run_interrupt(early=[{"id": request_id, "result": {}}])

    async def test_evaluation_timeout_is_not_an_interrupt(self) -> None:
        with self.assertRaisesRegex(SmokeError, "interrupted evaluation"):
            await self.run_interrupt(error={"code": -32000, "message": "Execution timed out"})
