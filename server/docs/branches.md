# Branch model

## Branches

- `release-1.x` is the branch containing the published version in each IDE marketplace.
- `beta-1.x` is the branch with the future next release version. It is also published on vscode (as 'pre-release') and PyCharm (on channel 'beta') marketplaces. 
- `main` contains all the new features and refactors that will be included in the next `beta` branch.

Minors (1.x.0) versions are following the pattern: if x is odd, this is a beta version, if x is even, this is a release version.

Example:
```mermaid
gitGraph
  commit id: "1.7.0" tag: "1.7.0"
  branch beta-1.7
  checkout main
  commit id: "feature"
  checkout beta-1.7
  commit id: "fix 1"
  commit id: "fix 2"
  commit id: "1.7.1" tag: "1.7.1"
  commit id: "1.8.0" tag: "1.8.0"
  branch release-1.8
  commit id: "fix 3"
  commit id: "1.8.1" tag: "1.8.1"
  checkout main
  commit id: "1.9.0" tag: "1.9.0"
  branch beta-1.9
  commit id: "fix 4"
  commit id: "1.9.1" tag: "1.9.1"
```

## Fixes

- Fixes merged in beta branch should be fw-ported to the main branch if applicable.
- Fixes merged in release branch should be fw-ported to the beta branch, then to main branch if applicable.

```mermaid
flowchart LR
  R[release-1.6] -- fw PR --> B[beta-1.7] -- fw PR --> M[main]
```

1. Ideally, open the PR on the **oldest live branch** that has the bug.
2. After merge, forward-port to next branch (a bot opens the fw-port PR for you, so you don't forget).
3. Repeat until the fw-port reaches `main`.

- To skip the fw-port of a PR, add the `no-fw` label (e.g. when a fix in `main` gets backported to `beta-1.7`, we don't want to fw-port it to main)
- To fw-port or backport commits manually, use `git cherry-pick -x`.

## Releases

**Release commit:** one commit in its own PR, title = version (e.g. `1.6.3`).
- Version in `server/Cargo.toml` and `server/src/constants.rs`.
- New entry in `changelog.md`. The previous entry moves to the top of `changelog_archive.md`.
- The fw-port bot handles this PR differently: it ports only the changelog.
- Tag it.

**Before a release:** merge or close all open PRs into that branch (search `is:pr is:open base:beta-1.7`).

**After the build+release of a new minor version (`X.Y.0`), the `After release`
workflow** creates `beta-X.Y` (odd) or `release-X.Y` (even) branch for future
fixes.

**New beta (`1.9.0`):** release commit + tag on `main`. The workflow creates the `beta-1.9` branch for future fixes.

**Beta becomes stable (`1.8.0`):**
- Release commit + tag `1.8.0` on `beta-1.7`. The workflow creates the `release-1.8` branch.
