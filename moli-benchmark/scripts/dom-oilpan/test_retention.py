"""Check native collection attribution without launching a renderer."""

import unittest

from retention import native_stats


EXPLICIT = ["stderr: DOM_GC,12,5,0,0,7,2,3,4", "stderr: DOM_ALLOC,7,12,0,1"]
SCHEDULED = [line.replace("DOM_", "DOM_MAINTENANCE_") for line in EXPLICIT]


class NativeStatsTests(unittest.TestCase):
    def test_only_explicit(self):
        requests, maintenance = native_stats(EXPLICIT * 5)
        self.assertEqual([row["request"] for row in requests], [1, 2, 3, 4, 5])
        self.assertEqual(maintenance, [])

    def test_scheduled_pairs_keep_log_order(self):
        logs = SCHEDULED + EXPLICIT * 2 + SCHEDULED * 2 + EXPLICIT * 3 + SCHEDULED
        logs.insert(1, "unrelated log line")
        requests, maintenance = native_stats(logs)
        self.assertEqual(len(requests), 5)
        self.assertEqual([row["after_request"] for row in maintenance], [0, 2, 2, 5])
        self.assertEqual(maintenance[1]["allocated"], 12)

    def test_bad_counts_and_unmatched_pairs(self):
        for logs in (
            EXPLICIT * 4 + SCHEDULED,
            EXPLICIT * 6,
            EXPLICIT[::-1] + EXPLICIT * 4,
            [EXPLICIT[0], SCHEDULED[1]] + EXPLICIT * 4,
            EXPLICIT * 5 + SCHEDULED[:1],
            EXPLICIT * 5 + [SCHEDULED[0], "DOM_MAINTENANCE_ALLOC,7,11,0,1"],
            EXPLICIT * 5 + [SCHEDULED[0], "DOM_MAINTENANCE_ALLOC,7,12,0"],
        ):
            with self.subTest(logs=logs), self.assertRaises(ValueError):
                native_stats(logs)


if __name__ == "__main__":
    unittest.main()
