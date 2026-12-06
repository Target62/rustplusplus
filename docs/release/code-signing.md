# Windows code signing

Status: **no certificate yet** (PROGRESS.md blocker 4). `release.yml` skips signing gracefully and
labels the release "UNSIGNED BUILD"; unsigned installers trigger SmartScreen ("Windows protected
your PC") and are frequently quarantined by antivirus, which is a real adoption problem for a
tool that records the screen. Sign before any public release.

There are two independent signatures; do not confuse them:

| Signature | Purpose | Key |
|---|---|---|
| Authenticode (this document) | publisher identity, SmartScreen, AV trust | certificate from a CA or Azure |
| Tauri updater (minisign) | integrity of auto-updates | `TAURI_SIGNING_PRIVATE_KEY` |

## Options

| Option | Cost (order of magnitude, re-check) | SmartScreen | CI friendliness | Notes |
|---|---|---|---|---|
| OV certificate (Sectigo, DigiCert, ...) | ~100-400 USD/yr | **no instant reputation**; builds reputation per certificate/file over time, early downloads still warn | since 2023 CA/B rules the private key must live on a hardware token/HSM, so a plain `.pfx` secret is generally **not available** for new OV certs; use the CA's cloud signing or an HSM service | cheapest, slow reputation |
| EV certificate | ~250-600 USD/yr | EV status was historically an instant SmartScreen bypass; Microsoft has since reduced that special treatment, so do not rely on it (verify current behaviour) | hardware token or cloud HSM only; needs an HSM-capable runner or the CA's remote signing API | rigorous company validation (weeks) |
| **Azure Trusted Signing** (renamed Azure Artifact Signing; check current name) | ~10 USD/month | Microsoft-issued short-lived certificates; builds reputation through Microsoft's own identity validation, generally the smoothest path | native: service principal, no key material in CI, short-lived certs | requires an eligible organisation/individual identity validation in supported regions; availability for the CSL's country must be checked |
| Self-signed / none | free | always warns | n/a | dev builds only |

### Recommendation

1. **Azure Trusted Signing** if CSL's entity qualifies for identity validation: no private key to
   steal, cheap, CI-native (`release.yml` already supports it).
2. Otherwise an **OV/EV certificate with cloud signing** from a CA that offers a signing API or
   works with `signtool` through a KSP (DigiCert KeyLocker, SSL.com eSigner, Sectigo cloud, ...). The
   workflow's PFX path (`WINDOWS_CERTIFICATE`) is for CAs that still hand out exportable PFX
   (e.g. certificates issued before the 2023 rule, or an internal CA); for HSM-only keys add a
   custom signing step/`signCommand` using the vendor's CLI.
3. Never commit a certificate, PFX or password. Never sign from developer laptops for releases.

## SmartScreen reputation

* Reputation attaches to the signing identity and to file hashes. A brand new certificate (or
  unsigned binary) is "unknown" until enough users install without reports. Expect warnings for the
  first weeks regardless of signing type with OV.
* Keep the **publisher name stable** (do not change the certificate subject between releases) and
  the installer file name/product name stable.
* Distribute from one canonical HTTPS URL (GitHub release or own domain); avoid re-hosting.
* Submit each new installer hash as a false positive to Microsoft Security Intelligence
  (https://www.microsoft.com/wdsi/filesubmission) if it gets flagged; same for the major AV
  vendors. Keep the SBOM and checksums public to ease vendor reviews.
* The recorder uses screen capture and audio loopback APIs; some AV heuristics dislike that. A
  signed, timestamped binary with consistent metadata (version resource, company name, description)
  reduces false positives. (Version resources come from the `csl-recorder` build: proposed
  `winres`/`embed-resource` addition for Agent 02.)

## CI wiring (implemented in release.yml)

Signing mode is chosen at build time from what is configured; secrets/variables are listed in
`ci-cd.md`.

**PFX:** `WINDOWS_CERTIFICATE` (base64) + `WINDOWS_CERTIFICATE_PASSWORD`. The workflow imports it
into `Cert:\CurrentUser\My`, signs `csl-recorder.exe` with `signtool` (SHA-256, RFC 3161
timestamp `http://timestamp.digicert.com`), and tells Tauri to sign the app exe and the NSIS
installer through `bundle.windows.certificateThumbprint` / `digestAlgorithm` / `timestampUrl`
injected via `--config`.

**Azure Trusted Signing:** service principal secrets (`AZURE_TENANT_ID`, `AZURE_CLIENT_ID`,
`AZURE_CLIENT_SECRET`) with role "Trusted Signing Certificate Profile Signer" on the signing
account, plus variables `AZURE_SIGNING_ENDPOINT` (regional, e.g. `https://eus.codesigning.azure.net`),
`AZURE_SIGNING_ACCOUNT`, `AZURE_SIGNING_PROFILE`. The workflow installs `trusted-signing-cli` and
sets Tauri's `bundle.windows.signCommand` to call it for every binary (`%1`).

Always timestamp: the signature must stay valid after the certificate expires.

## Verification

```powershell
Get-AuthenticodeSignature .\CSL-Capture_0.1.0_x64-setup.exe | Format-List Status, SignerCertificate, TimeStamperCertificate
signtool verify /pa /v .\csl-recorder.exe
```

Part of `release-checklist.md` section 2.

## To do when a certificate is chosen

1. Create the credential, store secrets in the repo (environment-scoped, with required reviewers on
   the `release` environment - proposed: add `environment: release` to the `desktop-windows` job).
2. Dry-run with a `vX.Y.Z-beta.N` tag; verify signatures on a clean VM.
3. Record the decision in DECISIONS.md and remove the unused path from `release.yml`.
