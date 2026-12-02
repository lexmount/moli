"""Measure synchronous single-subtree layout through the release Moli CLI on Linux.

Pass binaries built at the baseline and candidate revisions with the same
release profile. The JSON output keeps the samples and phase medians. A
trace-free run measures JavaScript latency, and a separate run checks which
path executed and measures the native layout phases.
"""

import argparse
import hashlib
import http.server
import json
import mmap
import os
import platform
import re
import statistics
import subprocess
import threading
from collections import Counter
from pathlib import Path

import single_subtree_workloads as workloads


def workload(case, warmup, edits):
    return f"""(() => {{
      {workloads.BINDINGS}
      {case.setup}
      const read = () => {case.read};
      const offValue = JSON.stringify({json.dumps(case.before)});
      const onValue = JSON.stringify({json.dumps(case.after)});
      function check(value, expected) {{
        if (JSON.stringify(value) !== expected)
          throw new Error("Geometry mismatch: " + JSON.stringify(value) + " versus " + expected);
      }}
      check(read(), offValue);
      function update(on) {{
        {case.edit}
        return read();
      }}
      for (let i = 0; i < {warmup}; i++) {{
        const on = i % 2 === 0;
        check(update(on), on ? onValue : offValue);
      }}
      const samples = [], geometry = [];
      const started = performance.now();
      for (let i = 0; i < {edits}; i++) {{
        const on = i % 2 === 0;
        const editStarted = performance.now();
        const value = update(on);
        samples.push(performance.now() - editStarted);
        check(value, on ? onValue : offValue);
        geometry.push(value);
      }}
      return JSON.stringify({{
        samples, geometry, batch_ms: performance.now() - started,
        viewport: [innerWidth, innerHeight, devicePixelRatio]
      }});
    }})()"""


def parse_trace(log, warmup, edits):
    passes = []
    pending = []
    for line in log.splitlines():
        stage = re.search(r'\bstage="([^"]+)"', line)
        if not stage:
            continue
        name = stage[1]
        fields = dict(re.findall(r"\b(\w+)=(\d+)\b", line))
        fields = {key: int(value) for key, value in fields.items()}
        if name == "layout_pass":
            if re.search(r"\breason=SynchronousGeometry\b", line):
                fields["local_roots"] = fields.get(
                    "subtree_layout_root_count",
                    sum(
                        event["stage"] == "layout_positioned_subtree"
                        for event in pending
                    ),
                )
                fields["subtree_events"] = pending
                passes.append(fields)
            pending = []
        elif name.startswith("layout_subtree_") or name == "layout_positioned_subtree":
            reason = re.search(r"\breason=(\w+)", line)
            pending.append(
                {"stage": name, **fields, **({"reason": reason[1]} if reason else {})}
            )
    # The initial read can force a synchronous pass if readiness did not
    # already publish the page. Every changed iteration must force one pass.
    if len(passes) not in (warmup + edits, warmup + edits + 1):
        raise ValueError(f"Expected {warmup + edits} edit passes, found {len(passes)}")
    return passes[-edits:]


def verify_binary(binary, revision):
    if not re.fullmatch(r"[a-f0-9]{40}", revision):
        raise ValueError(f"Expected a full Git revision for {binary}")
    with binary.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
        with mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
            if data.find(revision.encode()) == -1:
                raise ValueError(f"{binary} does not embed {revision}")
    return {"path": str(binary), "revision": revision, "sha256": digest}


def validate_scope_trace(passes, expected_roots, expected_rejection, label):
    for item in passes:
        if item["local_roots"] != expected_roots:
            raise ValueError(f"Unexpected subtree path in {label}")
        if expected_rejection is not None and not any(
            event.get("reason") == expected_rejection
            for event in item["subtree_events"]
        ):
            raise ValueError(f"Missing {expected_rejection} rejection in {label}")


def one_run(binary, url, case, warmup, edits, cpu, profile, log_path):
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("MOLI_") and not key.lower().endswith("_proxy")
    }
    env.update(TOKIO_WORKER_THREADS="2", NO_COLOR="1")
    if profile:
        env["MOLI_CPU_PROFILE"] = "1"
    command = [
        "taskset",
        "-c",
        str(cpu),
        str(binary),
        "fetch",
        "--realtime",
        "--viewport",
        "1280x720",
        "--log-level",
        "info" if profile else "error",
        "--http-no-proxy",
        "*",
        "--eval-file",
        "-",
        url,
    ]
    if case.scrollbars:
        command.append("--scrollbars")
    with log_path.open("w") as log:
        output = subprocess.run(
            command,
            input=workload(case, warmup, edits),
            stdout=subprocess.PIPE,
            stderr=log,
            text=True,
            env=env,
            check=True,
            timeout=90,
        )
    result = json.loads(output.stdout)
    if result["viewport"] != [1280, 720, 1]:
        raise ValueError(f"Unexpected viewport {result['viewport']}")
    if len(result["samples"]) != edits or len(result["geometry"]) != edits:
        raise ValueError("Missing JavaScript samples")
    if profile:
        result["passes"] = parse_trace(log_path.read_text(), warmup, edits)
    return result


def percentile(values, fraction):
    ordered = sorted(values)
    index = min(int(len(ordered) * fraction), len(ordered) - 1)
    return ordered[index]


def summarize(runs):
    traced = [run["result"]["passes"] for run in runs if run["profile"]]
    wall = [run["result"] for run in runs if not run["profile"]]
    passes = [item for batch in traced for item in batch]
    events = [event for item in passes for event in item["subtree_events"]]
    reasons = Counter(
        event["reason"]
        for event in events
        if event["stage"] == "layout_subtree_rejected"
    )
    scoped = {
        field: statistics.median(values)
        for field in (
            "member_count",
            "selection_us",
            "refresh_us",
            "graph_us",
            "solve_us",
            "overflow_us",
        )
        if (
            values := [
                event[field]
                for event in events
                if field in event
                and (
                    field != "member_count"
                    or event["stage"] == "layout_subtree_numeric"
                )
            ]
        )
    }
    return {
        "script_us_per_edit": statistics.median(
            result["batch_ms"] * 1000 / len(result["samples"]) for result in wall
        ),
        "subtree_hits": sum(item["local_roots"] for item in passes),
        "traced_edits": len(passes),
        "reject_reasons": reasons,
        "scope_p50": scoped,
        "graph_builds": sum(event.get("graph_build_count", 0) for event in events),
        **{
            field: {
                "p50": statistics.median(
                    statistics.median(item[field] for item in batch) for batch in traced
                ),
                "p95": statistics.median(
                    percentile([item[field] for item in batch], 0.95)
                    for batch in traced
                ),
            }
            for field in (
                "box_tree_us",
                "inline_preparation_us",
                "numeric_layout_us",
                "projection_us",
                "total_us",
            )
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--baseline-sha", required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--candidate-sha", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--cpu", type=int, default=min(os.sched_getaffinity(0)))
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--profile-runs", type=int, default=5)
    parser.add_argument("--edits", type=int, default=96)
    parser.add_argument("--warmup", type=int, default=24)
    parser.add_argument("--outside", type=int, nargs="+", default=[128, 1024])
    parser.add_argument(
        "--cases", choices=workloads.CASES, nargs="+", default=list(workloads.CASES)
    )
    args = parser.parse_args()
    if args.cpu not in os.sched_getaffinity(0):
        parser.error("CPU is outside the allowed affinity")
    if min(args.runs, args.profile_runs, args.edits, args.warmup) < 1:
        parser.error("Runs, edits, and warmup must be positive")
    if args.warmup % 2 or min(args.outside) < 0:
        parser.error("Warmup must be even and outside counts must be nonnegative")
    binaries = {
        "baseline": args.baseline.resolve(),
        "candidate": args.candidate.resolve(),
    }
    evidence = {
        "binaries": {
            name: verify_binary(binary, getattr(args, f"{name}_sha"))
            for name, binary in binaries.items()
        },
        "driver_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "workload_sha256": hashlib.sha256(
            Path(workloads.__file__).read_bytes()
        ).hexdigest(),
        "platform": platform.platform(),
        "cpu": args.cpu,
        "edits": args.edits,
        "warmup": args.warmup,
        "outside": args.outside,
        "runs": [],
        "summary": {},
    }
    args.output.mkdir(parents=True, exist_ok=False)
    pages = {
        f"/{name}/{outside}": workloads.fixture(workloads.CASES[name], outside)
        for name in args.cases
        for outside in args.outside
    }

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path not in pages:
                self.send_error(404)
                return
            body = pages[self.path]
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        server_thread = threading.Thread(target=server.serve_forever, daemon=True)
        server_thread.start()
        report = args.output / "results.json"
        report.write_text(json.dumps(evidence, indent=2) + "\n")
        try:
            for path, page in pages.items():
                _, name, outside = path.split("/")
                case = workloads.CASES[name]
                samples = {"baseline": [], "candidate": []}
                for profile, repetitions in [
                    (False, args.runs),
                    (True, args.profile_runs),
                ]:
                    for trial in range(repetitions):
                        order = (
                            list(binaries)
                            if trial % 2 == 0
                            else list(reversed(binaries))
                        )
                        for build in order:
                            label = f"{name}-{outside}-{build}-{'trace' if profile else 'wall'}-{trial}"
                            log_path = args.output / f"{label}.log"
                            row = {
                                "case": name,
                                "outside": int(outside),
                                "build": build,
                                "profile": profile,
                                "trial": trial,
                                "log": log_path.name,
                            }
                            evidence["runs"].append(row)
                            try:
                                result = one_run(
                                    binaries[build],
                                    f"http://127.0.0.1:{server.server_port}{path}",
                                    case,
                                    args.warmup,
                                    args.edits,
                                    args.cpu,
                                    profile,
                                    log_path,
                                )
                                row["result"] = result
                                if profile:
                                    validate_scope_trace(
                                        result["passes"],
                                        int(getattr(case, f"{build}_local")),
                                        case.candidate_rejection
                                        if build == "candidate"
                                        else None,
                                        label,
                                    )
                                samples[build].append(row)
                            except Exception as error:
                                row["error"] = str(error)
                                raise
                evidence["summary"][f"{name}/{outside}"] = {
                    "fixture_sha256": hashlib.sha256(page).hexdigest(),
                    **{build: summarize(runs) for build, runs in samples.items()},
                }
                report.write_text(json.dumps(evidence, indent=2) + "\n")
                print(f"{name}/{outside} complete", flush=True)
        finally:
            report.write_text(json.dumps(evidence, indent=2) + "\n")
            server.shutdown()
            server_thread.join()


if __name__ == "__main__":
    main()
