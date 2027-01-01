'use strict';

const ciWorkflowPaths = new Set([
  '.github/workflows/ci.yml',
  '.github/workflows/linux-armv7.yml',
  '.github/workflows/macos-tls.yml',
  '.github/workflows/molio-ci.yml',
  '.github/workflows/webgl.yml',
]);

function belongsToPr(run, pullRequest) {
  const created = Date.parse(run.created_at);
  const duringPr = created >= Date.parse(pullRequest.created_at) &&
    created <= Date.parse(pullRequest.closed_at);
  if (!duringPr) return false;
  if (run.pull_requests?.length) {
    return run.pull_requests.some((pr) => pr.number === pullRequest.number);
  }
  // GitHub can clear this association after a PR closes. Old force-pushed
  // commits may no longer link to the PR either, so use the source repository
  // and branch during the PR's lifetime, never just its latest HEAD SHA.
  const repositoryId = pullRequest.head.repo?.id;
  return Number.isInteger(repositoryId) &&
    run.head_repository?.id === repositoryId &&
    run.head_branch === pullRequest.head.ref;
}

async function* closedPrRuns({ github, context, core }) {
  // Snapshot before cancelling so pagination can't shift under us. A run can
  // transition from queued to in_progress between requests.
  const runs = new Map();
  let oldest = Infinity;
  for (const status of ['requested', 'waiting', 'pending', 'queued', 'in_progress']) {
    const active = await github.paginate(github.rest.actions.listWorkflowRunsForRepo, {
      ...context.repo,
      event: 'pull_request',
      status,
      per_page: 100,
    });
    for (const run of active) {
      if (run.event !== 'pull_request' || run.status === 'completed' || !ciWorkflowPaths.has(run.path)) continue;
      const created = Date.parse(run.created_at);
      if (!Number.isFinite(created)) continue;
      oldest = Math.min(oldest, created);
      runs.set(run.id, run);
    }
  }
  if (!runs.size) return;

  // A PR closed before the oldest active run cannot own any of these runs.
  // Read only trusted API data, never PR numbers or branch names from the signal.
  const pages = github.paginate.iterator(github.rest.pulls.list, {
    ...context.repo,
    state: 'closed',
    sort: 'updated',
    direction: 'desc',
    per_page: 100,
  });
  for await (const { data } of pages) {
    for (const pr of data) {
      if (Date.parse(pr.updated_at) < oldest) return;
      const matches = [...runs.values()].filter((run) => belongsToPr(run, pr));
      if (!matches.length) continue;

      const { data: current } = await github.rest.pulls.get({
        ...context.repo,
        pull_number: pr.number,
      });
      if (current.state !== 'closed') {
        core.notice(`PR #${pr.number} has reopened; keeping its CI runs.`);
        continue;
      }
      for (const run of matches) {
        if (!belongsToPr(run, current)) continue;
        runs.delete(run.id);
        yield { run, number: current.number };
      }
      if (!runs.size) return;
    }
  }
}

async function cancelClosedPrCi({ github, context, core }) {
  const { owner, repo } = context.repo;
  const cancelled = [];
  const errors = [];
  for await (const { run, number } of closedPrRuns({ github, context, core })) {
    try {
      await github.rest.actions.cancelWorkflowRun({ owner, repo, run_id: run.id });
      cancelled.push(run.id);
      core.info(`Requested cancellation of CI run ${run.id} for closed PR #${number}.`);
    } catch (error) {
      // Recheck conflicts without counting an unconfirmed cancellation.
      let failure = error;
      if (error.status === 409) {
        try {
          const { data: latest } = await github.rest.actions.getWorkflowRun({
            owner,
            repo,
            run_id: run.id,
          });
          if (latest.status === 'completed') {
            core.info(`CI run ${run.id} already completed.`);
            continue;
          }
          // GitHub can list a run as queued before it accepts cancellation.
          // The scheduled sweep will pick it up again if it is still active.
          if (
            latest.status === 'queued' &&
            error.message === 'Cannot cancel a workflow run that has not been queued yet.'
          ) {
            core.notice(`Deferring CI run ${run.id} for closed PR #${number} until the next sweep.`);
            continue;
          }
        } catch (lookupError) {
          failure = lookupError;
        }
      }
      errors.push(failure);
      core.warning(`Could not cancel CI run ${run.id}: ${failure.message}`);
    }
  }
  if (errors.length > 0) {
    throw new AggregateError(errors, `Could not cancel ${errors.length} CI run(s) for closed PRs`);
  }
  core.info(`Requested cancellation of ${cancelled.length} unfinished CI run(s) for closed PRs.`);
  return cancelled;
}

module.exports = { cancelClosedPrCi };
