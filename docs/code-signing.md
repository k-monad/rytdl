# Code signing policy

The Windows desktop app (`rytdl-gui.exe`) and CLI (`rytdl.exe`) share one project-managed, self-signed Authenticode certificate. The original [v0.5.0 release](https://github.com/k-monad/rytdl/releases/tag/v0.5.0) remains unsigned and predates this workflow.

## Verify a self-signed build

Windows does not automatically trust this certificate. SmartScreen can still warn about an unknown publisher. You do not need to install a root certificate or change Windows security settings to verify the download.

Use the [GitHub CLI](https://cli.github.com/) to verify the file against the project's [Windows workflow](https://github.com/k-monad/rytdl/actions/workflows/windows.yml). Run the command for the executable you downloaded.

```powershell
gh attestation verify .\rytdl-gui.exe --repo k-monad/rytdl --signer-workflow k-monad/rytdl/.github/workflows/windows.yml --source-ref refs/heads/main
gh attestation verify .\rytdl.exe --repo k-monad/rytdl --signer-workflow k-monad/rytdl/.github/workflows/windows.yml --source-ref refs/heads/main
```

Check that the attested source commit matches the release. You can add `--source-digest` followed by the full commit SHA to require a specific revision. These attestations cover the signed executables and their checksum file. They establish the GitHub workflow origin. They do not certify the publisher's legal identity or guarantee that a program is safe.

The following SHA-256 fingerprint identifies the current certificate.

```text
F4DB576DF169A1D1D778B98AB0814E38B5687CBFA34A003AB85016740CB509DA
```

To inspect the embedded signer in PowerShell, substitute the filename you downloaded.

```powershell
$signature = Get-AuthenticodeSignature -LiteralPath .\rytdl.exe
$signature.SignerCertificate.GetCertHashString('SHA256')
```

A matching fingerprint identifies the certificate. Use the attestation to verify the actual file. If verification fails, do not run the file.

## Maintainer workflow

1. Review the intended commit on `main`. In **Actions → Windows → Run workflow**, choose `main` and check **Self-sign and attest both executables**. Use the default Windows 2025 image or select Windows 2022 if the default queue is delayed. Pull requests and ordinary pushes run the build and tests without signing.
2. A dedicated GitHub-hosted Windows job downloads only the tested pair from the same run. It checks the filenames and version metadata, signs both files with SHA-256 and verifies each signature with the Windows SDK and the pinned fingerprint. It trusts the pinned certificate only on the disposable runner during verification.
3. The job generates `SHA256SUMS.txt` from the signed bytes and creates GitHub attestations. Download `rytdl-windows-x64-self-signed` and verify both executables before publishing them separately with their checksums. The workflow cannot publish releases.
4. Use a new version for a new release. Keep already published files and tags intact.

## Certificate management

The `windows-signing` environment is restricted to the `main` branch. Its encrypted secrets `RYTDL_PFX_BASE64` and `RYTDL_PFX_PASSWORD` hold a password-protected code-signing key and its password. Only the signing step uses them. Keep private keys out of source control, logs and uploaded artifacts.

The certificate expires on **December 30, 2029 UTC**. The project does not use an external Authenticode timestamp service. Rotate the certificate before it expires or if the key is compromised. Pause signing, replace both environment secrets with a new code-signing identity, update the SHA-256 fingerprint here and in the workflow, and verify a fresh manual build. Record the change in the next release notes.
