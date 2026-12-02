"""Send the TLS closing alert for upstream HTTPS fixture connections."""

from __future__ import annotations

import ssl

from tools.serve import serve
from wptserve import server

_upstream_start_https_server = serve.start_https_server


class WebTestServerWithTlsClosure(server.WebTestServer):
    def finish_request(self, request, client_address):
        super().finish_request(request, client_address)
        if isinstance(request, ssl.SSLSocket):
            try:
                # The peer needs the alert to finish a close-delimited response.
                # The TCP server closes the socket next, so do not wait for a reply.
                request.setblocking(False)
                request.unwrap()
            except OSError:
                pass


def start_https_server(*args, **kwargs):
    # This factory runs in the spawned HTTPS fixture process. Reuse the upstream
    # launcher, routes, and config while selecting the underlying TCP server.
    original = server.WebTestServer
    server.WebTestServer = WebTestServerWithTlsClosure
    try:
        return _upstream_start_https_server(*args, **kwargs)
    finally:
        server.WebTestServer = original
