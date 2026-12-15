# Releasing

1. Raise `version` in `Cargo.toml`.
2. Publish a release on GitHub with the tag `v<version>`.

A workflow builds `wtm-<version>-win-x64.zip` and attaches it a few minutes later, with its SHA-256.
Until then, wtm doesn't see the release, so installed copies don't try to update to it.

Building and testing locally: see [TESTING.md](../TESTING.md).
