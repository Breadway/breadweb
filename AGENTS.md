# AGENTS.md: Repo hygiene

Scope: branching, remotes and safety. The design is in [README.md](README.md).

## Branches

Single trunk: `main`. Use short-lived `feature/x` or `fix/x` branches, open a
pull request on GitHub, and delete the branch once merged.

## Remotes

- `origin`: GitHub (`Breadway/breadweb`). The primary: push and open PRs here.
- `forgejo`: `git.breadway.dev/Breadway/breadweb`. The secondary copy. Do not
  merge PRs there: work merged only on a mirror can be overwritten.

Issues are tracked on breadboard under the key `WEB`.

Every PR description needs a closing line with the GitHub issue number, such as
`Closes #3 (WEB-3)`. Breadboard uses it to show the PR and issue as one; a plain
mention or a comment with the URL does not link them.

## Safety

- Tests use a temporary browser profile. Never read or change the user's own
  browser profiles, cookies or passwords.
- Test windows in a private headless session, not in a live one.

## Don't

- Don't embed credentials in remote URLs.
