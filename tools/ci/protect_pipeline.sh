#!/usr/bin/env bash
# Makes main's branch protection require the code owners' review (docs/security.md): a pull request that
# changes a file .github/CODEOWNERS lists waits for a @horizon-rust/council member's approval; every other one
# still merges as soon as `verify` and `verify-static` pass (no approvals are required otherwise). Approvals are
# dismissed by a later push. Existing required checks and their providers are preserved, not installed: both
# checks must already be required.
#
# @horizon-rust/council is allowed to bypass the pull-request review rules (bypass_pull_request_allowances) for
# consistency across council members (who already own the repository). The alternative, not enforcing the
# protection on admins, would also let an admin merge without the checks; here both checks stay required for
# everyone, admins and council included (enforce_admins stays on), and only the review requirement has an
# exception for @horizon-rust/council.
#
# Apply it only once agents open, push and merge pull requests as the horizon-agent GitHub App, not as a council
# member: while agents use a council member's token, that bypass is theirs too, and their changes to listed files
# would skip review.
#
#   tools/ci/protect_pipeline.sh            # print the protection it would set, change nothing
#   tools/ci/protect_pipeline.sh --apply    # set it (needs a repository admin login)
set -euo pipefail
repo=${GITHUB_REPOSITORY:-horizon-rust/horizon}
api="repos/$repo/branches/main/protection"
body=$(gh api "$api" | jq '{
  required_status_checks: (.required_status_checks
    | {strict, checks: [.checks[] | {context, app_id}]}),
  enforce_admins: .enforce_admins.enabled,
  required_pull_request_reviews: {
    require_code_owner_reviews: true,
    required_approving_review_count: 0,
    dismiss_stale_reviews: true,
    require_last_push_approval: false,
    bypass_pull_request_allowances: {users: [], teams: ["council"], apps: []}
  },
  restrictions: null,
  required_linear_history: .required_linear_history.enabled,
  allow_force_pushes: .allow_force_pushes.enabled,
  allow_deletions: .allow_deletions.enabled,
  required_conversation_resolution: .required_conversation_resolution.enabled,
  lock_branch: .lock_branch.enabled,
  allow_fork_syncing: .allow_fork_syncing.enabled
}')
echo "$body"
if [[ "${1:-}" == --apply ]]; then
  gh api -X PUT "$api" --input - <<< "$body" > /dev/null
  set_now=$(gh api "$api" --jq '[.required_pull_request_reviews.require_code_owner_reviews,
    .enforce_admins.enabled, ([.required_pull_request_reviews.bypass_pull_request_allowances.teams[]?.slug]
    | index("council") != null), ([.required_status_checks.checks[].context] | index("verify") != null),
    ([.required_status_checks.checks[].context] | index("verify-static") != null)]
    | map(tostring) | join(" ")')
  if [[ "$set_now" != "true true true true true" ]]; then
    echo "GitHub didn't keep everything (code owners, admins enforced, council bypass, verify, verify-static): $set_now" >&2
    exit 1
  fi
  echo "main now requires code owners' reviews; @horizon-rust/council may bypass them; verify and verify-static are required for everyone."
else
  echo "(not applied: run with --apply)"
fi
