#!/usr/bin/env python3
"""Pack the public-domain IRCAM sample arrays from the pinned Gecko source."""

import hashlib
import re
import struct
import sys
from pathlib import Path

SOURCE_SHA256 = "71fa1e35e8d2e206da143d4d5bc2ff41efb2c6d83e719e0c9f167c503c955539"
ROWS = dict(zip((315, 330, 345, 0, 15, 30, 45, 60, 75, 90), (24,) * 7 + (12, 6, 1)))


def main(source, output):
    source_bytes = Path(source).read_bytes()
    if hashlib.sha256(source_bytes).hexdigest() != SOURCE_SHA256:
        raise ValueError("Unexpected IRC_Composite_C_R0195-incl.cpp revision")

    bands = re.findall(
        r"const int16_t irc_composite_c_r0195_p(\d{3})\[\]\[256\] =\s*\{(.*?)\};",
        source_bytes.decode(),
        re.DOTALL,
    )
    if tuple(int(elevation) for elevation, _ in bands) != tuple(ROWS):
        raise ValueError("Unexpected elevation order")

    pcm = bytearray()
    for elevation, band in bands:
        responses = re.findall(
            r"/\* IRC_Composite_C_R0195_T(\d{3})_P(\d{3})\.wav \*/\s*\{([^}]+)\}",
            band,
        )
        count = ROWS[int(elevation)]
        if len(responses) != count:
            raise ValueError(f"Unexpected number of measurements at elevation {elevation}")
        for index, (azimuth, row, samples) in enumerate(responses):
            if row != elevation or int(azimuth) != index * 360 // count:
                raise ValueError(f"Unexpected azimuth order at elevation {elevation}")
            pcm.extend(struct.pack("<256h", *(int(sample) for sample in samples.split(","))))

    Path(output).write_bytes(pcm)


if __name__ == "__main__":
    main(*sys.argv[1:])
