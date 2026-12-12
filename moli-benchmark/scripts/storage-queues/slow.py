"""Delay fdatasync and fsync for a disposable browser process using Linux strace."""

import json
import sys
import tempfile
import time
from pathlib import Path

import pipe
from pipe import Browser, clock, delayed, server

pipe.WORKER += b"""
self.addEventListener('message', e=>{
  if(e.data==='ping'){e.source.postMessage('pong');return}
  const p=self.registration.navigationPreload.setHeaderValue('probe');
  e.source.postMessage('worker returned');
  e.waitUntil(p.then(()=>e.source.postMessage('worker done'),e=>console.error(e)));
})
"""


def until(b, expr):
    start = clock()
    while not b.evaluate(expr):
        if clock() - start > 6000:
            raise RuntimeError((expr, b.evaluate("events")))
        time.sleep(0.005)


def run(binary, url):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        profile = root / "profile"
        runner = delayed(binary, root, "fdatasync,fsync", "200ms")
        with Browser(runner, profile, root) as b:
            b.navigate(url + "/")
            b.evaluate("""(async()=>{
              window.events=[];
              navigator.serviceWorker.addEventListener('message',e=>events.push(e.data));
              await navigator.serviceWorker.register('/sw.js');
              window.r=await navigator.serviceWorker.ready;
              await navigator.storageBuckets.open('slow');
              return r.active.state;
            })()""")
            output = {}
            for name, code in [
                ("enable", "r.navigationPreload.enable()"),
                ("worker", None),
                ("unregister", "r.unregister()"),
            ]:
                start = clock()
                if code:
                    b.evaluate(
                        f"window.done=false;({code}).then(v=>{{window.done=v!==false}});setTimeout(()=>events.push('tick {name}'),0);true"
                    )
                    until(b, f"events.includes('tick {name}')")
                    pending = not b.evaluate("done")
                else:
                    b.evaluate(
                        "r.active.postMessage('set');r.active.postMessage('ping');true"
                    )
                    until(
                        b,
                        "events.includes('worker returned') && events.includes('pong')",
                    )
                    pending = not b.evaluate("events.includes('worker done')")
                output[name] = {"return_ms": clock() - start, "pending": pending}
                until(b, "done" if code else "events.includes('worker done')")
                output[name]["settled_ms"] = clock() - start
                if name != "unregister":
                    st = b.evaluate("r.navigationPreload.getState()")
                    if not st["enabled"] or (not code and st["headerValue"] != "probe"):
                        raise RuntimeError(st)
            frame = b.cmd("Page.getFrameTree", page=True)["frameTree"]["frame"]["id"]
            storage_key = b.cmd(
                "Storage.getStorageKeyForFrame", {"frameId": frame}, page=True
            )["storageKey"]
            for name, params in [
                ("clearDataForOrigin", {"origin": url}),
                ("clearDataForStorageKey", {"storageKey": storage_key}),
            ]:
                b.evaluate("navigator.storageBuckets.open('slow').then(()=>true)")
                start = clock()
                b.send(
                    "Storage." + name, dict(**params, storageTypes="storage_buckets")
                )
                clear = b.seq
                b.send("Storage.overrideQuotaForOrigin", {"origin": url})
                first = None
                while first is None:
                    message = b.receive()
                    if message.get("id") in (clear, b.seq):
                        first = message
                if "error" in first:
                    raise RuntimeError(first)
                output[name] = {
                    "return_ms": clock() - start,
                    "pending": first["id"] != clear,
                }
                while True:
                    message = b.receive()
                    if (
                        message.get("id") in (clear, b.seq)
                        and message["id"] != first["id"]
                    ):
                        if "error" in message:
                            raise RuntimeError(message)
                        break
                output[name]["both_ms"] = clock() - start
                if b.evaluate("navigator.storageBuckets.keys()") != []:
                    raise RuntimeError("clear left a live bucket")
        output["sync_calls"] = len(
            [
                line
                for line in (root / "syncs.log").read_text().splitlines()
                if "sync(" in line
            ]
        )
        return output


if __name__ == "__main__":
    s, url = server()
    for b in sys.argv[1:]:
        print(
            json.dumps(dict(binary=Path(b).name, **run(Path(b).resolve(), url))),
            flush=True,
        )
    s.shutdown()
