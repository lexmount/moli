import tempfile
import unittest
from pathlib import Path

from moli_cdp_smoke.profile_storage import SIZE, check_trace


class ProfileStorageTest(unittest.TestCase):
    def test_trace_distinguishes_profile_pools_from_temp_and_memory_fallback(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            profile = root / "profile"
            log = root / "serve.123"
            opened = f'openat(AT_FDCWD, "profile/lock", O_RDWR|O_CREAT, 0600) = 5<{profile}/lock>\n'
            write = f'pwrite64(6<{profile}/moli-storage-a/#1>(deleted), "...", {SIZE}, 0) = {SIZE}\n'
            log.write_text(opened + write + write.replace("storage-a", "storage-b"))
            check_trace(root, "serve", profile, 2, 1)

            for reason, line in (
                ("fallback", f'mkdir("{root}/system-tmp/cache", 0700) = -1 ENOENT'),
                ("unlinked", 'openat(AT_FDCWD, "/tmp", O_RDWR|O_TMPFILE, 0600) = 8</tmp/#3>(deleted)'),
                ("relative", 'openat(AT_FDCWD, "cache", O_WRONLY|O_CREAT, 0600) = 9</var/tmp/cache>'),
                ("rename", 'rename("profile/file", "/tmp/file") = 0'),
            ):
                with self.subTest(reason=reason), self.assertRaisesRegex(AssertionError, "temp directory|outside"):
                    log.write_text(opened + write + line)
                    check_trace(root, "serve", profile, 1, 1)

            for spill in ("", write + write):
                with self.subTest(spill=spill), self.assertRaisesRegex(AssertionError, "expected 2 pools"):
                    log.write_text(opened + spill)
                    check_trace(root, "serve", profile, 2, 1)
