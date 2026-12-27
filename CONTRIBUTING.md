<!--
SPDX-FileCopyrightText: © 2026 David Bliss

SPDX-License-Identifier: GFDL-1.3-or-later
-->

# Contributing to Fotema

Thank you for considering a contribution to Fotema!

## Building

Install `flatpak`, `flatpak-builder`, and [just](https://github.com/casey/just).

Install [prek](https://prek.j178.dev/) for pre-commit hooks using
[uv](https://github.com/astral-sh/uv):

```bash
uv tool install prek
```

To build a local development release, run:

```bash
just devel
```

## Reporting issues

Please check existing issues first, then open a new issue describing what you
expected, what happened, and how to reproduce it.

## Submitting pull requests

- Keep PR titles and commit messages in
  [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/)
  format (`feat:`, `fix:`, `docs:`, …). This is checked by CI.
- Run `just devel` before pushing so that local builds and pre-commit hooks
  pass.
- New and modified files must carry REUSE/SPDX licence headers
  (Fotema is licensed GPL-3.0-or-later). This is checked by CI. Do not let a
  tool invent licence headers: add them deliberately and correctly.
- Fill out the pull request template, including the AI disclosure section.

## Developer Certificate of Origin (DCO)

Fotema requires every commit to be signed off under the
[DCO](https://developercertificate.org/). By adding a
`Signed-off-by:` trailer
you affirm that you wrote the contribution or have the right to submit it,
and that its provenance is fully disclosed. This is checked by CI.

Sign off your commits with:

```bash
git commit -s
```

If the DCO check fails because commits are missing the trailer, rewrite the
commits to add it, then force-push:

```bash
# Sign off the most recent commit
git commit --amend --no-edit -s

# Sign off all commits in the PR (rebase, assuming branches off main)
git rebase main --exec 'git commit --amend --no-edit -s'

# Then force-push to update the PR
git push --force-with-lease
```

Note that amending rewrites history, hence `--force-with-lease`. Only rewrite
your own commits.

## AI contribution policy

AI assistance is permitted, but must be disclosed in the pull request
template: which tool you used, what it was used for, and — importantly — what
changed when you reviewed the AI-generated code. Reviewers expect a concrete
account of your corrections, rewrites, or deletions; rubber-stamping AI output
is not acceptable.

You, the human contributor, are the sole licence-grantor. You take full
responsibility that contributions are original or correctly licensed under
GPL-3.0-or-later. Treat AI tools like a search engine: convenient and
fallible, and incapable of granting you any rights. Output that may derive
from GPL-incompatible sources cannot be accepted.

AI-generated code must meet the same standards as human-written code: correct
REUSE/SPDX headers, project style, and real testing. Bulk AI-generated
contributions (mass refactors, generated translations, boilerplate) may be
declined at maintainer discretion.

### Why we ask

Fotema is licensed GPL-3.0-or-later. Contributors grant that licence and
assert they have the right to do so (GPL-3.0 §7 and §9). Most jurisdictions
require a human author for copyright, so purely machine-generated output sits
in a grey zone that weakens the project's ability to enforce its licence.
Disclosure keeps that grey area visible, and review evidence — knowing what
you changed — is the practical defence against licence-poisoned output from
models trained on incompatible code.
