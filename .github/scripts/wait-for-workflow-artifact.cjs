'use strict';

const POLL_INTERVAL_MS = 30_000;
const EARLY_REPORT_WINDOW_MS = 110 * 60_000;
const MAX_ARTIFACT_NAMES = 20;

function normalizeArtifactNames(artifactNames) {
  if (!Array.isArray(artifactNames)) {
    throw new Error('artifactNames must be an array');
  }
  const names = [...new Set(artifactNames)];
  if (
    names.length === 0 ||
    names.length > MAX_ARTIFACT_NAMES ||
    names.some(
      (name) =>
        typeof name !== 'string' ||
        name.length === 0 ||
        name.length > 128
    )
  ) {
    throw new Error(`artifactNames must contain 1-${MAX_ARTIFACT_NAMES} bounded names`);
  }
  return names;
}

// The in_progress event can publish evidence early. Only CI itself can
// declare a terminal result, and its completed event gets a fresh lookup.
async function waitForWorkflowArtifacts({
  github,
  context,
  core,
  artifactNames,
  now = Date.now,
  sleep = (milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds)),
}) {
  const run = context.payload.workflow_run;
  if (!run?.id) {
    throw new Error('workflow_run.id is required');
  }
  const names = normalizeArtifactNames(artifactNames);
  const params = { ...context.repo, run_id: run.id };
  const { actions } = github.rest;
  const deadline = now() + EARLY_REPORT_WINDOW_MS;
  const eventHead = run.pull_requests?.[0]?.head?.sha;

  while (true) {
    const current = run.status === 'completed'
      ? run
      : (await actions.getWorkflowRun(params)).data;
    if (current.conclusion === 'cancelled') {
      break;
    }

    // The run keeps its original head_sha, but GitHub can refresh the PR
    // association on the event or during polling after another push.
    const currentHead = current.pull_requests?.[0]?.head?.sha;
    if ((eventHead && eventHead !== run.head_sha) || (currentHead && currentHead !== run.head_sha)) {
      core.notice(`Skipping workflow run ${run.id} for an older PR head.`);
      break;
    }

    const { data } = await actions.listWorkflowRunArtifacts({ ...params, per_page: 100 });
    const uploaded = new Set(
      data.artifacts.filter((artifact) => !artifact.expired).map((artifact) => artifact.name)
    );
    const available = names.filter((name) => uploaded.has(name));
    const missing = names.filter((name) => !uploaded.has(name));
    if (current.status === 'completed' || missing.length === 0) {
      core.setOutput('publish', 'true');
      core.setOutput('available_artifacts', JSON.stringify(available));
      core.setOutput('all_available', String(missing.length === 0));
      core.setOutput('conclusion', current.conclusion || 'in_progress');
      if (missing.length) {
        core.notice(
          `Workflow run ${run.id} completed without these artifacts: ${missing.join(', ')}.`
        );
      }
      return;
    }

    const remainingMs = deadline - now();
    if (current.status !== 'in_progress' || remainingMs <= 0) {
      core.notice(`Deferring the report until workflow run ${run.id} completes.`);
      break;
    }
    await sleep(Math.min(POLL_INTERVAL_MS, remainingMs));
  }

  // The aggregate workflow parses this output even when publication is deferred.
  core.setOutput('publish', 'false');
  core.setOutput('available_artifacts', '[]');
  core.setOutput('all_available', 'false');
}

module.exports = waitForWorkflowArtifacts;
