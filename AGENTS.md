# Agent instructions

## Release authority

The owner has standing approval for agents to run the release once the
version-bump PR is merged and the exact-SHA main push runs of `ci.yml`,
`security.yml` and `distribution.yml` are green. Do not ask again for:

- pushing the `vX.Y.Z` tag on that main commit;
- approving the `release` environment deployment for `release.yml`
  (`gh api repos/{owner}/{repo}/actions/runs/<run-id>/pending_deployments`);
- dispatching `publish-nuget.yml` on the tag and approving its `release`
  environment gate;
- dispatching `verify-published.yml` and bumping the README, Action pin and
  `docs/PUBLISHED_VERIFICATION.md` examples afterwards.

Re-run macOS jobs that fail from runner flakes (cancelled with zero steps,
checkout failures) before treating main as red. Never tag a commit whose main
runs are not green.

The owner still promotes the staged NuGet package on NuGet.org (2FA); tell them
when it is staged.

## Merging

Merge your own PRs with `gh pr merge --admin --merge` once every required check
passes and only the approval is missing.
