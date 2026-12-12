"""Measure independent contexts, large author chunks and named bucket turnover.
Usage: python3 profile_cases.py /absolute/path/to/moli contexts chunks buckets
"""

import collections
import json
import tempfile
import time
from pathlib import Path

from pipe import Browser, clock, delayed, server


def record(b):
    b.memory()
    d = Path("/proc") / str(b.pid)
    names = collections.Counter()
    for path in (d / "task").glob("*/comm"):
        try:
            names[path.read_text().strip()] += 1
        except FileNotFoundError:
            pass
    return dict(
        {
            k: b.out[k]
            for k in ("rss_kib", "pss_kib", "private_dirty_kib", "threads", "files")
        },
        names=names,
    )


def contexts(b, n):
    start = record(b)
    t = clock()
    ids = [b.cmd("Target.createBrowserContext")["browserContextId"] for i in range(n)]
    create = clock() - t
    assert len(set(ids)) == n
    time.sleep(0.15)
    held = record(b)
    t = clock()
    for i in range(40):
        assert len(b.cmd("Target.getBrowserContexts")["browserContextIds"]) >= n
    list_ms = (clock() - t) / 40
    # Give each partition an actual SQL workload, with at most eight live pages.
    # A shared scheduler must not imply shared storage.
    sql_ms = page_ms = 0
    count = 0
    for start_idx in range(0, n, 8):
        batch = ids[start_idx : start_idx + 8]
        pages = {}
        t = clock()
        for context in batch:
            b.navigate(url + "/", context)
            pages[b.session] = b.cmd("Target.getTargetInfo", page=True)["targetInfo"][
                "targetId"
            ]
        page_ms += clock() - t
        ids_out = set()
        t = clock()
        for session in pages:
            b.session = session
            b.send(
                "Runtime.evaluate",
                {
                    "expression": """(async()=>{
                    if((await caches.keys()).length)throw Error('partition contamination');
                    const name='ctx-'+Math.random();
                    await caches.open(name);
                    for(let i=0;i<32;i++) {
                      const keys=await caches.keys();
                      if(keys.length!==1||keys[0]!==name)throw Error('wrong namespace');
                    }
                    return 32;
                })()""",
                    "awaitPromise": True,
                    "returnByValue": True,
                },
                True,
            )
            ids_out.add(b.seq)
        while ids_out:
            msg = b.receive()
            if msg.get("id") in ids_out:
                if msg.get("result", {}).get("result", {}).get("value") != 32:
                    raise RuntimeError(msg)
                ids_out.remove(msg["id"])
                count += 32
        sql_ms += clock() - t
        for target in pages.values():
            if not b.cmd("Target.closeTarget", {"targetId": target})["success"]:
                raise RuntimeError("closeTarget failed")
    hot = record(b)
    t = clock()
    for name in ids:
        b.cmd("Target.disposeBrowserContext", {"browserContextId": name})
    close = clock() - t
    time.sleep(0.15)
    return {
        "start": start,
        "held": held,
        "end": record(b),
        "create_ms": create,
        "list_ms": list_ms,
        "close_ms": close,
        "pages_ms": page_ms,
        "keys_ms": sql_ms,
        "keys_s": count * 1000 / sql_ms,
        "hot": hot,
    }


def chunks(b, n):
    size, writers = n
    b.navigate(url + "/")
    start = record(b)
    result = b.evaluate(f"""(async()=>{{
    const c=await caches.open("chunks");
    const start=performance.now(), len=32*1024*1024/{writers}, block={size}*1024;
    await Promise.all(Array.from({{length:{writers}}},(_,k)=>{{
      let i=0;
      const body=new ReadableStream({{pull(controller){{
        const chunk=new Uint8Array(block).fill((k+i+1)%251);
        controller.enqueue(chunk);i++; if(i*block>=len) controller.close();
      }}}},{{highWaterMark:0}});
      return c.put('/key-'+k,new Response(body));
    }}));
    return performance.now()-start;
    }})()""")
    held = record(b)
    check = b.evaluate(f"""(async()=>{{
      for(let k=0;k<{writers};k++){{
        const r=await cget(k), reader=r.body.getReader();
        let p=0;for(;;){{let {{value,done}}=await reader.read();if(done)break;
          for(let x=0;x<value.length;x+=4096)if(value[x]!==((k+1+Math.floor((p+x)/({size}*1024)))%251))throw Error('contents');
          p+=value.length;
        }}
        if(p!==32*1024*1024/{writers})throw Error('length');
      }}
      async function cget(k){{return (await caches.open('chunks')).match('/key-'+k);}}
      return true;
    }})()""")
    assert check
    return {"start": start, "held": held, "put_ms": result}


def buckets(b, n):
    values = []
    for page in range(n):
        b.navigate(url + "/")
        info = b.cmd("Target.getTargetInfo", page=True)["targetInfo"]
        count = b.evaluate(
            f"""(async()=>{{window.handles=await Promise.all(Array.from({{length:32}},(_,i)=>navigator.storageBuckets.open('p{page}-'+i)));return handles.filter((h,i)=>h.name==='p{page}-'+i).length}})()"""
        )
        assert count == 32
        assert b.cmd("Target.closeTarget", {"targetId": info["targetId"]})["success"]
        if page in (0, 4, 9, n - 1):
            time.sleep(0.08)
            values.append(dict(page=page + 1, **record(b)))
    return {"close_samples": values}


if __name__ == "__main__":
    cases = {
        "contexts": (contexts, [1, 10, 100]),
        "chunks": (chunks, [(64, 1), (32768, 1), (8192, 4)]),
        "buckets": (buckets, [20]),
    }
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("modes", nargs="+", choices=list(cases))
    parser.add_argument(
        "--delay-writes",
        action="store_true",
        help="Require strace and add 200 us to each pwrite64",
    )
    args = parser.parse_args()
    s, url = server()
    for mode in args.modes:
        run, sizes = cases[mode]
        for n in sizes:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                executable = args.binary.resolve()
                if args.delay_writes:
                    executable = delayed(executable, root, "pwrite64", "200us")
                with Browser(executable, None, root) as b:
                    value = run(b, n)
                if args.delay_writes:
                    with (root / "syncs.log").open() as calls:
                        value["pwrite64_calls"] = sum(
                            "pwrite64(" in line for line in calls
                        )
                    if not value["pwrite64_calls"]:
                        raise RuntimeError("no delayed writes observed")
                print(
                    json.dumps(
                        dict(binary=args.binary.name, mode=mode, n=n, **value, **b.out)
                    ),
                    flush=True,
                )
    s.shutdown()
    s.server_close()
