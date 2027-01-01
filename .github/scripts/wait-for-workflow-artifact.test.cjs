'use strict';

const assert = require('node:assert/strict');
const test = require('node:test');
const waitForWorkflowArtifacts = require('./wait-for-workflow-artifact.cjs');

const benchmark = { name: 'benchmark-results' };
const release = { name: 'release-results' };
const aggregate = [release.name, benchmark.name];
const running = { status: 'in_progress', conclusion: null };
const completed = (conclusion) => ({ status: 'completed', conclusion });

async function report({
  event = running,
  current = () => event,
  artifacts = () => [],
  names = [benchmark.name],
} = {}) {
  const outputs = {};
  const notices = [];
  let elapsed = 0;
  let lookups = 0;
  const actions = {
    async getWorkflowRun({ run_id }) {
      assert.equal(run_id, 123);
      assert.notEqual(event.status, 'completed', 'use the final event directly');
      return { data: current(elapsed) };
    },
    async listWorkflowRunArtifacts({ run_id }) {
      assert.equal(run_id, 123);
      lookups++;
      return { data: { artifacts: artifacts(elapsed) } };
    },
  };
  await waitForWorkflowArtifacts({
    github: { rest: { actions } },
    context: {
      payload: { workflow_run: { id: 123, ...event } },
      repo: { owner: 'lexmount', repo: 'moli' },
    },
    core: {
      setOutput(name, value) {
        outputs[name] = value;
      },
      notice: (message) => notices.push(message),
    },
    artifactNames: names,
    now: () => elapsed,
    async sleep(ms) {
      elapsed += ms;
    },
  });
  return { outputs, notices, elapsed, lookups };
}

test('publishes the requested comparison early and ignores unrelated evidence', async () => {
  const { outputs, elapsed } = await report({ artifacts: () => [release, benchmark] });
  assert.equal(elapsed, 0);
  assert.deepEqual(outputs, {
    publish: 'true',
    available_artifacts: '["benchmark-results"]',
    all_available: 'true',
    conclusion: 'in_progress',
  });
});

test('waits for all requested artifacts before publishing an early aggregate', async () => {
  const { outputs, lookups } = await report({
    names: aggregate,
    artifacts: (ms) => ms ? [benchmark, release] : [release],
  });
  assert.equal(lookups, 2);
  assert.equal(outputs.publish, 'true');
  assert.equal(outputs.all_available, 'true');
  assert.deepEqual(JSON.parse(outputs.available_artifacts), aggregate);
});

test('a queued run defers without occupying a reporting runner or downloading partial evidence', async () => {
  const { outputs, elapsed } = await report({
    names: aggregate,
    current: () => ({ status: 'queued' }),
    artifacts: () => [release],
  });
  assert.equal(elapsed, 0);
  assert.deepEqual(outputs, { publish: 'false', available_artifacts: '[]', all_available: 'false' });
});

test('a slow run posts nothing at the early deadline and publishes on completion', async () => {
  const early = await report({ artifacts: () => [{ ...benchmark, expired: true }] });
  assert.equal(early.elapsed, 110 * 60_000);
  assert.equal(early.outputs.publish, 'false');
  assert.equal(early.outputs.conclusion, undefined);
  assert.equal(early.outputs.all_available, 'false');
  assert.match(early.notices[0], /Deferring/);

  const final = await report({ event: completed('success'), artifacts: () => [benchmark] });
  assert.equal(final.elapsed, 0);
  assert.equal(final.lookups, 1);
  assert.equal(final.outputs.publish, 'true');
  assert.equal(final.outputs.all_available, 'true');
  assert.equal(final.outputs.conclusion, 'success');
});

test('a completed run keeps partial aggregate evidence and excludes expired artifacts', async () => {
  const { outputs, notices } = await report({
    names: aggregate,
    event: completed('failure'),
    artifacts: () => [release, { ...benchmark, expired: true }],
  });
  assert.deepEqual(outputs, {
    publish: 'true',
    available_artifacts: '["release-results"]',
    all_available: 'false',
    conclusion: 'failure',
  });
  assert.match(notices[0], /benchmark-results/);
});

test('a genuine workflow timeout is reported even without an artifact', async () => {
  const { outputs } = await report({ event: completed('timed_out') });
  assert.equal(outputs.publish, 'true');
  assert.equal(outputs.all_available, 'false');
  assert.equal(outputs.conclusion, 'timed_out');
});

test('checks for a last upload after observing completion during an early wait', async () => {
  const { outputs } = await report({
    current: (ms) => ms ? completed('success') : running,
    artifacts: (ms) => ms ? [benchmark] : [],
  });
  assert.equal(outputs.conclusion, 'success');
  assert.equal(outputs.all_available, 'true');
});

test('skips early and completed reports when the PR association points to a newer head', async () => {
  for (const state of [running, completed('success')]) {
    const event = { ...state, head_sha: 'old', pull_requests: [{ head: { sha: 'new' } }] };
    const { outputs, notices, lookups } = await report({
      event,
      current: () => state,
      artifacts: () => [benchmark],
    });
    assert.equal(lookups, 0);
    assert.deepEqual(outputs, { publish: 'false', available_artifacts: '[]', all_available: 'false' });
    assert.match(notices[0], /older PR head/);
  }
});

test('a matching PR head can publish but an update while waiting stops further downloads', async () => {
  const event = { ...running, head_sha: 'original', pull_requests: [{ head: { sha: 'original' } }] };
  const ready = await report({ event, artifacts: () => [benchmark] });
  assert.equal(ready.outputs.publish, 'true');
  const stale = await report({
    event,
    current: (ms) => ms ? { ...event, pull_requests: [{ head: { sha: 'updated' } }] } : event,
    artifacts: (ms) => ms ? [benchmark] : [],
  });
  assert.equal(stale.lookups, 1);
  assert.equal(stale.outputs.publish, 'false');
});

test('cancellation suppresses both early and final reports even if evidence exists', async () => {
  const cancelled = completed('cancelled');
  for (const event of [running, cancelled]) {
    const { outputs, lookups } = await report({
      event,
      current: () => cancelled,
      artifacts: () => [benchmark],
    });
    assert.equal(outputs.publish, 'false');
    assert.equal(lookups, 0);
  }
});

test('rejects invalid or unbounded artifact selections', async () => {
  const tooMany = Array.from({ length: 21 }, (_, i) => String(i));
  for (const names of [[], [undefined], ['a'.repeat(129)], tooMany]) {
    await assert.rejects(report({ names }), /bounded names/);
  }
});
