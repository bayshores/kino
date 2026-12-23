#!/usr/bin/env bash
# Passes when a pull request's title or description names an issue of this repository
# (#12 or its link). The number of another pull request does not count.
# Usage: scripts/check-issue-link.sh <owner/repo> <pull request number>
set -euo pipefail

repo="$1"
pr="$2"
text="$(gh api "repos/$repo/pulls/$pr" --jq '.title + "\n" + (.body // "")')"
numbers="$(printf '%s\n' "$text" \
  | { grep -oE "(^|[^[:alnum:]_/&])#[0-9]+|github\.com/$repo/issues/[0-9]+" || true; } \
  | grep -oE '[0-9]+$' | sort -un | head -20 || true)"

for number in $numbers; do
  kind="$(gh api "repos/$repo/issues/$number" \
    --jq 'if .pull_request then "pull request" else "issue" end' 2>/dev/null)" || kind="not found"
  if [ "$kind" = "issue" ]; then
    echo "Names issue #$number."
    exit 0
  fi
  echo "#$number: $kind"
done

echo "This pull request names no issue. Add \"Fixes #<number>\" to its description, or open an"
echo "issue first: see \"Issues first\" in AGENTS.md."
exit 1
