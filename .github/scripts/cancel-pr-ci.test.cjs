'use strict';

const assert = require('node:assert/strict');
const test = require('node:test');
const { cancelClosedPrCi } = require('./cancel-pr-ci.cjs');

function run(id, overrides = {}) {
  return {
    id,
    event: 'pull_request',
    path: '.github/workflows/ci.yml',
    status: 'in_progress',
    head_branch: 'topic',
    head_sha: `revision-${id}`,
    head_repository: { id: 100 },
    created_at: '2026-10-24T11:00:00Z',
    pull_requests: [{ number: 42 }],
    ...overrides,
  };
}

function closedPr(overrides = {}) {
  return {
    number: 42,
    state: 'closed',
    merged: true,
    created_at: '2026-10-24T10:00:00Z',
    closed_at: '2026-10-24T12:00:00Z',
    updated_at: '2026-10-24T12:00:00Z',
    head: { ref: 'topic', sha: 'latest-revision', repo: { id: 100 } },
    ...overrides,
  };
}

function fixture({ pages = [[]], prPages = [[closedPr()]], current = {}, cancel, getRun } = {}) {
  const calls = { cancelled: [], listed: [], prPages: 0, checked: [], notices: [], warnings: [] };
  const listWorkflowRunsForRepo = async () => assert.fail('Use pagination to find older revisions');
  const github = {
    rest: {
      pulls: {
        list: async () => assert.fail('Use pagination to find closed PRs'),
        get: async ({ owner, repo, pull_number }) => {
          assert.equal(owner, 'lexmount');
          assert.equal(repo, 'moli');
          calls.checked.push(pull_number);
          const pr = prPages.flat().find((pr) => pr.number === pull_number);
          assert.ok(pr);
          return { data: { ...pr, ...current } };
        },
      },
      actions: {
        listWorkflowRunsForRepo,
        cancelWorkflowRun: async (args) => {
          calls.cancelled.push(args.run_id);
          assert.equal(args.owner, 'lexmount');
          assert.equal(args.repo, 'moli');
          if (cancel) await cancel(args.run_id);
        },
        getWorkflowRun: async (args) => {
          assert.ok(getRun, 'Unexpected workflow status lookup');
          return { data: await getRun(args.run_id) };
        },
      },
    },
    paginate: async (method, args) => {
      assert.equal(method, listWorkflowRunsForRepo);
      calls.listed.push(args);
      return pages.flat().filter((run) => run.status === args.status ||
        (run.status === 'completed' && args.status === 'in_progress'));
    },
  };
  github.paginate.iterator = async function* (method, args) {
    assert.equal(method, github.rest.pulls.list);
    assert.deepEqual(args, {
      owner: 'lexmount', repo: 'moli', state: 'closed', sort: 'updated', direction: 'desc', per_page: 100,
    });
    for (const data of prPages) {
      calls.prPages++;
      yield { data };
    }
  };
  const context = { repo: { owner: 'lexmount', repo: 'moli' } };
  const core = {
    info: () => {},
    notice: (message) => calls.notices.push(message),
    warning: (message) => calls.warnings.push(message),
  };
  return { github, context, core, calls };
}

test('merging a PR cancels every unfinished revision across all pages', async () => {
  const firstPage = Array.from({ length: 100 }, (_, i) =>
    run(i + 1, { status: 'completed' })
  );
  firstPage[0] = run(1, { status: 'queued' });
  const f = fixture({ pages: [firstPage, [
    run(101),
    run(102, { status: 'waiting' }),
    run(103, { status: 'pending' }),
    run(104, { status: 'requested' }),
  ]] });

  const cancelled = await cancelClosedPrCi(f);
  assert.deepEqual(cancelled.sort((a, b) => a - b), [1, 101, 102, 103, 104]);
  assert.deepEqual(f.calls.checked, [42]);
  for (const args of f.calls.listed) {
    assert.deepEqual(args, {
      owner: 'lexmount', repo: 'moli', event: 'pull_request', status: args.status, per_page: 100,
    });
  }
});

test('closing an unmerged PR also cancels its queued validation', async () => {
  const f = fixture({ prPages: [[closedPr({ merged: false })]], pages: [[run(1, { status: 'queued' })]] });
  assert.deepEqual(await cancelClosedPrCi(f), [1]);
});

test('closed PRs with empty run associations still cancel older and force-pushed revisions', async () => {
  const f = fixture({ pages: [[
    run(1, { status: 'queued', pull_requests: [] }),
    run(2, { pull_requests: [] }),
  ]] });
  assert.deepEqual(await cancelClosedPrCi(f), [1, 2]);
});

test('empty associations must match the source repository, branch, and PR lifetime', async () => {
  const f = fixture({ pages: [[
    run(1, { pull_requests: [], head_repository: { id: 999 } }),
    run(2, { pull_requests: [], head_branch: 'another-topic' }),
    run(3, { pull_requests: [], created_at: '2026-10-24T09:59:59Z' }),
    run(4, { pull_requests: [], created_at: '2026-10-24T12:00:01Z' }),
    run(5, { pull_requests: [], created_at: undefined }),
    run(6, { pull_requests: [], head_repository: undefined }),
  ]] });
  assert.deepEqual(await cancelClosedPrCi(f), []);
  assert.deepEqual(f.calls.cancelled, []);
});

test('closing a fork PR matches the fork repository rather than a same-named local branch', async () => {
  const f = fixture({
    prPages: [[closedPr({ head: { ref: 'topic', repo: { id: 999 } } })]],
    pages: [[
      run(1, { pull_requests: [], head_repository: { id: 999 } }),
      run(2, { pull_requests: [] }),
    ]],
  });
  assert.deepEqual(await cancelClosedPrCi(f), [1]);
});

test('cancels validation workflows and preserves unrelated runs', async () => {
  const f = fixture({ pages: [[
    run(1, { status: 'completed' }),
    run(2, { pull_requests: [{ number: 43 }] }),
    run(3, { event: 'push' }),
    run(4, { event: 'workflow_dispatch' }),
    run(5, { pull_requests: [], head_repository: undefined }),
    run(6, { pull_requests: undefined, head_repository: undefined }),
    run(7, { pull_requests: [{ number: 43 }, { number: 42 }] }),
    run(8, { path: '.github/workflows/molio-ci.yml' }),
    run(9, { path: '.github/workflows/macos-tls.yml' }),
    run(10, { path: '.github/workflows/linux-armv7.yml' }),
    run(11, { path: '.github/workflows/pr-closed.yml' }),
    run(12, { event: 'workflow_run' }),
    run(13, { path: '.github/workflows/webgl.yml' }),
  ]] });
  assert.deepEqual(await cancelClosedPrCi(f), [7, 8, 9, 10, 13]);
  assert.deepEqual(f.calls.cancelled, [7, 8, 9, 10, 13]);
});

test('a delayed close event does not cancel a reopened PR', async () => {
  const f = fixture({ current: { state: 'open' }, pages: [[run(1)]] });
  assert.deepEqual(await cancelClosedPrCi(f), []);
  assert.deepEqual(f.calls.checked, [42]);
  assert.deepEqual(f.calls.cancelled, []);
  assert.match(f.calls.notices[0], /reopened/);
});

test('ignores a completion race and still cancels the other revisions', async () => {
  const f = fixture({
    pages: [[run(1), run(2)]],
    cancel: async (id) => {
      if (id === 1) throw Object.assign(new Error('Run completed'), { status: 409 });
    },
    getRun: async (id) => {
      assert.equal(id, 1);
      return { status: 'completed' };
    },
  });
  assert.deepEqual(await cancelClosedPrCi(f), [2]);
  assert.deepEqual(f.calls.cancelled, [1, 2]);
  assert.deepEqual(f.calls.warnings, []);
});

const notQueued = 'Cannot cancel a workflow run that has not been queued yet.';

test('defers a queued run GitHub cannot cancel yet and still cancels the next revision', async () => {
  const f = fixture({
    pages: [[run(1, { status: 'queued' }), run(2)]],
    cancel: async (id) => {
      if (id === 1) throw Object.assign(new Error(notQueued), { status: 409 });
    },
    getRun: async () => ({ status: 'queued' }),
  });
  assert.deepEqual(await cancelClosedPrCi(f), [2]);
  assert.deepEqual(f.calls.cancelled, [1, 2]);
  assert.match(f.calls.notices[0], /run 1.*next sweep/);
  assert.deepEqual(f.calls.warnings, []);
});

test('other conflicts and runs that already started still fail the sweep', async () => {
  for (const [message, status] of [['Conflict', 'queued'], [notQueued, 'in_progress']]) {
    const f = fixture({
      pages: [[run(1, { status: 'queued' })]],
      cancel: async () => { throw Object.assign(new Error(message), { status: 409 }); },
      getRun: async () => ({ status }),
    });
    await assert.rejects(cancelClosedPrCi(f), /Could not cancel 1 CI run/);
    assert.match(f.calls.warnings[0], /Could not cancel CI run 1/);
  }
});

test('a conflict for a still-running revision fails without leaving later runs untouched', async () => {
  const f = fixture({
    pages: [[run(1), run(2)]],
    cancel: async (id) => {
      if (id === 1) throw Object.assign(new Error('Conflict'), { status: 409 });
    },
    getRun: async () => ({ status: 'in_progress' }),
  });
  await assert.rejects(cancelClosedPrCi(f), /Could not cancel 1 CI run/);
  assert.deepEqual(f.calls.cancelled, [1, 2]);
});

test('permission errors fail the workflow while other revisions are still cancelled', async () => {
  const f = fixture({
    pages: [[run(1), run(2)]],
    cancel: async (id) => {
      if (id === 1) throw Object.assign(new Error('Forbidden'), { status: 403 });
    },
  });
  await assert.rejects(cancelClosedPrCi(f), /Could not cancel 1 CI run/);
  assert.deepEqual(f.calls.cancelled, [1, 2]);
  assert.match(f.calls.warnings[0], /Forbidden/);
});

test('a failed status lookup after a cancellation conflict still attempts the other runs', async () => {
  const f = fixture({
    pages: [[run(1), run(2)]],
    cancel: async (id) => {
      if (id === 1) throw Object.assign(new Error('Conflict'), { status: 409 });
    },
    getRun: async () => { throw new Error('Lookup failed'); },
  });
  await assert.rejects(cancelClosedPrCi(f), /Could not cancel 1 CI run/);
  assert.deepEqual(f.calls.cancelled, [1, 2]);
  assert.match(f.calls.warnings[0], /Lookup failed/);
});

test('sweeps missed closures across PR pages, ignoring the signal and any open PR', async () => {
  const f = fixture({
    pages: [[
      run(1, { pull_requests: [] }),
      run(2, { pull_requests: [{ number: 43 }], head_branch: 'other' }),
      run(3, { pull_requests: [{ number: 44 }] }),
    ]],
    prPages: [
      [closedPr()],
      [closedPr({ number: 43, head: { ref: 'other', repo: { id: 100 } } })],
      [closedPr({ number: 41, updated_at: '2026-10-23T12:00:00Z', closed_at: '2026-10-23T12:00:00Z' })],
      [],
    ],
  });
  f.context.payload = { workflow_run: { pull_requests: [{ number: 44 }] } };
  assert.deepEqual(await cancelClosedPrCi(f), [1, 2]);
  assert.deepEqual(f.calls.checked, [42, 43]);
  assert.equal(f.calls.prPages, 3);
});

test('a queued run that starts during the snapshot is cancelled only once', async () => {
  const f = fixture({ pages: [[run(1, { status: 'queued' }), run(1)]] });
  assert.deepEqual(await cancelClosedPrCi(f), [1]);
  assert.deepEqual(f.calls.cancelled, [1]);
});

test('no PR history is scanned without active validation and a valid creation time', async () => {
  const f = fixture({ pages: [[
    run(1, { path: '.github/workflows/pr-closed.yml' }),
    run(2, { created_at: undefined }),
    run(3, { status: 'completed' }),
  ]] });
  assert.deepEqual(await cancelClosedPrCi(f), []);
  assert.equal(f.calls.prPages, 0);
});
