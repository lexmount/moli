# Canvas 2D sources in WebGL

Native WebGL clients normally upload straight RGBA8 pixels. Set
`MOLI_CANVAS_2D_BACKEND=gpu` before starting the process to try GPU
compositing when a Canvas 2D bitmap feeds a WebGL2 texture. This setting
requires the native WebGL backend. CPU playback stays the default because
heavy overdraw can make the coverage data much larger than the final bitmap.

## Playback and ownership

1. The 2D surface rasterizes eligible solid paths to coverage on the CPU.
   It records source-over samples in submission order. Each canvas owns its
   base bitmap and drawing state.
2. The implicit-size `texImage2D` and `texSubImage2D` overloads capture the
   bitmap and an immutable layer at the call site. A later draw, resize or
   reset cannot modify an outstanding upload. Origin checks still apply.
3. The WebGL thread uses a private ES3 context in the destination device's
   share group. Its fragment shader replays each pixel's samples using the
   same integer rounding as CPU playback, then applies unpack transforms.
   A fenced pixel buffer transfers the result to the WebGL texture. No
   application shader, texture unit, query or framebuffer is used for the
   private draw.
4. Only RGBA / UNSIGNED_BYTE uploads without row or pixel skips take this
   route. Other formats, CPU reads and failed backend setup use CPU
   compositing. A user unpack buffer still conflicts with an image source.

The layer index covers 65,536 to 1,048,576 pixels with a maximum dimension
of 2048. A layer uses up to 4 MiB for its index and 16 MiB for samples.
At most three layers can be live in the process. The 256th sample for one
pixel or a full sample array drains the pending work to CPU pixels in order.
These limits exclude the canvas bitmap, temporary rasterization buffers and
driver resources.

## Checking the native backend

Run from the workspace root on a machine with ANGLE and a graphics driver.
The macOS example selects Metal.

```sh
export MOLI_WEBGL_BACKEND=metal
cargo nextest run --locked -p moli-webgl --lib --run-ignored all -E 'test(canvas_shader)'
cargo nextest run --locked -p moli --features webgl --test fetch_cli --run-ignored all -E 'test(webgl_canvas_texture_snapshots)'
```

The first test requires a successful shared GPU transfer. The second compares
HTML canvas and OffscreenCanvas uploads against CPU readback and checks
pixel-store state, texture bindings, source lifetime and WebGL errors.
