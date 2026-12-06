# Cloudflare R2 for CSL Capture (Terraform)

Provisions everything the backend needs for clip storage (ADR-0009, ARCHITECTURE.md §8):

| Resource | Purpose |
|---|---|
| `cloudflare_r2_bucket.clips` | the clip bucket (location hint + jurisdiction configurable) |
| `cloudflare_r2_bucket_lifecycle.clips` | abort incomplete multipart uploads after 3 days; expire `clips/` after N days; `approved/` is never touched |
| `cloudflare_r2_bucket_cors.admin_playback` | **optional**, only if `admin_cors_origins` is set (see "CORS") |
| `cloudflare_account_token.backend` | API token scoped to *Object Read & Write on this bucket only*; its id/secret are the S3 credentials |

The desktop app never receives these credentials: the backend (`csl-storage::R2Store`) presigns
per-part PUT URLs (<= 15 min) and admin GET URLs (<= 10 min).

Provider: `cloudflare/cloudflare` **~> 5.30** (v5 is the current major; 5.30.0 released 2026-12-04).

## Apply steps

1. **Bootstrap token** (human, one time). In the Cloudflare dashboard create an *Account API
   token* for the account with: `Workers R2 Storage: Edit`, `Account API Tokens: Edit` and
   `API Tokens: Read` (needed to look up permission-group ids). This token only runs Terraform;
   it is not the backend's runtime token.
2. Configure:
   ```bash
   cd infra/terraform/r2
   cp terraform.tfvars.example terraform.tfvars      # edit account id, region, retention
   export CLOUDFLARE_API_TOKEN=...                   # bootstrap token, never committed
   terraform init
   terraform plan -out tfplan
   terraform apply tfplan
   ```
3. Hand the credentials to the backend's secret manager (never to the repo or the desktop):
   ```bash
   terraform output -json backend_env     # CSL_R2_ENDPOINT, CSL_R2_BUCKET, CSL_R2_REGION,
                                          # CSL_R2_ACCESS_KEY_ID, CSL_R2_SECRET_ACCESS_KEY, CSL_R2_PATH_STYLE
   ```
   `csl-storage` reads exactly these variables (`R2Config::from_env`). `CSL_R2_REGION` is `auto`.
4. Rotate: set `backend_token_expires_on`, then `terraform apply -replace=cloudflare_account_token.backend`
   and redeploy the backend with the new values. Restrict the token to the backend's egress IPs with
   `backend_token_allowed_cidrs`.

### State and secrets

The API token value (and therefore the derived S3 secret) lands in Terraform state. Use a remote
backend with encryption and tight access (a *different* bucket/account than the clips), or run
with `create_backend_token = false` and create the token by hand. Never commit `*.tfstate` or
`terraform.tfvars` (both are git-ignored here).

## Lifecycle policy

| Rule | Scope | Action | Variable |
|---|---|---|---|
| `abort-incomplete-multipart-uploads` | whole bucket | abort after 3 days | `multipart_abort_after_days` |
| `expire-unreviewed-clips` | prefix `clips/` | delete 90 days after upload | `unreviewed_prefix`, `unreviewed_retention_days` (0 = off) |
| (none) | prefix `approved/` | kept forever | `approved_prefix` |

R2 lifecycle rules match on key **prefixes** (and object age), not tags, so "unreviewed vs
approved" is expressed by key location: `csl_storage::clip_object_key` writes
`clips/{user_id}/{clip_id}.mp4`; when staff approve a clip the backend calls
`R2Store::copy_object(clips/…, approved/…)` followed by `ObjectStore::delete` on the source
(`csl_storage::approved_object_key` builds the destination). Lifecycle execution is asynchronous
(R2 evaluates rules roughly daily), so expiry is "at least N days", not exact.

## CORS

None by default, deliberately:

* Uploads: the desktop app is not a browser, so CORS never applies to part PUTs.
* Admin playback with a plain `<video src="<presigned GET url>">` is a no-CORS media request;
  range requests for seeking work without any CORS headers.
* CORS is needed only if the admin SPA reads bytes from JavaScript (`fetch`/XHR, e.g. custom
  downloads with progress), or loads media with the `crossorigin` attribute (needed to capture
  thumbnails/frames into a `<canvas>`, or WebCodecs/MSE players). In that case set
  `admin_cors_origins = ["https://admin.example.com"]`; the rule allows only `GET`/`HEAD` and the
  `Range` request header from exactly those origins (no wildcards).

## Validation status

* `terraform fmt -check -recursive` passes (Terraform 1.13.0, downloaded from releases.hashicorp.com).
* `terraform init` / `terraform validate` could **not** be run in the authoring sandbox: the
  Terraform provider registry (`registry.terraform.io`) and the provider's release downloads are
  blocked by its egress proxy, so the provider schema was unavailable. Resource and attribute names
  were checked against the provider's published v5.30 docs (`docs/resources/r2_bucket*.md`,
  `account_token.md`, `docs/data-sources/api_token_permission_groups_list.md`). Run
  `terraform init && terraform validate && terraform plan` once with network access before the
  first apply; commit the generated `.terraform.lock.hcl` afterwards.
* Live R2 behaviour (S3 API quirks, lifecycle execution, token scoping) is an explicit pending
  milestone (ADR-0009); `csl-storage` is tested against the moto S3 emulator only.

## Cost model

Source: Cloudflare R2 pricing, <https://developers.cloudflare.com/r2/pricing/>. **The sandbox
this was written in could not reach that page**, so the rates below are the published *Standard*
rates as known on 2026-12-06 and must be re-checked against the live page before budgeting
(they are the only inputs; the formulas are exact).

| Item | Standard | Infrequent Access |
|---|---|---|
| Storage | $0.015 / GB-month | $0.01 / GB-month |
| Class A ops (PUT/POST/LIST, UploadPart, CreateMultipartUpload, Complete, ListParts, CopyObject) | $4.50 / million | $9.00 / million |
| Class B ops (GET/HEAD) | $0.36 / million | $0.90 / million |
| Data retrieval | free | $0.01 / GB |
| Egress to internet | **free** | **free** |
| Free tier (Standard, monthly) | 10 GB-month, 1 M Class A, 10 M Class B | — |

Assumptions (GB = 1000 MB): 500 players x 20 clips/week x 150 MB; 52 weeks/12 months.

* Clips: 500 x 20 x 52 / 12 = **43,333 clips/month**; ingest 43,333 x 150 MB = **6,500 GB (6.5 TB)/month**.
* Class A per clip: `csl-storage` plans 8 MiB parts, so 150 MB = 18 parts; plus CreateMultipartUpload,
  CompleteMultipartUpload and ~1 ListParts on average (resumes) = ~21 ops -> **0.91 M Class A/month**.
  That fits in the 1 M free allowance; beyond it, $4.50 per extra million (e.g. doubling the player
  count costs about $4/month more). Class B (HEAD after upload, admin previews/downloads at a few range
  requests per clip) is ~0.2 M/month, inside the 10 M free allowance.
* Egress: every clip viewed once by staff = 6.5 TB/month of downloads for **$0** (at a typical
  hyperscaler internet-egress price of $0.09/GB the same traffic would be ~$585/month).

Monthly storage cost depends on retention. 10 % of clips are assumed to be approved and kept
forever (accumulating 0.65 TB/month; 7.8 TB after 12 months); 90 % are unreviewed and expire:

| `unreviewed_retention_days` | Unreviewed stored (steady state) | + approved after 12 months | Storage $/month at month 12 |
|---|---|---|---|
| 30 | 5.85 TB | 7.8 TB | **~$205** |
| 60 | 11.7 TB | 7.8 TB | **~$292** |
| 90 (default) | 17.55 TB | 7.8 TB | **~$380** |
| 180 | 35.1 TB | 7.8 TB | **~$643** |
| 0 (never expire, all kept) | — | 78 TB | **~$1,170** and growing $97.5/month |

(`(GB - 10 free) x $0.015`.) Class A/B operations add ~$0 at this scale, egress $0, so
**the bill is storage; retention is the lever** (about $97.5 per 6.5 TB retained). Moving old
approved clips to `InfrequentAccess` would cut storage by a third but adds a retrieval fee and
doubles operation prices; it is not worth it for staff content that is re-watched.
Terraform itself, the bucket and tokens cost nothing. Billing is per account, so the free tier is
shared with any other R2 usage (e.g. an installer/update bucket).
