"""Moli browser product loaded inside the upstream WPT Python environment."""

from __future__ import annotations

import asyncio
import re
import time
from concurrent.futures import Future
from contextlib import suppress
from itertools import count
from tempfile import TemporaryDirectory

from webdriver import error as classic_error
from webdriver.bidi import error as bidi_error
from wptrunner.browsers.base import OutputHandler, WebDriverBrowser, get_timeout_multiplier, require_arg
from wptrunner.executors import executor_kwargs as common_executor_kwargs
from wptrunner.executors.base import strip_server
from wptrunner.executors.executorwebdriver import (
    WebDriverBaseProtocolPart,
    WebDriverBidiProtocol,
    WebDriverCrashtestExecutor,
    WebDriverRefTestExecutor,
    WebDriverSelectorProtocolPart,
    WebDriverTestharnessExecutor,
    WebDriverTestDriverProtocolPart,
    bidi_deserialize,
)
from wptrunner.products import Product

from wptrunner_resume import resume_arguments, resume_function


class MoliServerOutput(OutputHandler):
    listen_address = re.compile(rb"\bprotocol server listening addr=127\.0\.0\.1:(\d+)\b")

    def __init__(self, logger, command):
        super().__init__(logger, command)
        self.bound_port: Future[int] = Future()

    def __call__(self, line: bytes) -> None:
        if not self.bound_port.done() and (match := self.listen_address.search(line)):
            self.bound_port.set_result(int(match[1]))
        super().__call__(line)


class MoliBrowser(WebDriverBrowser):
    init_timeout = 30
    _profile: TemporaryDirectory[str] | None = None

    def make_command(self):
        # wptrunner reuses this Browser across WebDriver restarts. A new
        # process must not restore registrations left by the previous test.
        if self._profile is None:
            self._profile = TemporaryDirectory(prefix="wpt-cross-moli-")
        return [
            self.webdriver_binary, "serve", "--host", self.host, "--port", "0",
            "--profile-dir", self._profile.name, *self.webdriver_args,
        ]

    def create_output_handler(self, cmd):
        return MoliServerOutput(self.logger, cmd)

    @property
    def port(self) -> int:
        # The server binds an available port directly, avoiding a race between
        # upstream's free-port probe and startup across parallel workers.
        assert isinstance(self._output_handler, MoliServerOutput)
        assert self.init_deadline is not None
        return self._output_handler.bound_port.result(timeout=max(0, self.init_deadline - time.time()))

    def stop(self, force=False):
        stopped = super().stop(force=force)
        if stopped and self._profile is not None:
            self._profile.cleanup()
            self._profile = None
        return stopped


class MoliBaseProtocolPart(WebDriverBaseProtocolPart):
    script_timeout = None

    def set_timeout(self, timeout):
        super().set_timeout(timeout)
        self.script_timeout = timeout


class MoliTestDriverProtocolPart(WebDriverTestDriverProtocolPart):
    channel_prefix = "moli-wptrunner-result-"

    def setup(self):
        super().setup()
        self.channel_ids = count()
        self.result = None
        self.channel = None

    def run(self, url, script_resume, test_window=None):
        context = test_window or self.parent.base.current_window
        self.document_ready = asyncio.Event()
        self.needs_load = test_window is None
        bidi = self.webdriver.bidi_session
        loop = self.parent.loop

        async def loaded(_method, params):
            if params["context"] == context:
                self.document_ready.set()

        ready_event = "browsingContext.load" if self.needs_load else "browsingContext.domContentLoaded"
        remove_listener = bidi.add_event_listener(ready_event, loaded)
        try:
            subscription = loop.run_until_complete(bidi.session.subscribe(
                events=["script.message", ready_event], contexts=[context],
            ))["subscription"]
            try:
                return super().run(url, script_resume, test_window)
            finally:
                loop.run_until_complete(bidi.session.unsubscribe(subscriptions=[subscription]))
        finally:
            remove_listener()

    async def _process_bidi_event(self, method, params):
        if method == "script.message" and params["channel"].startswith(self.channel_prefix):
            if params["channel"] == self.channel and not self.result.done():
                try:
                    message = bidi_deserialize(params["data"])
                except (KeyError, TypeError, ValueError) as error:
                    self.result.set_exception(error)
                else:
                    self.result.set_result(message)
            return
        await super()._process_bidi_event(method, params)
        if self._unexpected_exceptions and self.result is not None and not self.result.done():
            self.result.set_exception(self._unexpected_exceptions[0])

    def _get_next_message_bidi(self, url, script_resume, test_window):
        async def read_message():
            # The normal WebDriver script timeout still bounds this wait.
            async with asyncio.timeout(self.parent.base.script_timeout):
                return await self._read_message(url, script_resume, test_window is not None)

        try:
            return self.parent.loop.run_until_complete(read_message())
        except TimeoutError as error:
            raise classic_error.ScriptTimeoutException(str(error)) from error

    async def _read_message(self, url, script_resume, is_testharness):
        # A long-running WebDriver script can prevent auxiliary windows from
        # making progress in Moli. Let the original WPT callback deliver its
        # message through the BiDi channel after the short command has ended.
        bidi = self.webdriver.bidi_session
        context = self._test_window
        document_ready = self.document_ready
        if self.needs_load:
            await document_ready.wait()
            self.needs_load = False

        channel = self.channel_prefix + str(next(self.channel_ids))
        self.channel = channel
        self.result = result = asyncio.get_running_loop().create_future()
        arguments = resume_arguments(strip_server(url), channel)
        function = resume_function(script_resume, is_testharness)
        try:
            while not result.done():
                loaded = document_ready.is_set()
                document_ready.clear()
                try:
                    # The upstream crashtest script waits for animation frames.
                    # A popup opened during load may have hidden its test page.
                    if not is_testharness and loaded:
                        await bidi.browsing_context.activate(context=context)
                    await bidi.script.call_function(
                        function_declaration=function, target={"context": context},
                        await_promise=False, arguments=arguments,
                    )
                except (bidi_error.UnknownErrorException, bidi_error.NoSuchFrameException) as error:
                    # The target can commit a replacement document between the
                    # navigation response and the callback installation.
                    if error.message not in {
                        "Navigation is changing the document", "NoSuchBidiChannelRealm", "NoSuchRealm",
                    }:
                        raise
                next_document = asyncio.create_task(document_ready.wait())
                try:
                    await asyncio.wait((result, next_document), return_when=asyncio.FIRST_COMPLETED)
                finally:
                    next_document.cancel()
                    with suppress(asyncio.CancelledError):
                        await next_document
            return result.result()
        finally:
            self.channel = None
            self.result = None


class MoliSelectorProtocolPart(WebDriverSelectorProtocolPart):
    def elements_by_selector_array(self, selectors):
        if not selectors:
            return []
        matches = self.elements_by_selector(selectors[0])
        # Each further selector is scoped to the previous matches' shadow roots.
        for selector in selectors[1:]:
            descendants = []
            for host in matches:
                try:
                    root = host.shadow_root
                except classic_error.NoSuchShadowRootException:
                    continue
                descendants.extend(root.find_elements("css selector", selector))
            matches = descendants
        return matches


class MoliProtocol(WebDriverBidiProtocol):
    # Keep upstream part order and prefer the BiDi WebExtensions part on
    # revisions that include both implementations with the same name.
    implements = [MoliBaseProtocolPart]
    for part in WebDriverBidiProtocol.implements:
        if part is WebDriverTestDriverProtocolPart:
            part = MoliTestDriverProtocolPart
        elif part is WebDriverSelectorProtocolPart:
            part = MoliSelectorProtocolPart
        if part.name not in {item.name for item in implements}:
            implements.append(part)


class MoliCrashtestExecutor(WebDriverCrashtestExecutor):
    protocol_cls = MoliProtocol


class MoliTestharnessExecutor(WebDriverTestharnessExecutor):
    protocol_cls = MoliProtocol

    def __init__(self, *args, viewport=None, **kwargs):
        super().__init__(*args, **kwargs)
        self.viewport = viewport

    def setup(self, runner, protocol=None):
        super().setup(runner, protocol)
        if self.viewport is not None:
            width, height = self.viewport
            self.protocol.window.set_rect({"width": width, "height": height})
            self.initial_window_size = self.protocol.window.get_rect()


def browser_kwargs(logger, test_type, run_info_data, config, **kwargs):
    args = ["--realtime", "--resource", "--http-no-proxy", "*", "--log-level", "info"]
    if config.ssl_config["ca_cert_path"]:
        args.extend(["--ca-cert", config.ssl_config["ca_cert_path"]])
    ports = sorted({port for values in config.ports.values() for port in values})
    for domain in sorted(config.domains_set):
        for port in ports:
            args.extend(["--http-host-resolve", f"{domain}:{port}:{config.server_host}"])
    return {"webdriver_binary": kwargs["binary"], "webdriver_args": args, "supports_pac": False}


def executor_kwargs(logger, test_type, test_environment, run_info_data, subsuite, **kwargs):
    options = common_executor_kwargs(test_type, test_environment, run_info_data, subsuite, **kwargs)
    options["capabilities"] = {"browserName": "moli"}
    if test_type in {"testharness", "crashtest"}:
        # WPT owns readiness. Waiting for the full page load in the navigation
        # command can block work needed by the test's load handler.
        options["capabilities"]["pageLoadStrategy"] = "none"
    if test_type == "testharness":
        options["viewport"] = kwargs["moli_viewport"]
    return options


def check_args(**kwargs):
    require_arg(kwargs, "binary")


def add_arguments(parser):
    parser.add_argument("--moli-viewport", type=int, nargs=2, metavar=("WIDTH", "HEIGHT"))


def get_product():
    return Product(
        name="moli",
        browser_classes={None: MoliBrowser},
        check_args=check_args,
        get_browser_kwargs=browser_kwargs,
        get_executor_kwargs=executor_kwargs,
        env_options={"browser_host": "web-platform.test", "server_host": "127.0.0.1"},
        get_env_extras=lambda **kwargs: [],
        get_timeout_multiplier=get_timeout_multiplier,
        add_arguments=add_arguments,
        executor_classes={
            "testharness": MoliTestharnessExecutor,
            "reftest": WebDriverRefTestExecutor,
            "crashtest": MoliCrashtestExecutor,
        },
    )
