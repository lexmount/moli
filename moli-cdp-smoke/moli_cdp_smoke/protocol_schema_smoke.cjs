"use strict";

const assert = require("node:assert/strict");
const CDP = require("chrome-remote-interface");

function verifyFields(value, fields, domain, types, path) {
  assert(value && typeof value === "object" && !Array.isArray(value), `${path} must be an object`);
  for (const field of fields) {
    const name = `${path}.${field.name}`;
    if (!Object.hasOwn(value, field.name)) {
      assert(field.optional, `missing required CDP field ${name}`);
      continue;
    }
    const type = field.$ref
      ? types.get(field.$ref.includes(".") ? field.$ref : `${domain}.${field.$ref}`)
      : field;
    if (type?.enum) {
      assert(type.enum.includes(value[field.name]), `invalid ${name}: ${JSON.stringify(value[field.name])}`);
    }
    if (["string", "number", "boolean"].includes(type?.type)) {
      assert.equal(typeof value[field.name], type.type, name);
    }
  }
}

function observeAdvertisedEvents(client, schema) {
  const advertised = new Set(schema.domains.flatMap((domain) =>
    (domain.events || []).map((event) => `${domain.domain}.${event.name}`)));
  const types = new Map(schema.domains.flatMap(({domain, types = []}) =>
    types.map((type) => [`${domain}.${type.id}`, type])));
  const request = types.get("Network.Request");
  const response = types.get("Network.Response");
  const network = schema.domains.find(({domain}) => domain === "Network");
  const requestWillBeSent = network.events.find(({name}) => name === "requestWillBeSent");
  const failures = [];
  let notifications = 0;
  let nestedNotifications = 0;
  function check(message, nested = false) {
    if (message.method === undefined) return;
    assert(advertised.has(message.method), `unadvertised event: ${message.method}`);
    notifications++;
    if (nested) nestedNotifications++;
    if (message.method === "Network.requestWillBeSent") {
      verifyFields(message.params, requestWillBeSent.parameters, "Network", types, message.method);
      verifyFields(message.params.request, request.properties, "Network", types, `${message.method}.request`);
      if (message.params.redirectResponse !== undefined) {
        verifyFields(message.params.redirectResponse, response.properties, "Network", types, `${message.method}.redirectResponse`);
      }
    }
    if (message.method === "Target.receivedMessageFromTarget") {
      assert.equal(typeof message.params.message, "string");
      check(JSON.parse(message.params.message), true);
    }
  }
  const listener = (message) => {
    try { check(message); } catch (error) { failures.push(error.message); }
  };
  client.on("event", listener);
  return {
    finish() {
      client.off("event", listener);
      assert.deepEqual(failures, []);
      assert(notifications > 0);
      assert(nestedNotifications > 0);
      return {name: "protocol_schema_all_observed_events_advertised", ok: true,
        notifications, nestedNotifications};
    },
  };
}

async function verifyNonFlatEvents(client, targetId) {
  const {sessionId} = await client.Target.attachToTarget({targetId, flatten: false});
  const id = 1000001;
  let remove;
  let timeout;
  try {
    const complete = new Promise((resolve, reject) => {
      let context = false;
      let response = false;
      remove = client.Target.receivedMessageFromTarget((event) => {
        if (event.sessionId !== sessionId) return;
        try {
          const message = JSON.parse(event.message);
          if (message.method === "Runtime.executionContextCreated") {
            assert.equal(typeof message.params.context.id, "number");
            context = true;
          }
          if (message.id === id) {
            assert.equal(message.error, undefined);
            response = true;
          }
          if (context && response) resolve();
        } catch (error) { reject(error); }
      });
      timeout = setTimeout(() => reject(new Error("timed out waiting for non-flat Runtime output")), 7000);
    });
    await Promise.all([
      client.Target.sendMessageToTarget({sessionId, message: JSON.stringify({id, method: "Runtime.enable"})}),
      complete,
    ]);
    return {name: "protocol_schema_generated_client_non_flat_events", ok: true};
  } finally {
    clearTimeout(timeout);
    if (remove) remove();
    await client.Target.detachFromTarget({sessionId});
  }
}

async function verifyTracing(client) {
  assert.equal(typeof client.Tracing.dataCollected, "function");
  assert.equal(typeof client.Tracing.tracingComplete, "function");
  const results = [];
  for (const transferMode of ["ReportEvents", "ReturnAsStream"]) {
    const traceEvents = [];
    const removeData = client.Tracing.dataCollected(({value}) => traceEvents.push(...value));
    try {
      const completed = client.Tracing.tracingComplete();
      await client.Tracing.start({categories: "__metadata", transferMode});
      const syncId = `protocol-schema-${transferMode}`;
      await client.Tracing.recordClockSyncMarker({syncId});
      await client.Tracing.end();
      const complete = await completed;
      assert.equal(complete.dataLossOccurred, false);
      if (transferMode === "ReturnAsStream") {
        assert.equal(traceEvents.length, 0);
        assert.equal(typeof complete.stream, "string");
        const chunks = [];
        try {
          let eof = false;
          while (!eof) {
            const part = await client.IO.read({handle: complete.stream});
            chunks.push(Buffer.from(part.data, part.base64Encoded ? "base64" : "utf8"));
            eof = part.eof;
          }
        } finally {
          await client.IO.close({handle: complete.stream});
        }
        traceEvents.push(...JSON.parse(Buffer.concat(chunks).toString("utf8")).traceEvents);
      } else {
        assert.equal(complete.stream, undefined);
      }
      assert(traceEvents.some((event) => event.name === "clock_sync" && event.args?.sync_id === syncId));
      results.push({
        name: `protocol_schema_generated_client_tracing_${transferMode}`, ok: true,
        transferMode, traceEventCount: traceEvents.length,
      });
    } finally {
      removeData();
    }
  }
  return results;
}

async function main() {
  const endpoint = new URL(process.argv[2]);
  const fixture = process.argv[3];
  assert(fixture, "usage: protocol_schema_smoke.cjs ENDPOINT FIXTURE");
  const options = {host: endpoint.hostname, port: Number(endpoint.port)};
  const version = await CDP.Version(options);
  const schema = await CDP.Protocol(options);
  // No local schema or protocol override: CRI must fetch /json/protocol and
  // generate all command functions and event subscriptions from that response.
  const client = await CDP({...options, target: version.webSocketDebuggerUrl});
  const observedEvents = observeAdvertisedEvents(client, schema);
  let targetId;
  const unsubscribe = [];
  let results;
  try {
    assert.equal(client.Page.navigate.parameters.url.type, "string");
    assert(client.Page.navigate.returns.some((field) => field.name === "frameId"));
    assert.equal(client.Page.loadEventFired.parameters.timestamp.$ref, "Network.MonotonicTime");
    assert.equal(client.Network.requestWillBeSent.parameters.request.$ref, "Request");
    assert.equal(client.Target.attachedToTarget.parameters.sessionId.$ref, "SessionID");
    assert.equal(typeof client.Browser.close, "function");

    ({targetId} = await client.Target.createTarget({url: "about:blank"}));
    const attached = new Promise((resolve) => {
      unsubscribe.push(client.Target.attachedToTarget(resolve));
    });
    const {sessionId} = await client.Target.attachToTarget({targetId, flatten: true});
    await client.Page.enable({}, sessionId);
    await client.Network.enable({}, sessionId);
    assert.equal((await attached).targetInfo.targetId, targetId);

    const startUrl = `${fixture}/redirect-start`;
    const url = `${fixture}/redirect-final`;
    const requests = [];
    unsubscribe.push(client.Network.requestWillBeSent(sessionId, (event) => {
      requests.push(event);
    }));
    const load = new Promise((resolve) => {
      unsubscribe.push(client.Page.loadEventFired(sessionId, resolve));
    });
    const navigation = await client.Page.navigate({url: startUrl}, sessionId);
    assert.equal(navigation.errorText, undefined);
    assert.equal(typeof navigation.frameId, "string");
    let timeout;
    try {
      const event = await Promise.race([
        load,
        new Promise((_, reject) => {
          timeout = setTimeout(() => reject(new Error("timed out waiting for load event")), 7000);
        }),
      ]);
      assert.equal(typeof event.timestamp, "number");
    } finally {
      clearTimeout(timeout);
    }
    assert(requests.some((event) => event.request.url === startUrl && event.type === "Document"));
    assert(requests.some((event) => event.request.url === url && event.type === "Document"
      && event.redirectResponse?.url === startUrl && event.redirectResponse.status === 302));
    const {result, exceptionDetails} = await client.Runtime.evaluate({
      expression: "location.href", returnByValue: true,
    }, sessionId);
    assert.equal(exceptionDetails, undefined);
    assert.equal(result.value, url);
    const tracingResults = await verifyTracing(client);
    const nonFlatResult = await verifyNonFlatEvents(client, targetId);
    results = [{
      name: "protocol_schema_generated_client_navigation", ok: true,
      client: "chrome-remote-interface", schema: "/json/protocol",
      events: ["Target.attachedToTarget", "Network.requestWillBeSent", "Page.loadEventFired"],
    }, ...tracingResults, nonFlatResult];
  } finally {
    for (const remove of unsubscribe) remove();
    if (targetId) await client.Target.closeTarget({targetId});
    await client.close();
  }
  results.push(observedEvents.finish());
  process.stdout.write(JSON.stringify({ok: true, results}));
}

main().catch((error) => {
  console.error(error.stack || String(error));
  process.exitCode = 1;
});
