from __future__ import annotations

import shutil
import subprocess
import unittest

from moli_benchmark.wpt_cross.wptrunner_resume import resume_arguments, resume_function


class ResumeArgumentsTests(unittest.TestCase):
    def test_testdriver_channel_keeps_nested_pointer_origins(self):
        url, callback, guard = resume_arguments("/pointer.html", "action-1")
        self.assertEqual(url, {"type": "string", "value": "/pointer.html"})
        self.assertEqual(callback["type"], "channel")
        self.assertEqual(callback["value"]["channel"], "action-1")
        self.assertEqual(guard, {"type": "string", "value": "action-1"})
        self.assertIsNone(callback["value"]["serializationOptions"]["maxObjectDepth"])


@unittest.skipUnless(shutil.which("node"), "JavaScript callback tests require Node.js")
class ResumeFunctionTests(unittest.TestCase):
    def test_installs_once_per_queue_and_channel(self):
        # The upstream resume script passes the last argument to the WPT queue.
        function = resume_function("""
            window.callback = arguments[arguments.length - 1];
            window.__wptrunner_process_next_event();
        """, is_testharness=True)
        self.run_script(function, """
            const messages = [];
            const send = value => messages.push(value);
            const first = () => resume("url", send, "first");
            first();  // Initial about:blank has no WPT queue.
            function newDocument() {
                window.__wptrunner_message_queue = {pending: []};
                window.__wptrunner_process_next_event = () => {
                    const queue = window.__wptrunner_message_queue;
                    if (!window.callback || !queue.pending.length) return;
                    const deliver = window.callback;
                    window.callback = null;
                    deliver(queue.pending.shift());
                };
            }
            function enqueue(message) {
                window.__wptrunner_message_queue.pending.push(message);
                window.__wptrunner_process_next_event();
            }

            newDocument();
            enqueue("one");
            first();
            // DOMContentLoaded arrives while the first result is in transit.
            first();
            enqueue("two");
            assert.deepEqual(messages, ["one"]);
            resume("url", send, "second");
            assert.deepEqual(messages, ["one", "two"]);

            newDocument();
            resume("url", send, "second");
            enqueue("new document");
            assert.deepEqual(messages, ["one", "two", "new document"]);
        """)

    def test_crashtest_needs_no_message_queue(self):
        function = resume_function("arguments[1](arguments[0]);", is_testharness=False)
        self.run_script(function, """
            let message;
            resume("url", value => message = value, "first");
            assert.equal(message, "url");
        """)

    def run_script(self, function, test):
        script = 'const assert = require("node:assert/strict"); const window = {};\n'
        script += f"const resume = {function};\n{test}"
        subprocess.run(["node", "-e", script], check=True, timeout=10)
