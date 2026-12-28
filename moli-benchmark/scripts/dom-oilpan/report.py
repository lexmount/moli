"""Print cross-engine medians or the most sampled frames of a profile directory."""

import argparse
import csv
import json
from collections import Counter, defaultdict
from pathlib import Path


def timings(path, reference, candidate):
    groups = defaultdict(dict)
    with path.open() as stream:
        for row in csv.DictReader(stream):
            groups[(row["group"], row["case"], row["stage"])][row["engine"]] = row

    def value(row, unit):
        if unit == "ms" and float(row["ms"]) == 0:
            return "<tick"
        return f"{float(row[unit]):.3f}"

    print(f"{'Operation':38}  {'unit':12} {reference:>11} {candidate:>11}  ratio")
    for (group, name, stage), pair in groups.items():
        left, right = pair[reference], pair[candidate]
        # Compare a whole stage for mixed work. Only convert runs of
        # homogeneous operations to nanoseconds per operation.
        whole = group in ("index", "field") or stage != "total"
        column = "ms" if whole else "ns_per_op"
        unit = "ms" if whole else "ns/" + left["unit"]
        baseline, elapsed = float(left[column]), float(right[column])
        ratio = f"{elapsed / baseline:.2f}x" if baseline and elapsed else "—"
        label = name if stage == "total" else f"  {name}.{stage}"
        print(
            f"{label:38}  {unit:12} {value(left, column):>11} {value(right, column):>11}  {ratio}"
        )


def profiles(directory):
    files = sorted(directory.glob("*.cpuprofile"))
    if not files:
        raise ValueError("no component results or CPU profiles")
    for path in files:
        data = json.loads(path.read_text())
        names = {
            n["id"]: n["callFrame"]["functionName"] or "(anonymous)"
            for n in data["nodes"]
        }
        samples = data["samples"]
        counts = Counter(names[s] for s in samples)
        print(path.stem, len(samples), "samples")
        for name, count in counts.most_common(8):
            print(f"  {100 * count / len(samples):5.1f}%  {count:6}  {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--reference", default="chromium")
    parser.add_argument("--candidate", default="candidate")
    args = parser.parse_args()
    path = args.directory / "components.csv"
    if path.is_file():
        timings(path, args.reference, args.candidate)
    else:
        profiles(args.directory)


if __name__ == "__main__":
    main()
