# DevTools frontend

molio embeds the built web application from [DevTools revision 40da9a2f](https://github.com/ChromeDevTools/devtools-frontend/tree/40da9a2f224cd64c35cc55d804891e70885339ba), pinned by [Chromium 159.0.8154.59](https://chromium.googlesource.com/chromium/src/+/refs/tags/159.0.8154.59/DEPS). The original license and dependency notices are in [LICENSE](LICENSE) and [NOTICE](NOTICE). A running molio debugging server also exposes them at `/devtools/frontend/NOTICE`.

The Rust build reads checked-in files only. Each line in `resources.txt` lists the path, compressed byte count and SHA-256 of one uncompressed resource. `resources.gz` concatenates the corresponding gzip members in order. The server serves each member directly from the executable. Changes to the host belong in [the desktop integration](../../src/devtools), outside these upstream files.

## Verify the checked-in bundle

```sh
python3 client/molio/vendor/devtools/update.py --verify
```

## Update the upstream version

Only maintainers refreshing the vendored application need an upstream build. Start from the [Linux x64 Chrome for Testing archive](https://storage.googleapis.com/chrome-for-testing-public/159.0.8154.59/linux64/chrome-linux64.zip) and the [matching source archive](https://codeload.github.com/ChromeDevTools/devtools-frontend/tar.gz/40da9a2f224cd64c35cc55d804891e70885339ba). The original zip has SHA-256 `90a50ae501264dcba9ebacf3986475a8ca4fc42c455d06e431da85bea4cca423`.

1. Check the frontend revision in Chromium's DEPS, update `REVISION` in `update.py`, and review the new build's resource paths. Add or remove rows in the index as needed. The updater reads the first column and generates the lengths and hashes.
2. Run the unpacked browser on loopback with a disposable user data directory. Fetch the built resources from the local DevTools endpoint. The updater reads only the indexed paths and extracts license files from the pinned source archive.
3. Review the manifest and notice changes. Test the live frontend, including lazy panel imports, the element picker, debugger pause and dock changes.

```sh
chrome-linux64/chrome --headless --user-data-dir="$(mktemp -d)" --remote-debugging-port=9222 about:blank
# Run in a second terminal from the repository root.
python3 client/molio/vendor/devtools/update.py http://127.0.0.1:9222 devtools-frontend.tar.gz
```
