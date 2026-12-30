# Windows signing setup

This is the maintainer guide for the [Code signing policy](code-signing.md). Signing stays disabled until SignPath Foundation has accepted the project and the maintainer has verified the configuration.

## Check a build before applying

Open [Windows builds](https://github.com/k-monad/rytdl/actions/workflows/windows.yml) and select a successful run on `main`. The build summary contains the Windows version and SHA-256 hash of each executable. The `rytdl-windows-x64-unsigned` ZIP should contain just `rytdl.exe` and `rytdl-gui.exe` at its root. Both have the product name `rytdl` and the same four-part Windows version derived from Cargo.

The [application](https://signpath.org/apply) asks for the repository, project description, public use, build system and maintainer details. Link the public release, a successful build, the [MIT license](../LICENSE) and the [privacy policy](privacy.md). Provide independent evidence of use where available. Review the [Foundation's conditions](https://signpath.org/terms) and confirm multi-factor authentication for every participant.

## After acceptance

1. Follow the Foundation's onboarding instructions to link this repository to the project using [GitHub as the trusted build system](https://docs.signpath.io/trusted-build-systems/github). Limit repository access to `k-monad/rytdl`. Require origin verification, GitHub-hosted runners and a human approver. Restrict the release policy to the reviewed workflow on `main`.
2. Import [the ZIP artifact configuration](signpath-artifact.xml) in SignPath. It names the two files explicitly and requires a version parameter. The workflow supplies the Windows version, for example `0.5.1.0` for Cargo version `0.5.1`. Compare the expected Foundation publisher name in the workflow with the certificate assigned by SignPath.
3. In the [GitHub environment settings](https://github.com/k-monad/rytdl/settings/environments), keep the `signpath` environment restricted to the `main` branch. Set the following values there. The submission account must only be able to submit requests. It must not approve them.

| Environment setting | Value |
| --- | --- |
| Variable `SIGNPATH_ORGANIZATION_ID` | Organization ID assigned by SignPath |
| Variable `SIGNPATH_PROJECT_SLUG` | Project slug |
| Variable `SIGNPATH_SIGNING_POLICY_SLUG` | Policy slug for manually approved releases |
| Variable `SIGNPATH_ARTIFACT_CONFIGURATION_SLUG` | Slug of the two-file ZIP configuration |
| Secret `SIGNPATH_API_TOKEN` | Submitter token, stored only as an environment secret |
| Variable `SIGNPATH_ENABLED` | Set to `true` last, after checking the other settings |

## Request and publish a signed release

1. Review the intended release commit and Cargo version on `main`. Use a new version for a new release. Leave v0.5.0 and its checksums intact.
2. Open **Windows → Run workflow**, select `main` and check **Request SignPath approval for both executables**. Ordinary pushes, pull requests and unchecked manual runs only build and test. The signing job takes the artifact ID from the same run.
3. In SignPath, verify the repository, branch, exact commit, build and both filenames before approving. The workflow waits up to 55 minutes for completion. If it fails or times out, check the request in SignPath before submitting again.
4. Download `rytdl-windows-x64-signed` only after the verification step passes. Compare its SHA-256 values with the extracted files. Verify both signatures and the publisher again with `Get-AuthenticodeSignature`. Smoke-test both executables. Stop if a file, signature, timestamp or version is missing or unexpected.
5. Create the release at the verified commit. Attach the two signed executables as separate downloads and their new `SHA256SUMS.txt`. Include the [Code signing policy](https://github.com/k-monad/rytdl/blob/main/docs/code-signing.md), the Foundation credit and the actual signing status in the release notes. The workflow has no permission to publish releases.
