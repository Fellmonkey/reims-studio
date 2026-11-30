## What this changes and why

<!-- Title: Area: what changed (#issue) — e.g. "Platform: fixes QMP watchdog timeout (#12)".
     One change per pull request. Facts only, no water. -->

Fixes #

<!-- Anything larger than a small fix needs an issue we've agreed on first (see CONTRIBUTING.md). -->

## How you tested it

<!-- On a real machine: exact commands and output, before and after. For a UI change, add a screenshot. -->

```text

```

Tested on: <!-- Windows 11 / Linux x.x, Rust version -->

## How you found it

- [ ] I use Reims Studio and ran into this myself
- [ ] I found it by reading the code or comparing with upstream
- [ ] Someone else reported it (link the issue above)

AI tools used to write this change: <!-- yes / no; if yes, which parts and why -->

## Checklist

- [ ] Commits are signed and verified (GitHub shows "Verified")
- [ ] The author is a person; an AI agent is not the contributor (see [CONTRIBUTING.md](../CONTRIBUTING.md))
- [ ] The gates in [`.github/actions/rust-gates`](actions/rust-gates/action.yml) pass locally (commands in [CONTRIBUTING.md](../CONTRIBUTING.md), "Quick start")
- [ ] New or changed shell scripts, workflows or Python pass the scripts job (`shellcheck --severity=error`, `actionlint`, `yamllint -c .github/yamllint.yml .github`, `python -m unittest discover -s scripts/tests -v`)
- [ ] Public docs match the delivered behavior and `CHANGELOG.md` has an `Unreleased` entry
- [ ] If this fixes a bug, the regression test is named `regression_<area>_<number>` and its row exists in `tests/regressions.tsv`
- [ ] Hot-path changes include a repeatable before and after measurement (no criterion bench required)
- [ ] Security issues are not reported here: see [SECURITY.md](../SECURITY.md)
