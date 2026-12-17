import asyncio
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import AsyncMock, patch

from moli_cdp_smoke import profile_storage, serve
from moli_cdp_smoke.profile_storage import SIZE, check_trace


class ProfileStorageTest(unittest.TestCase):
    def test_trace_checks_each_anonymous_file_and_its_partition(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work).resolve()
            profile = root / "profile"
            log = root / "serve.123"
            opened = f'openat(AT_FDCWD, "profile/lock", O_RDWR|O_CREAT, 0600) = 5<{profile}/lock>\n'
            write = f'pwrite64(6<{profile}/moli-storage-a/#1>(deleted), "...", {SIZE}, 0) = {SIZE}\n'
            log.write_text(opened + write + write.replace("/moli-storage-a/", "/moli-storage-b/"))
            check_trace(root, "serve", profile, 2, 1, cwd=root)

            for reason, line in (
                ("fallback", f'mkdir("{root}/system-tmp/cache", 0700) = -1 ENOENT'),
                ("unlinked", 'openat(AT_FDCWD, "/tmp", O_RDWR|O_TMPFILE, 0600) = 8</tmp/#3>(deleted)'),
                ("relative", 'openat(AT_FDCWD, "cache", O_WRONLY|O_CREAT, 0600) = 9</var/tmp/cache>'),
                ("rename", 'rename("profile/file", "/tmp/file") = 0'),
            ):
                with self.subTest(reason=reason), self.assertRaisesRegex(AssertionError, "temp directory|outside"):
                    log.write_text(opened + write + line)
                    check_trace(root, "serve", profile, 1, 1, cwd=root)

            for spill in ("", write + write, write + write.replace("#1", "#2")):
                with self.subTest(spill=spill), self.assertRaisesRegex(AssertionError, "expected 2 partitions"):
                    log.write_text(opened + spill)
                    check_trace(root, "serve", profile, 2, 1, cwd=root)

            log.write_text(opened + "".join(write.replace("#1", f"#{i}") for i in range(4)))
            with self.assertRaisesRegex(AssertionError, "expected 1 partition"):
                check_trace(root, "serve", profile, 1, 4, cwd=root)

    def test_path_changes_use_cwd_and_each_directory_fd(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            root = Path(work).resolve()
            profile = root / "profile"
            log = root / "import.123"
            opened = f'openat(AT_FDCWD, "profile/lock", O_RDWR) = 5<{profile}/lock>\n'
            log.write_text(opened + "\n".join((
                'rename("profile/cache", "profile/other") = 0',
                f'mkdirat(AT_FDCWD<{root}>, "profile/cache", 0700) = 0',
                f'renameat2(9<{profile}>, "a, b", 8<{root}>, "profile/b", RENAME_NOREPLACE) = 0',
                f'linkat(9<{profile}>, "a", AT_FDCWD, "profile/b", 0) = 0',
                f'symlinkat("a", 9<{profile}>, "link") = 0',
                'mkdir("unrelated", 0700) = -1 EACCES (Permission denied)',
            )))
            check_trace(root, "import", profile, 0, 0, cwd=root)
            (root / "outside-link").symlink_to("profile/a")
            for line in (
                'rename("profile/cache", "outside-cache") = 0',
                f'mkdirat(9<{root}>, "outside-dir", 0700) = 0',
                f'rename("{profile}/cache", "{profile}/../outside-cache") = 0',
                f'renameat(9<{profile}>, "a", 8<{root}>, "b") = 0',
                f'linkat(8<{root}>, "a", 9<{profile}>, "b", 0) = 0',
                'symlink("profile/a", "outside-link") = 0',
                'mkdirat(9, "unresolved", 0700) = 0',
                'rename("profile/a", "truncated"...) = 0',
                'openat(AT_FDCWD, "file", O_WRONLY) = 6',
                'chdir("unknown") = 0',
            ):
                with self.subTest(line=line), self.assertRaises(AssertionError):
                    log.write_text(opened + line)
                    check_trace(root, "import", profile, 0, 0, cwd=root)


class ProfileStorageDeadlineTest(unittest.IsolatedAsyncioTestCase):
    async def test_cancelled_launch_removes_cache_before_server_is_available(self) -> None:
        with tempfile.TemporaryDirectory() as work:
            cache = Path(work) / "cache"
            cache.mkdir()
            with (
                patch.dict(os.environ, {serve.BROWSER_ENV: "moli"}),
                patch.object(serve, "moli_binary", return_value="moli"),
                patch.object(tempfile, "mkdtemp", return_value=str(cache)),
                patch.object(asyncio, "create_subprocess_exec", side_effect=asyncio.CancelledError),
                self.assertRaises(asyncio.CancelledError),
            ):
                await serve.start_moli_serve(extra_args=("--profile-dir", work))
            self.assertFalse(cache.exists())

    async def test_stalled_evaluate_times_out_and_stops_server(self) -> None:
        deadline = asyncio.timeout(None)

        async def stalled(_script):
            # Expire the real deadline exactly when evaluation stalls.
            deadline.reschedule(asyncio.get_running_loop().time())
            await asyncio.Event().wait()

        server = object()
        page = AsyncMock()
        page.evaluate.side_effect = stalled
        browser = AsyncMock()
        browser.contexts = [AsyncMock()]
        browser.contexts[0].new_page.return_value = page
        with (
            patch.object(asyncio, "timeout", return_value=deadline) as timeout,
            patch.object(profile_storage, "start_moli_serve", return_value=server),
            patch.object(profile_storage, "wait_for_browser_endpoint", return_value="endpoint"),
            patch.object(profile_storage, "async_playwright") as playwright,
            patch.object(profile_storage, "stop_browser") as stop,
        ):
            playwright.return_value.__aenter__.return_value.chromium.connect_over_cdp = AsyncMock(
                return_value=browser
            )
            with self.assertRaises(TimeoutError):
                await profile_storage.check_serve(Path("."), "http://localhost/", {})
            timeout.assert_called_once_with(30)
            page.evaluate.assert_awaited_once()
            stop.assert_awaited_once_with(server)
