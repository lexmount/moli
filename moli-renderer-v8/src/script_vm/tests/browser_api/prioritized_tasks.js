async function probeScheduler() {
  const names = ["scheduler", "Scheduler", "TaskController", "TaskSignal", "TaskPriorityChangeEvent"];
  const globals = Object.getOwnPropertyNames(globalThis);
  const exposed = Object.fromEntries(names.map(name => [name, typeof globalThis[name]]));
  const orderedGlobals = globals.filter(name => names.includes(name));
  const schedulerDescriptor = (() => {
    let host = globalThis;
    for (let depth = 0; host; depth++, host = Object.getPrototypeOf(host)) {
      const desc = Object.getOwnPropertyDescriptor(host, "scheduler");
      if (desc) {
        return {
          depth,
          get: typeof desc.get,
          set: typeof desc.set,
          enumerable: desc.enumerable,
          configurable: desc.configurable,
        };
      }
    }
  })();
  if (names.some(name => typeof globalThis[name] === "undefined")) {
    return {exposed, orderedGlobals, schedulerDescriptor};
  }

  const shape = {
    stable: scheduler === scheduler,
    instance: scheduler instanceof Scheduler,
    controllerParent: Object.getPrototypeOf(TaskController) === AbortController,
    signalParent: Object.getPrototypeOf(TaskSignal) === AbortSignal,
    eventParent: Object.getPrototypeOf(TaskPriorityChangeEvent) === Event,
    schedulerMembers: Object.getOwnPropertyNames(Scheduler.prototype),
    controllerMembers: Object.getOwnPropertyNames(TaskController.prototype),
    signalMembers: Object.getOwnPropertyNames(TaskSignal.prototype),
    eventMembers: Object.getOwnPropertyNames(TaskPriorityChangeEvent.prototype),
  };
  const originalScheduler = scheduler;
  const originalDescriptor = Object.getOwnPropertyDescriptor(globalThis, "scheduler");
  const replacement = {};
  globalThis.scheduler = replacement;
  const replaced = Object.getOwnPropertyDescriptor(globalThis, "scheduler");
  if (originalDescriptor) Object.defineProperty(globalThis, "scheduler", originalDescriptor);
  else delete globalThis.scheduler;
  const replaceable = {
    assigned: replaced.value === replacement,
    configurable: replaced.configurable,
    enumerable: replaced.enumerable,
    writable: replaced.writable,
    restored: scheduler === originalScheduler,
  };
  const constructed = new TaskPriorityChangeEvent("custom", {
    previousPriority: "background",
    bubbles: true,
  });
  const eventInit = {
    type: constructed.type,
    previous: constructed.previousPriority,
    bubbles: constructed.bubbles,
    trusted: constructed.isTrusted,
  };

  const order = [];
  const controller = new TaskController({priority: "background"});
  const change = [];
  controller.signal.onprioritychange = event => change.push([
    event.type, event.previousPriority, controller.signal.priority,
    event instanceof TaskPriorityChangeEvent, event.target === controller.signal, event.isTrusted
  ]);
  const background = scheduler.postTask(() => order.push("background"), {priority: "background"});
  const timer = new Promise(resolve => setTimeout(() => {
    order.push("timer");
    resolve();
  }, 0));
  const dynamic = scheduler.postTask(() => { order.push("dynamic"); return 42; }, {signal: controller.signal});
  const blocking = scheduler.postTask(async () => {
    order.push("blocking");
    await Promise.resolve();
    order.push("microtask");
    await scheduler.yield();
    order.push("continuation");
  }, {priority: "user-blocking"});
  const otherBlocking = scheduler.postTask(() => order.push("blocking-peer"), {priority: "user-blocking"});
  const visible = scheduler.postTask(() => order.push("visible"));
  controller.setPriority("user-blocking");
  await Promise.all([background, timer, dynamic, blocking, otherBlocking, visible]);

  const yieldOrder = [];
  await Promise.all([
    scheduler.postTask(async () => {
      yieldOrder.push("started");
      await scheduler.yield();
      yieldOrder.push("resumed");
    }),
    scheduler.postTask(() => yieldOrder.push("peer")),
  ]);

  const aborted = new AbortController();
  const canceled = scheduler.postTask(() => { throw Error("canceled callback ran"); }, {
    signal: aborted.signal, delay: 120
  }).then(value => ({value}), reason => ({reason}));
  aborted.abort("canceled");
  const active = new TaskController({priority: "background"});
  const continuationResult = Promise.withResolvers();
  const cancelYieldTask = await scheduler.postTask(async () => {
    const pending = scheduler.yield();
    active.abort("stopped continuation");
    const result = await pending.then(value => ({value}), reason => ({reason}));
    continuationResult.resolve(result);
    return result;
  }, {signal: active.signal}).then(value => ({value}), reason => ({reason}));
  const cancelYield = { task: cancelYieldTask, continuation: await continuationResult.promise };

  const dependentSource = new TaskController({priority: "user-visible"});
  const stopDependent = new AbortController();
  const inferred = TaskSignal.any([stopDependent.signal], {priority: dependentSource.signal});
  const inferredChanges = [];
  inferred.addEventListener("prioritychange", event => inferredChanges.push(event.previousPriority));
  dependentSource.setPriority("background");
  stopDependent.abort("composite abort");

  const invalid = {};
  for (const [id, call] of [
    ["badDelay", () => scheduler.postTask(() => 1, {delay: -1})],
    ["notCallable", () => scheduler.postTask(1)],
    ["illegalReceiver", () => Scheduler.prototype.yield.call({})],
  ]) {
    try {
      const result = call();
      invalid[id] = await result.then(() => "resolved", error => "reject:" + error.name);
    } catch (error) {
      invalid[id] = "throw:" + error.name;
    }
  }
  return {
    exposed, orderedGlobals, schedulerDescriptor, shape, replaceable, eventInit, order, change, yieldOrder,
    returned: await dynamic, canceled: await canceled, cancelYield, invalid,
    composite: {priority: inferred.priority, changed: inferredChanges, aborted: inferred.aborted, reason: inferred.reason},
  };
}
