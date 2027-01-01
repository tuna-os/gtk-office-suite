// Skips a scheduled run only when an earlier scheduled run of the same
// workflow passed on the same commit (#3198). Push, pull request and dispatch
// runs do not count: they can run fewer jobs than the schedule. Every doubt
// ends in skip=false. No dependencies, so it runs in any job container.
"use strict";

const { appendFileSync } = require("node:fs");

async function earlierSuccess(env) {
  const { GITHUB_EVENT_NAME, GITHUB_REPOSITORY, GITHUB_WORKFLOW_REF, GITHUB_SHA } = env;
  const file = env.INPUT_WORKFLOW;
  if (GITHUB_EVENT_NAME !== "schedule") return null;
  const own = `${GITHUB_REPOSITORY}/.github/workflows/${file}@`;
  if (!GITHUB_WORKFLOW_REF.startsWith(own)) return null;

  const url =
    `${env.GITHUB_API_URL}/repos/${GITHUB_REPOSITORY}/actions/workflows/` +
    `${encodeURIComponent(file)}/runs?head_sha=${GITHUB_SHA}&event=schedule&status=success&per_page=10`;
  const response = await fetch(url, {
    headers: { accept: "application/vnd.github+json", authorization: `Bearer ${env.INPUT_TOKEN}` },
    signal: AbortSignal.timeout(30000),
  });
  if (!response.ok) throw new Error(`the Actions API answered ${response.status}`);
  const { workflow_runs: runs } = await response.json();
  // The filters are checked again here: a run is skipped on what the reply
  // says, not on what was asked for.
  return runs.find(
    (run) =>
      String(run.id) !== env.GITHUB_RUN_ID &&
      run.event === "schedule" &&
      run.conclusion === "success" &&
      run.head_sha === GITHUB_SHA,
  );
}

async function main(env) {
  let earlier;
  try {
    earlier = await earlierSuccess(env);
  } catch (error) {
    console.log(`::warning title=schedule-gate::running in full: ${String(error.message).replace(/\s+/g, " ")}`);
  }
  appendFileSync(env.GITHUB_OUTPUT, `skip=${Boolean(earlier)}\n`);
  if (earlier) {
    const line = `Skipped: scheduled run ${earlier.id} of ${env.INPUT_WORKFLOW} already passed on ${env.GITHUB_SHA}.`;
    console.log(line);
    appendFileSync(env.GITHUB_STEP_SUMMARY, `${line}\n`);
  }
}

main(process.env);
