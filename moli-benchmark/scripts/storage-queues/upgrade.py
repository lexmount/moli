"""Cross-version check using real browser processes and an isolated profile."""

import hashlib
import json
import sys
import tempfile
from pathlib import Path

from pipe import Browser, server

SETUP = """
async (phase, keepBuckets, keepFiles) => {
 let assert = (v,m)=>{if(!v)throw Error(m)};
 let db = (source,name) => new Promise((ok,no)=>{
   let r = source.open(name,1);
   r.onupgradeneeded=()=>r.result.createObjectStore('files');
   r.onerror=()=>no(r.error);
   r.onsuccess=()=>ok(r.result);
 });
 let tx=(d,fn)=>new Promise((ok,no)=>{
   let t=d.transaction('files','readwrite'), req=fn(t.objectStore('files'));
   t.oncomplete=()=>ok(req.result);
   t.onabort=()=>no(t.error);
 });
 let content=async (file,text)=>{
   let w=await file.createWritable();await w.write(text);await w.close();
 };
 if(phase===1)assert(!(await indexedDB.databases()).length,'old default IDB');
 let d=await db(indexedDB,'objects');
 let root=await navigator.storage.getDirectory(), path='same.txt';
 if(phase===0){
   document.cookie='upgrade=keep; Max-Age=9000; Path=/';
   localStorage.setItem('test','persisted');
   sessionStorage.setItem('test','temporary');
   let f=await root.getFileHandle(path,{create:true});
   await content(f,'abandoned');
   await tx(d,s=>s.put({ref:f,blob:new Blob(['kept blob']),file:new File(['kept file'],'copy')},'old'));
   let b=await navigator.storageBuckets.open('named');
   let named=await db(b.indexedDB,'private');
   await tx(named,s=>s.put('abandoned','record'));
   named.close();
   let nr=await b.getDirectory();
   await content(await nr.getFileHandle(path,{create:true}),'named');
   await (await b.caches.open('private')).put('/key',new Response('old named'));
   await (await caches.open('default')).put('/key',new Response('old default'));
   await navigator.serviceWorker.register('/sw.js');
   await navigator.serviceWorker.ready;
 }else{
   assert(document.cookie.includes('upgrade=keep'),'cookie');
   assert(localStorage.test==='persisted','local');
   assert(sessionStorage.test===undefined,'session');
   assert((await navigator.serviceWorker.ready).active,'service worker');
   assert(await tx(d,s=>s.get('old'))===undefined,'legacy record');
   if(phase===1){
     if(keepBuckets){
       assert(await (await caches.match('/key')).text()==='old default','existing default cache');
       assert((await navigator.storageBuckets.keys()).includes('named'),'existing bucket');
     }else{
       assert(!(await caches.keys()).length,'default CacheStorage');
       assert(!(await navigator.storageBuckets.keys()).length,'old named bucket');
     }
     if(keepFiles){
       const file=await root.getFileHandle(path);
       assert(await (await file.getFile()).text()==='abandoned','existing file');
     }else{
       try{await root.getFileHandle(path);throw Error('reused path')}catch(e){assert(e.name==='NotFoundError','old file')}
     }
     let f=await root.getFileHandle(path,{create:true});await content(f,'current');
     await tx(d,s=>s.put({ref:f,blob:new Blob(['kept blob']),file:new File(['kept file'],'copy')},'current'));
     await (await caches.open('default')).put('/key',new Response('new default'));
   }
   let b=await navigator.storageBuckets.open('named');
   if(phase===1){
     assert(!(await b.indexedDB.databases()).length,'old IDB');
     if(keepBuckets)assert(await (await b.caches.match('/key')).text()==='old named','existing named cache');
     else assert(!(await b.caches.keys()).length,'old named cache');
     const nr=await b.getDirectory();
     if(keepBuckets && keepFiles){
       const file=await nr.getFileHandle(path);
       assert(await (await file.getFile()).text()==='named','existing named file');
     }else{
       assert(await nr.getFileHandle(path).then(()=>false,e=>e.name==='NotFoundError'),'old named file');
     }
     await (await b.caches.open('private')).put('/key',new Response('new named'));
     let named=await db(b.indexedDB,'private');
     await tx(named,s=>s.put('new data','record'));
     named.close();
   }
   let named=await db(b.indexedDB,'private');
   assert(await tx(named,s=>s.get('record'))==='new data','named IDB contents');
   named.close();
   assert(await (await b.caches.match('/key')).text()==='new named','named CacheStorage');
   assert(await (await caches.match('/key')).text()==='new default','default contents');
   let saved=await tx(d,s=>s.get('current'));
   assert(await saved.blob.text()==='kept blob','blob');
   assert(await saved.file.text()==='kept file','file');
   assert(await (await saved.ref.getFile()).text()==='current','new handle');
 }
 d.close();
 return {phase,cookie:document.cookie,buckets:await navigator.storageBuckets.keys(),caches:await caches.keys(),title:document.title};
}
"""


def legacy_files(profile):
    for p in profile.rglob("*"):
        if not p.is_file():
            continue
        if "idb-lite" in p.parts or p.name in {
            "profile.json",
            "storage-buckets.sqlite",
            "storage-buckets.cache.sqlite",
        } or (
            "opfs" in p.parts and not any(part.startswith("v3-") for part in p.parts)
        ):
            yield p


def run(root, binaries):
    s, url = server()
    profile = root / "profile"
    outputs = []
    keep_buckets = keep_files = False
    for phase, binary in enumerate(("main", "candidate", "candidate")):
        with Browser(binaries / binary, profile, root) as b:
            b.navigate(url + ("/offline" if phase else "/"))
            args = json.dumps([phase, keep_buckets, keep_files])
            result = b.evaluate(f"({SETUP})(...{args})")
            if phase:
                assert result["title"] == "restored", result
            outputs.append(result)
        if phase == 0:
            old = {
                p: (p.stat().st_mtime_ns, hashlib.sha256(p.read_bytes()).hexdigest())
                for p in legacy_files(profile)
            }
            assert any(p.name == "db.sqlite" for p in old)
            keep_buckets = any(profile.rglob("storage-buckets-v4.sqlite"))
            keep_files = any(profile.glob("**/opfs/v3-*/catalog.sqlite"))
            if not keep_files:
                assert any("opfs" in p.parts for p in old)
        else:
            for p, digest in old.items():
                assert (
                    p.stat().st_mtime_ns,
                    hashlib.sha256(p.read_bytes()).hexdigest(),
                ) == digest, p
    print(
        json.dumps(
            {
                "legacy_bytes": sum(p.stat().st_size for p in old),
                "legacy_files": len(old),
                "results": outputs,
            }
        )
    )
    s.shutdown()
    s.server_close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(tmp), Path(sys.argv[1]).resolve())
