(async () => {
    const failures = [];
    const marker = new Error("conversion");
    let reads = 0;
    const poison = new Proxy({}, { get() { ++reads; throw marker; } });
    const worker = typeof window === "undefined";
    const directory = FileSystemDirectoryHandle.prototype;
    const file = FileSystemFileHandle.prototype;
    const root = await navigator.storage.getDirectory();
    const handle = await root.getFileHandle("file", {create: true});
    const iterator = root.keys();

    async function rejects(name, call, matches = error => error instanceof TypeError) {
        let result;
        try { result = call(); }
        catch { failures.push(name + " threw synchronously"); return; }
        if (!(result instanceof Promise)) {
            failures.push(name + " did not return a Promise");
            return;
        }
        await result.then(
            () => failures.push(name + " fulfilled"),
            error => { if (!matches(error)) failures.push(name + " rejected with " + error); },
        );
    }
    const operations = [
        [FileSystemHandle.prototype, ["queryPermission", "requestPermission", "isSameEntry", "getUniqueId", "remove"]],
        [StorageBucket.prototype, ["durability", "getDirectory"]],
        [directory, ["getFileHandle", "getDirectoryHandle", "removeEntry", "resolve", "move"]],
        [file, ["createWritable", "getFile", "move"]],
        [FileSystemWritableFileStream.prototype, ["write", "seek", "truncate"]],
        [Object.getPrototypeOf(iterator), ["next"]],
    ];
    if (worker) operations.push([file, ["createSyncAccessHandle"]]);
    else operations.push([StorageAccessHandle.prototype, ["getDirectory"]]);
    for (const [proto, methods] of operations) {
        for (const name of methods) {
            const method = proto[name];
            await rejects(name, () => method.call({}, poison));
            await rejects(name, () => method.call(Object.create(proto), poison));
        }
    }
    const sync = [directory.entries, directory.keys, directory.values];
    if (worker) sync.push(FileSystemSyncAccessHandle.prototype.truncate);
    for (const method of sync) {
        try {
            method.call({}, poison);
            failures.push(method.name + " did not throw synchronously");
        } catch (error) {
            if (!(error instanceof TypeError)) failures.push(method.name + " threw " + error);
        }
    }
    if (reads !== 0) failures.push("converted arguments before checking receiver");

    const isMarker = error => error === marker;
    await rejects("name", () => root.getDirectoryHandle(poison), isMarker);
    await rejects("options", () => root.getFileHandle("file", poison), isMarker);
    await rejects("options type", () => root.getFileHandle("file", 1));
    await rejects("createWritable", () => handle.createWritable(poison), isMarker);
    if (worker) await rejects("createSyncAccessHandle", () => handle.createSyncAccessHandle(poison), isMarker);
    if (reads !== (worker ? 4 : 3)) failures.push("unexpected conversion count");

    const stream = await handle.createWritable();
    await stream.write("ab");
    await stream.seek(0);
    await stream.truncate(1);
    await stream.close();
    if ((await handle.getFile()).size !== 1) failures.push("valid file operation");
    if ((await iterator.next()).value !== "file") failures.push("valid iterator");
    return failures;
})()
