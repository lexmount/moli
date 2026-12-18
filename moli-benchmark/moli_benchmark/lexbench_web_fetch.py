"""Default, version-locked LexBench-Web-Fetch v5.0.0 Main-content profile.

Webstone owns collection, deadline enforcement, task-failure retries and scoring.
Only category-wide native Moli options are selected here.
"""
from __future__ import annotations

import argparse
import copy
import hashlib
import inspect
import json
from pathlib import Path
import platform
import re
import subprocess
import sys

COUNTS = {
    "web": 102, "dynamic": 100, "risk_control": 100, "document": 10,
    "web_media": 17, "media_file": 3, "challenge": 100, "articles": 100,
}

# Frozen from the v1.1.31 conservative profile; URL is always the final argument.
NATIVE_ARGUMENTS = {
    "web": (
        'fetch --dump html --wait-until done --timeout-ms 45000 --fail-with-body --mock '
        '--disable-css --disable-js --block-private-networks --log-level info'
    ).split(),
    "dynamic": (
        'fetch --dump html --wait-until domstable --timeout-ms 45000 --fail-with-body --realtime '
        '--viewport 1920x6000 --with-frames --with-base --delay-ms 1500 --block-private-networks '
        '--log-level info'
    ).split(),
    "risk_control": (
        'fetch --dump html --wait-until domstable --timeout-ms 45000 --fail-with-body --realtime '
        '--viewport 1920x12000 --disable-css --with-frames --with-base --delay-ms 5000 '
        '--block-private-networks --log-level info'
    ).split(),
    "document": (
        'fetch --wait-until done --timeout-ms 45000 --fail-with-body --block-private-networks '
        '--log-level info'
    ).split(),
    "web_media": (
        'fetch --dump html --wait-until done --timeout-ms 45000 --fail-with-body --mock '
        '--with-frames --with-base --delay-ms 1500 --block-private-networks --log-level info'
    ).split(),
    "media_file": (
        'fetch --timeout-ms 45000 --block-private-networks --log-level info'
    ).split(),
    "challenge": (
        'fetch --dump html --wait-until domcontentloaded --timeout-ms 45000 --fail-with-body --mock '
        '--disable-css --with-frames --with-base --delay-ms 5000 --block-private-networks '
        '--log-level info'
    ).split(),
    "articles": (
        'fetch --dump html --wait-until domcontentloaded --timeout-ms 45000 --fail-with-body --mock '
        '--disable-css --with-frames --with-base --delay-ms 1500 --block-private-networks '
        '--log-level info'
    ).split(),
}

DATASET_REVISION = "31fd629749024d2c44d10c00c45d56146af2a1d6"
RAW_DATASET_SHA256 = "15e7ce0b7b9ee3d1a07dd881501d89b82772b340086bd24840b793fcd6280c4a"
MAIN_DATASET_SHA256 = "fdaf58dec871ca60ca1d13741eac0c2f60dd41f915d226b01f50da534fd366c3"
HTML_DECLARATIONS = {
    "access-restrictions--stackoverflow-sorted-array-question",
    "dynamic-content--quotes-js-page-2",
}


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def family(case: dict) -> str:
    if case.get("task_kind") == "file":
        return "media_file"
    return "web_media" if case["track"] in {"image", "video"} else case["track"]


def prepare_dataset(path: Path) -> dict:
    if path.is_dir():
        path = path / "definitions/evaluation/category-balanced/dataset.json"
    if digest(path) not in {RAW_DATASET_SHA256, MAIN_DATASET_SHA256}:
        raise ValueError("Expected the pinned v5.0.0 category-balanced export; dataset hash differs")
    dataset = json.loads(path.read_text(encoding="utf-8"))
    for case in dataset["cases"]:
        if not case.get("source_benchmark", {}).get("input_media_kind"):
            if case["id"] not in HTML_DECLARATIONS:
                raise ValueError("Missing independently declared input media kind")
            case.setdefault("source_benchmark", {})["input_media_kind"] = "html_page"
    dataset["content_scope"] = dataset["scoring_scope"] = "main"
    dataset["comparison"]["requested_score_scope"] = "main"
    return dataset


def category_arguments(path: Path | None) -> dict:
    """Apply explicit whole-category replacements to the recommended defaults."""
    arguments = copy.deepcopy(NATIVE_ARGUMENTS)
    if path is None:
        return arguments
    overrides = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(overrides, dict) or set(overrides) - set(COUNTS):
        raise ValueError("Category config must map known family names to complete native argument lists")
    switches = {"--mock", "--lazy", "--realtime", "--with-frames", "--with-base",
                "--disable-css", "--disable-js", "--fail-with-body", "--image", "--font", "--resource",
                "--block-private-networks"}
    values = {"--dump", "--wait-until", "--timeout-ms", "--viewport", "--delay-ms",
              "--redirect-wait-ms", "--log-level"}
    for category, argv in overrides.items():
        if not isinstance(argv, list) or not argv or argv[0] != "fetch" or any(not isinstance(x, str) for x in argv):
            raise ValueError("Each category must provide native arguments beginning with fetch, without binary or URL")
        options = {}
        index = 1
        while index < len(argv):
            flag = argv[index]
            if flag in options:
                raise ValueError("Duplicate category option: " + flag)
            if flag in switches:
                options[flag] = True
                index += 1
            elif flag in values and index + 1 < len(argv):
                options[flag] = argv[index + 1]
                index += 2
            else:
                raise ValueError("Unsupported category option: " + flag)
        if options.get("--timeout-ms") != "45000":
            raise ValueError("Every category must retain --timeout-ms 45000")
        if options.get("--block-private-networks") is not True or options.get("--log-level") != "info":
            raise ValueError("Retain --block-private-networks and --log-level info")
        if options.get("--dump", "html") not in {"html", "markdown"}:
            raise ValueError("Native text output must be html or markdown; omit --dump for auto output")
        if options.get("--wait-until", "done") not in {"done", "load", "domcontentloaded", "networkidle", "domstable"}:
            raise ValueError("Invalid wait strategy")
        if sum(flag in options for flag in ("--mock", "--lazy", "--realtime")) > 1:
            raise ValueError("Select only one layout mode per category")
        if "--viewport" in options and not re.fullmatch(r"[1-9][0-9]*x[1-9][0-9]*", options["--viewport"]):
            raise ValueError("Invalid viewport")
        for flag in ("--delay-ms", "--redirect-wait-ms"):
            if flag in options and not options[flag].isdigit():
                raise ValueError("Invalid millisecond duration: " + flag)
        # Canonical adapter order makes harmless JSON option ordering irrelevant.
        normalized = ["fetch"]
        for flag in ("--dump", "--wait-until"):
            if flag in options:
                normalized += [flag, options[flag]]
        normalized += ["--timeout-ms", "45000"]
        for flag, value in options.items():
            if flag not in {"--dump", "--wait-until", "--timeout-ms", "--block-private-networks", "--log-level"}:
                normalized += [flag] if value is True else [flag, value]
        normalized += ["--block-private-networks", "--log-level", "info"]
        arguments[category] = normalized
    return arguments


def provider_config(category: str, binary: Path, version: str, library: Path, arguments: list[str]) -> dict:
    extra = arguments[arguments.index("--timeout-ms"):arguments.index("--block-private-networks")]
    wait = arguments[arguments.index("--wait-until") + 1] if "--wait-until" in arguments else "done"
    native = {
        "native_output": arguments[arguments.index("--dump") + 1] if "--dump" in arguments else "auto",
        "wait_until": wait, "dynamic_wait_until": wait,
        "native_extra_arguments": extra,
    }
    if category == "document":
        # The pinned adapter retains --wait-until for auto document output when
        # extras are declared by media kind. All media kinds get identical flags.
        native.pop("native_extra_arguments")
        native["native_extra_arguments_by_media_kind"] = {
            kind: list(extra) for kind in (
                "direct_docx", "direct_image", "direct_media", "direct_pdf", "direct_text", "html_page"
            )
        }
    return {"providers": {"moli-webfetch": {
        "type": "moli_webfetch", "engine": "moli", "label": version,
        "binary": str(binary), "expected_binary_sha256": digest(binary),
        "expected_reported_version": version,
        "dns_mode": "public_doh", "native_dns_library": str(library),
        "uniform_native_parameters": True, "block_private_networks": True,
        "log_level": "info", "retain_complete_diagnostic_log": True,
        "max_bytes": 100000000, "max_diagnostic_bytes": 100000000,
        **native,
    }}}


def validate_adapter(dataset_path: Path, configs: dict, arguments: dict) -> dict:
    # Fail before network calls when an older adapter ignores native options.
    try:
        from harness.web_fetch.config import load_dataset
        from harness.web_fetch.providers.moli import MoliWebFetchProvider
        from harness.web_fetch.network_dns import validate_native_dns_library
    except ImportError as error:
        raise RuntimeError("Run in a Webstone Python environment with the native Moli adapter") from error
    _, cases = load_dataset(dataset_path, content_scope="main", scoring_scope="main")
    providers = {f: MoliWebFetchProvider("moli-webfetch", c["providers"]["moli-webfetch"])
                 for f, c in configs.items()}
    validate_native_dns_library(next(iter(configs.values()))["providers"]["moli-webfetch"]["native_dns_library"])
    for case in cases:
        category = family({"track": case.track, "task_kind": case.task_kind})
        if list(providers[category].native_cli_command(case)[1:-1]) != arguments[category]:
            raise ValueError("Webstone adapter does not reproduce the requested " + category + " arguments")
    return {"provider_source_sha256": digest(Path(inspect.getfile(MoliWebFetchProvider))),
            "validated_native_commands": len(cases)}


def run(args: argparse.Namespace) -> int:
    dataset = prepare_dataset(args.dataset)
    groups = {f: [c["id"] for c in dataset["cases"] if family(c) == f] for f in COUNTS}
    if len({c["id"] for c in dataset["cases"]}) != 532 or {f: len(v) for f, v in groups.items()} != COUNTS:
        raise ValueError("The complete 532-task population is required")
    arguments = category_arguments(args.category_config)
    binary = args.moli_bin.expanduser().resolve(strict=True)
    library = args.native_dns_library.expanduser().resolve(strict=True)
    version = subprocess.check_output([str(binary), "--version"], text=True, timeout=45).strip()
    configs = {f: provider_config(f, binary, version, library, arguments[f]) for f in COUNTS}
    output = args.output_dir.expanduser().resolve()
    output.mkdir(parents=True, exist_ok=False)
    def save(name, value):
        (output / name).write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    save("dataset.json", dataset)
    if digest(output / "dataset.json") != MAIN_DATASET_SHA256:
        raise ValueError("Prepared input differs from the recorded Main-content contract")
    adapter = validate_adapter(output / "dataset.json", configs, arguments)
    save("category-arguments.json", arguments)
    commands = []
    for category, config in configs.items():
        config_path = output / (category + ".json")
        save(config_path.name, config)
        commands.append([sys.executable, "-m", "harness.cli", "webfetch", "run", "--certified",
                         "--dataset", str(output / "dataset.json"),
                         "--providers", "moli-webfetch", "--provider-config", str(config_path),
                         "--case-ids", ",".join(groups[category]),
                         "--timeout", "45", "--max-failure-retries", "1", "--workers", "4",
                         "--retrieval-mode", "native",
                         "--output", str(output / (category + "-run")),
                         "--work-root", str(output / (category + "-work"))])
    save("plan.json", {"benchmark": "LexBench-Web-Fetch", "version": "5.0.0",
         "content_scope": "main", "tasks": 532, "category_counts": COUNTS,
         "parameter_profile": "custom" if args.category_config else "recommended",
         "category_arguments_sha256": digest(output / "category-arguments.json"),
         "dataset_sha256": MAIN_DATASET_SHA256, "dataset_source_revision": DATASET_REVISION,
         "moli_version": version,
         "platform": platform.platform(), "python_version": platform.python_version(),
         "webstone_adapter": adapter, "native_dns_library_sha256": digest(library),
         "moli_binary_sha256": digest(binary), "timeout_seconds": 45,
         "max_failure_retries": 1, "max_in_flight": 4,
         "score_authority": "final physical attempt; no best-of selection",
         "provider_config_sha256": {f: digest(output / (f + ".json")) for f in COUNTS},
         "commands": commands})
    if not args.prepare_only:
        # Categories run serially, with Webstone admitting at most four calls.
        # Never add a wrapper retry: Webstone owns task-failure retries.
        for command in commands:
            subprocess.run(command, check=True)
    print(output)
    return 0


def register(subparsers) -> None:
    parser = subparsers.add_parser("lexbench-web-fetch", help="run the default LexBench v5.0.0 Main-content profile through Webstone")
    parser.add_argument("--dataset", type=Path, required=True)
    parser.add_argument("--moli-bin", type=Path, required=True)
    parser.add_argument("--native-dns-library", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--category-config", type=Path, help="JSON whole-category native argument overrides; unspecified categories use recommended defaults")
    parser.add_argument("--prepare-only", action="store_true", help="validate and save commands without collecting responses")
    parser.set_defaults(func=run)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(allow_abbrev=False)
    register(parser.add_subparsers(dest="command", required=True))
    arguments = parser.parse_args()
    raise SystemExit(run(arguments))
