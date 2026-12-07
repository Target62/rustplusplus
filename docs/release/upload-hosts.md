# Upload host list for release builds (CSL_UPLOAD_HOSTS, SEC-211 / SEC-304)

The desktop app only sends clip parts and thumbnails to hosts on an allow-list
(`apps/desktop/src-tauri/src/url_policy.rs`, checked again inside `csl-uploader` for every
presigned part URL). The list is:

* the API host (from the compiled-in API URL),
* `*.r2.cloudflarestorage.com` (Cloudflare R2 S3 endpoint, the backend default), and
* every entry of the **build-time** environment variable `CSL_UPLOAD_HOSTS`, read with
  `option_env!("CSL_UPLOAD_HOSTS")`. Comma-separated; an entry starting with `.` (for example
  `.media.example.com`) also allows its sub-domains.

It is baked into the binary at compile time; changing it needs a new release. It is a host list,
not a secret.

## Release workflow wiring

`release.yml` (job `desktop-windows`) passes it to the `tauri-action` build step from the
**repository variable** `CSL_UPLOAD_HOSTS` (Settings, Secrets and variables, Actions, Variables):

```yaml
env:
  CSL_UPLOAD_HOSTS: ${{ vars.CSL_UPLOAD_HOSTS }}
```

A preceding step `Check CSL_UPLOAD_HOSTS` prints the value, or an annotation warning when the
variable is empty or unset. An empty value does **not** fail the build: the defaults above still
work, which is acceptable for beta builds only.

## What to set

Set it to the exact host(s) the backend signs URLs for. With the default R2 endpoint the host is
`<account_id>.r2.cloudflarestorage.com` (backend env `CSL_R2_ENDPOINT`/`CSL_R2_ACCOUNT_ID`;
`terraform output -json backend_env` in `infra/terraform/r2`). With a custom domain on the bucket
(`CSL_R2_ENDPOINT=https://media.example.com`) it is that domain; without the variable such a
build would reject every upload. Example value (placeholder):

```
<account_id>.r2.cloudflarestorage.com
```

## SEC-304 residual

The default `*.r2.cloudflarestorage.com` wildcard accepts the bucket host of **any** Cloudflare
account, so a malicious API response (or a compromised API) could steer an upload to an
attacker-owned R2 account. Setting an explicit bucket host narrows the app to ours. Note that the
wildcard stays in the allow-list regardless of `CSL_UPLOAD_HOSTS` (the variable adds hosts, it
does not replace the defaults), so the explicit entry reduces drift but does not remove the
residual until the app drops the wildcard when an explicit list is compiled in. That is a change
in `url_policy.rs` / `csl-uploader` (Agents 07/06); see the report of T2.26.

Release checklist item: confirm the variable is set and matches the production
`CSL_R2_ENDPOINT` host (`release-checklist.md`, section 0).
