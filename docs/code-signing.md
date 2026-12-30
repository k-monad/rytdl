# Code signing policy

This policy covers the two Windows executables that the project builds from this repository, `rytdl-gui.exe` and `rytdl.exe`.

**Current status.** Both v0.5.0 downloads are unsigned. The project is preparing to apply to SignPath Foundation. No approval or certificate is in place. A SHA-256 checksum lets you compare a download with a published file but does not establish the publisher's identity.

If the Foundation accepts the project, releases signed through the program will carry this credit.

> Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## Roles and review

| Role | Responsible maintainer | Responsibility |
| --- | --- | --- |
| Author and committer | [k-monad](https://github.com/k-monad) | Maintain the source, dependencies and build configuration. |
| Reviewer | [k-monad](https://github.com/k-monad) | Review contributions from outside the maintainer team before merging, including changes to build scripts and workflows. |
| Signing approver | [k-monad](https://github.com/k-monad) | Check the source revision, build and both files, then manually approve or reject each signing request in SignPath. |

All team members must use multi-factor authentication on GitHub and SignPath. Automation may submit a request. Only a human approver may authorize signing.

## Release process

1. The [Windows workflow](https://github.com/k-monad/rytdl/actions/workflows/windows.yml) builds both executables from the same commit on a GitHub-hosted runner using the locked Rust dependencies. It runs tests, checks the Windows product and file metadata and uploads the two unsigned files together.
2. Only a manual signing run on the project's `main` branch may submit the resulting GitHub artifact. Pull requests and routine builds cannot request a signature. Local builds and third-party binaries are outside this policy.
3. Before approval, the maintainer checks the commit, workflow changes, artifact contents and version against the intended release. SignPath must verify the origin of the build. Unexpected requests must be rejected.
4. For signed releases, the workflow checks both Windows signatures and timestamps before producing checksums. The maintainer publishes the two executables separately, with checksums and a link to this policy. Unsigned builds must be identified as such.

See the [privacy policy](privacy.md) for details about network requests and local files. Maintainers can consult the [Windows signing setup](signpath.md) and [SignPath Foundation conditions](https://signpath.org/terms).
