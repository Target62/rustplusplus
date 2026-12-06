locals {
  # EU/FedRAMP jurisdictions have their own S3 endpoint host.
  jurisdiction_host = var.jurisdiction == "default" ? "" : ".${var.jurisdiction}"
  s3_endpoint       = "https://${var.cloudflare_account_id}${local.jurisdiction_host}.r2.cloudflarestorage.com"

  seconds_per_day = 86400

  # Rule 1: always on. Incomplete multipart uploads hold (and bill for) their parts until
  # completed or aborted, and desktop clients can vanish mid-upload.
  abort_multipart_rules = [
    {
      id      = "abort-incomplete-multipart-uploads"
      enabled = true
      conditions = {
        prefix = ""
      }
      abort_multipart_uploads_transition = {
        condition = {
          max_age = var.multipart_abort_after_days * local.seconds_per_day
          type    = "Age"
        }
      }
    }
  ]

  # Rule 2: expire unreviewed clips. Lifecycle rules match key *prefixes* only, so "approved" is
  # modelled as a different prefix: the backend relocates a clip to approved_prefix when staff
  # approve it (see csl-storage keys). Nothing here ever matches approved_prefix.
  expire_unreviewed_rules = [
    for _ in range(var.unreviewed_retention_days > 0 ? 1 : 0) : {
      id      = "expire-unreviewed-clips"
      enabled = true
      conditions = {
        prefix = var.unreviewed_prefix
      }
      delete_objects_transition = {
        condition = {
          max_age = var.unreviewed_retention_days * local.seconds_per_day
          type    = "Age"
        }
      }
    }
  ]

  lifecycle_rules = concat(local.abort_multipart_rules, local.expire_unreviewed_rules)
}

resource "cloudflare_r2_bucket" "clips" {
  account_id    = var.cloudflare_account_id
  name          = var.bucket_name
  location      = var.location_hint
  jurisdiction  = var.jurisdiction
  storage_class = var.storage_class
  force_destroy = var.force_destroy
}

resource "cloudflare_r2_bucket_lifecycle" "clips" {
  account_id   = var.cloudflare_account_id
  bucket_name  = cloudflare_r2_bucket.clips.name
  jurisdiction = var.jurisdiction
  rules        = local.lifecycle_rules

  lifecycle {
    precondition {
      condition     = var.approved_prefix != var.unreviewed_prefix
      error_message = "approved_prefix must differ from unreviewed_prefix, otherwise approved clips would expire."
    }
  }
}

# CORS is only created when the admin dashboard needs it (see README "CORS"). Uploads never need
# it: the desktop app is not a browser, and part PUTs/GETs by presigned URL are plain HTTP.
resource "cloudflare_r2_bucket_cors" "admin_playback" {
  count = length(var.admin_cors_origins) > 0 ? 1 : 0

  account_id   = var.cloudflare_account_id
  bucket_name  = cloudflare_r2_bucket.clips.name
  jurisdiction = var.jurisdiction
  rules = [
    {
      id = "admin-dashboard-playback"
      allowed = {
        origins = var.admin_cors_origins
        methods = ["GET", "HEAD"]
        headers = ["range"]
      }
      expose_headers  = ["Content-Length", "Content-Range", "Accept-Ranges", "ETag"]
      max_age_seconds = 3600
    }
  ]
}

# ---------------------------------------------------------------- backend credentials
#
# R2's S3-compatible credentials are derived from an API token:
#   access_key_id     = token id
#   secret_access_key = hex(SHA-256(token value))
# The token below is scoped to Object Read & Write on THIS bucket only.

data "cloudflare_api_token_permission_groups_list" "r2_item_read" {
  count = var.create_backend_token ? 1 : 0
  name  = "Workers%20R2%20Storage%20Bucket%20Item%20Read"
}

data "cloudflare_api_token_permission_groups_list" "r2_item_write" {
  count = var.create_backend_token ? 1 : 0
  name  = "Workers%20R2%20Storage%20Bucket%20Item%20Write"
}

locals {
  # `one()` fails loudly if Cloudflare renames the group (zero matches) or returns duplicates.
  r2_item_read_group_id = var.create_backend_token ? one([
    for g in data.cloudflare_api_token_permission_groups_list.r2_item_read[0].result : g.id
    if g.name == "Workers R2 Storage Bucket Item Read"
  ]) : null

  r2_item_write_group_id = var.create_backend_token ? one([
    for g in data.cloudflare_api_token_permission_groups_list.r2_item_write[0].result : g.id
    if g.name == "Workers R2 Storage Bucket Item Write"
  ]) : null

  bucket_resource_id = "com.cloudflare.edge.r2.bucket.${var.cloudflare_account_id}_${var.jurisdiction}_${cloudflare_r2_bucket.clips.name}"
}

resource "cloudflare_account_token" "backend" {
  count = var.create_backend_token ? 1 : 0

  account_id = var.cloudflare_account_id
  name       = var.backend_token_name

  policies = [
    {
      effect = "allow"
      permission_groups = [
        { id = local.r2_item_read_group_id },
        { id = local.r2_item_write_group_id },
      ]
      resources = jsonencode({
        (local.bucket_resource_id) = "*"
      })
    }
  ]

  expires_on = var.backend_token_expires_on
  condition  = length(var.backend_token_allowed_cidrs) > 0 ? { request_ip = { in = var.backend_token_allowed_cidrs } } : null
}
