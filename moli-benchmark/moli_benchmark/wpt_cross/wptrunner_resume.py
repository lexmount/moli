"""Build the short BiDi call that resumes the upstream WPT message queue."""


# DOMContentLoaded can race the first script.message. A second install
# after the queue has consumed its callback would send the next action to
# the previous channel. A replacement document has its own queue.
_TESTHARNESS_GUARD = """
    const queue = window.__wptrunner_message_queue;
    if (!queue || typeof window.__wptrunner_process_next_event !== "function") return;
    if (queue.moliResumeChannel === channel) return;
    queue.moliResumeChannel = channel;
"""


def resume_arguments(url: str, channel: str) -> list[dict]:
    # The selectors array of a pointer action's element origin is already
    # eight containers deep. A truncated BiDi value cannot be deserialized.
    return [
        {"type": "string", "value": url},
        {"type": "channel", "value": {"channel": channel, "serializationOptions": {"maxObjectDepth": None}}},
        {"type": "string", "value": channel},
    ]


def resume_function(script_resume: str, is_testharness: bool) -> str:
    guard = _TESTHARNESS_GUARD if is_testharness else ""
    return f"function(url, send, channel) {{ {guard} (function() {{ {script_resume}\n }})(url, send); }}"
