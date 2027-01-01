#!/usr/bin/env bash
# Decides whether this run of a CI workflow does its work. A scheduled run is skipped only when the last run of the
# same workflow on this branch passed on this same commit. Anything else runs: new commits, a last run that failed,
# was cancelled or never finished, no earlier run, and an error while asking GitHub. Runs started by hand always run.
#
# A skipped run ends green on the same commit, so the next scheduled run reads it as the pass it stands for.
set -euo pipefail

# GITHUB_WORKFLOW_REF looks like owner/repo/.github/workflows/ci.yml@refs/heads/main
workflow="${GITHUB_WORKFLOW_REF%%@*}"
workflow="${workflow##*/}"

# The runs of this workflow on branch $1 that started before this one, newest first. Pull request runs and runs
# from forks are left out: they can carry the same branch name without having checked this branch.
earlier_runs() {
  local response
  response="$(gh api --method GET "repos/$GITHUB_REPOSITORY/actions/workflows/$workflow/runs" \
    -f branch="$1" -f per_page=50 -f exclude_pull_requests=true "${@:2}")" || return 1
  jq -ce --argjson current "$GITHUB_RUN_ID" --arg branch "$1" --arg repo "$GITHUB_REPOSITORY" '
    if (.workflow_runs | type) != "array" then error("no list of runs") else .workflow_runs end
    | map(select(
        .id < $current
        and .head_branch == $branch
        and .head_repository.full_name == $repo
        and (.event == "schedule" or .event == "workflow_dispatch" or .event == "push")
      ))
    | sort_by(-.id)
    | map({id, head_sha, status, conclusion, html_url})
  ' <<<"$response"
}

decide() {
  if [ "$GITHUB_EVENT_NAME" != schedule ]; then
    echo "true Started by $GITHUB_EVENT_NAME."
    return
  fi
  if [ "${GITHUB_RUN_ATTEMPT:-1}" != 1 ]; then
    echo "true This run was started again by hand."
    return
  fi
  local runs last
  if ! runs="$(earlier_runs "$GITHUB_REF_NAME")"; then
    echo "::warning::Could not read the earlier runs of $workflow." >&2
    echo "true The last run is unknown."
    return
  fi
  last="$(jq -c '.[0] // empty' <<<"$runs")"
  if [ -z "$last" ]; then
    echo "true There is no earlier run on $GITHUB_REF_NAME."
    return
  fi
  local sha outcome url
  sha="$(jq -r '.head_sha' <<<"$last")"
  outcome="$(jq -r 'if .status == "completed" then (.conclusion // "unknown") else .status end' <<<"$last")"
  url="$(jq -r '.html_url' <<<"$last")"
  if [ "$sha" != "$GITHUB_SHA" ]; then
    echo "true There are new commits since the last run ($url)."
  elif [ "$outcome" != success ]; then
    echo "true The last run on this commit did not pass ($outcome): $url"
  else
    echo "false No new commits, and the last run passed: $url"
  fi
}

decision="$(decide)"
run="${decision%% *}"
reason="${decision#* }"
if [ "$run" = true ]; then message="Running. $reason"; else message="Skipping. $reason"; fi
echo "$message"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then echo "$message" >>"$GITHUB_STEP_SUMMARY"; fi
echo "run=$run" >>"$GITHUB_OUTPUT"

base=""
if [ "$run" = true ] && [ "${FIND_BASE:-false}" = true ]; then
  if passed="$(earlier_runs main -f status=success)"; then
    base="$(jq -r --arg sha "$GITHUB_SHA" \
      '[.[] | select(.conclusion == "success" and .head_sha != $sha)][0].head_sha // ""' <<<"$passed")"
  else
    echo "::warning::Could not read the earlier passed runs of $workflow."
  fi
fi
echo "base=$base" >>"$GITHUB_OUTPUT"
