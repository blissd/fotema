<!--
SPDX-FileCopyrightText: © 2024 David Bliss

SPDX-License-Identifier: GFDL-1.3-or-later
-->

# Releasing new versions of Fotema

## Linux Distributions

The only supported Linux distribution is Flatpak.
The only supported version of Fotema is the one [published to Flathub](https://flathub.org/apps/app.fotema.Fotema).

## Preparing a release in this repository

The process is:

1. Select a new version number. Fotema uses semantic versioning with `[major].[minor].[patch]`, like `2.6.0`.
2. Update the version number in `meson.build`.
3. Add a `release` entry under `releases` in `data/app.fotema.Fotema.metainfo.xml.in.in`.
    - Use current date, not a future assumed release date.
    - Only list user-visible changes, such as UI changes and behavioural bug fixes.
    - Credit contributors unless they have asked not to be credited.
4. Commit, push, create PR.

### Creating the version tag

After PR is merged to `main`, create a version tag.
Tag format is `v[major].[minor].[patch]`, such as `v2.6.0`.

```bash
git tag -a -m "Release with new feature" v2.6.0
git push origin v2.6.0
```

## Preparing a release in the app.fotema.Fotema Flathub repository

To publish to Flathub the Flatpak manifest for Fotema must be updated to reference the new release. In the Flathub owned repository [app.fotema.Fotema](https://github.com/flathub/app.fotema.Fotema) edit the [app.fotema.Fotema.json](https://github.com/flathub/app.fotema.Fotema/blob/master/app.fotema.Fotema.json) manifest file to add the release tag and the Git commit hash for the tag. Example:

```json
{
  "sources": [
    {
      "type": "git",
      "url": "https://github.com/blissd/fotema.git",
      "tag": "v2.6.0",
      "commit": "9ecfc1092b096908768a1a44fa0c12cae55b7ee8"
    },
    "cargo-sources.json"
  ]
}
```

This change should be pushed to a new branch with the naming convention `prepare-v2.6.0`. Create a PR for that branch and GitHub Actions will automate the build for the new release. Merging the PR will automatically publish to Flathub.
