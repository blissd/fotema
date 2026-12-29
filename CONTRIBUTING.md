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
- New and modified files must carry [REUSE](https://reuse.software)/SPDX
  licence headers
  (Fotema's code is licensed GPL-3.0-or-later; non-code assets may carry
  their own licences, see existing file headers). This is checked by CI.
  Do not let a tool invent licence headers: add them deliberately and
  correctly.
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

If you used generative AI on this contribution, also read the AI
contribution policy below: the sign-off covers your right to submit
the code, and the policy covers how it was made.

## AI contribution policy

AI assistance is permitted, but must be disclosed in the pull request
template: what it was used for, and how you and the AI arrived at the
final code. Reviewers expect concrete evidence that you engaged with and
understand the code: rejections, reworks, and design decisions, not just
a final result. Rubber-stamping AI output is not acceptable. A pull
request with an incomplete AI Disclosure section will not be reviewed
until it is completed. This disclosure works on trust: nothing in CI can
detect undisclosed AI use, so review the code as if the maintainers will
read every line, and disclose generously.

It is your name on the commit, so it is your responsibility: the code you
submit must be something you are entitled to share under GPL-3.0-or-later,
whether you wrote it yourself or got help from a tool or another person. AI
tools can help you write code, but they can't give you permission to publish
it.

Watch for signs that AI output reproduces existing code rather than composing
something new: the tool names a project or package it "found" the code in;
it emits a licence header, copyright notice, or attribution you didn't supply;
or the code is in a style, idiom, or language unlike anything you asked
for. If you see any of these, don't submit that output as-is: identify the
upstream source and check its licence is GPL-3.0-compatible, or rewrite the
code yourself. When in doubt, say so in the pull request description rather
than guessing.

AI-assisted code must pass the project's tests and linters like any other
contribution. Bulk AI-generated contributions (mass refactors, generated
translations, boilerplate) may be declined at maintainer discretion.

### Why we ask

The code of Fotema is GPL-3.0-or-later, and by contributing you agree that
your contribution is licensed to everyone under that licence. Most
jurisdictions require a human author for copyright, so purely
machine-generated output sits in a grey zone that makes it harder for the
project to defend its licence. Disclosure keeps that grey area visible, and
evidence of real review, knowing how the code came about, is the practical
defence against AI output that accidentally copied someone else's code.

Unlike the DCO, CI cannot verify this disclosure. It relies on the author's
honesty, which is why the attestation and the reviewer narrative matter.
