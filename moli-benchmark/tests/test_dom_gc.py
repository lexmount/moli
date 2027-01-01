"""Check native collection attribution without launching a renderer."""

import unittest

from moli_benchmark.dom_gc import native_stats


EXPLICIT = ["stderr: DOM_GC,12,5,0,0,7,2,3,4", "stderr: DOM_ALLOC,7,12,0,1"]
SCHEDULED = [line.replace("DOM_", "DOM_MAINTENANCE_") for line in EXPLICIT]
INDEX = "DOM_INDEX,12,8,1,8,168"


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

    def test_index_counts_follow_the_correct_collection(self):
        indexed = [EXPLICIT[0], INDEX, EXPLICIT[1]]
        background = [SCHEDULED[0], INDEX.replace("DOM_", "DOM_MAINTENANCE_"), SCHEDULED[1]]
        requests, maintenance = native_stats(EXPLICIT + background + indexed * 4)
        self.assertNotIn("id_high_water", requests[0])
        self.assertEqual(requests[1]["id_high_water"], 8)
        self.assertEqual(requests[1]["late_issued"], 1)
        self.assertEqual(requests[1]["slot_bytes"], 8)
        self.assertEqual(maintenance[0]["node_bytes"], 168)
        self.assertEqual(maintenance[0]["after_request"], 1)
        self.assertNotIn("index_allocated", requests[1])

    def test_bad_counts_and_unmatched_pairs(self):
        for logs in (
            EXPLICIT * 4 + SCHEDULED,
            EXPLICIT * 6,
            EXPLICIT[::-1] + EXPLICIT * 4,
            [EXPLICIT[0], SCHEDULED[1]] + EXPLICIT * 4,
            EXPLICIT * 5 + SCHEDULED[:1],
            EXPLICIT * 5 + [SCHEDULED[0], "DOM_MAINTENANCE_ALLOC,7,11,0,1"],
            EXPLICIT * 5 + [SCHEDULED[0], "DOM_MAINTENANCE_ALLOC,7,12,0"],
            [INDEX] + EXPLICIT * 5,
            [EXPLICIT[0], INDEX, INDEX, EXPLICIT[1]] + EXPLICIT * 4,
            [SCHEDULED[0], INDEX, SCHEDULED[1]] + EXPLICIT * 5,
            [EXPLICIT[0], "DOM_INDEX,11,8,1,8,168", EXPLICIT[1]] + EXPLICIT * 4,
            [EXPLICIT[0], "DOM_INDEX,12,8,9,8,168", EXPLICIT[1]] + EXPLICIT * 4,
            [EXPLICIT[0], "DOM_INDEX,12,8,1,8", EXPLICIT[1]] + EXPLICIT * 4,
        ):
            with self.subTest(logs=logs), self.assertRaises(ValueError):
                native_stats(logs)


if __name__ == "__main__":
    unittest.main()
