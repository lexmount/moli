"""Parse the optional GC counters emitted by the DOM retention probe."""

import re

NATIVE_RECORD = re.compile(r"DOM_(MAINTENANCE_)?(GC|INDEX|ALLOC),")
NATIVE_FIELDS = {
    "GC": "dom_len live bound dead retired pre_us dispatch_us post_us".split(),
    "INDEX": "index_allocated id_high_water late_issued slot_bytes node_bytes".split(),
    "ALLOC": "immediate allocated writes blocks".split(),
}


def native_stats(logs):
    """Pair records in log order without charging scheduled work to CDP calls."""
    requests = []
    maintenance = []
    pending = None
    for line in logs:
        match = NATIVE_RECORD.search(line)
        if not match:
            continue
        scheduled, event = match.groups()
        values = map(int, line[match.end() :].strip().split(","))
        fields = dict(zip(NATIVE_FIELDS[event], values, strict=True))
        if event == "GC":
            if pending is not None:
                raise ValueError("missing DOM allocation counters before next GC")
            pending = (scheduled, fields)
            continue
        if pending is None or pending[0] != scheduled:
            raise ValueError(f"unmatched DOM {event} counters")
        stage = pending[1]
        if event == "INDEX":
            if "index_allocated" in stage:
                raise ValueError("duplicate DOM index counters")
            if not 0 <= fields["late_issued"] <= fields["id_high_water"]:
                raise ValueError("inconsistent deferred ID counters")
            stage.update(fields)
            continue
        pending = None
        if stage.pop("index_allocated", fields["allocated"]) != fields["allocated"]:
            raise ValueError("allocation count changed during the DOM index sample")
        if stage["live"] + stage["retired"] != fields["allocated"]:
            raise ValueError("inconsistent Oilpan node counters")
        if scheduled:
            maintenance.append(dict(after_request=len(requests), **stage, **fields))
        else:
            requests.append(dict(request=len(requests) + 1, **stage, **fields))
    if pending is not None:
        raise ValueError("missing final DOM allocation counters")
    if len(requests) != 5:
        raise ValueError(f"expected five explicit GC records, received {len(requests)}")
    return requests, maintenance
