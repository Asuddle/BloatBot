#!/usr/bin/env bash
#
# Post or update the sticky BloatBot comment on a PR.
#
# Finds an existing comment carrying the `<!-- bloatbot -->` marker and PATCHes it
# in place, so re-runs update one comment instead of spamming a new one each push.
#
# Requires: gh (GitHub CLI, preinstalled on GitHub runners), jq.
# Env: GH_TOKEN, REPO (owner/name), PR_NUMBER, REPORT_PATH.
set -euo pipefail

: "${REPO:?REPO is required}"
: "${PR_NUMBER:?PR_NUMBER is required}"
: "${REPORT_PATH:?REPORT_PATH is required}"

MARKER="<!-- bloatbot -->"
body="$(cat "$REPORT_PATH")"

# Find an existing marked comment (paginating through all PR comments).
existing_id="$(
  gh api --paginate "repos/$REPO/issues/$PR_NUMBER/comments" \
    --jq "map(select(.body | contains(\"$MARKER\"))) | last | .id // empty"
)"

if [ -n "$existing_id" ]; then
  echo "Updating existing BloatBot comment #$existing_id"
  gh api --method PATCH "repos/$REPO/issues/comments/$existing_id" \
    -f body="$body" >/dev/null
else
  echo "Creating new BloatBot comment"
  gh api --method POST "repos/$REPO/issues/$PR_NUMBER/comments" \
    -f body="$body" >/dev/null
fi
