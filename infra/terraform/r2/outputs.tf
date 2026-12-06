output "bucket_name" {
  description = "R2 bucket name (CSL_R2_BUCKET)."
  value       = cloudflare_r2_bucket.clips.name
}

output "s3_endpoint" {
  description = "S3 API endpoint (CSL_R2_ENDPOINT)."
  value       = local.s3_endpoint
}

output "region" {
  description = "S3 region string to configure (CSL_R2_REGION). R2 only accepts \"auto\"."
  value       = "auto"
}

output "access_key_id" {
  description = "S3 access key id for the backend (CSL_R2_ACCESS_KEY_ID) = API token id. Null when create_backend_token = false."
  value       = one(cloudflare_account_token.backend[*].id)
}

output "secret_access_key" {
  description = "S3 secret access key for the backend (CSL_R2_SECRET_ACCESS_KEY) = SHA-256 of the token value. Sensitive; stored in Terraform state."
  value       = one([for t in cloudflare_account_token.backend : sha256(t.value)])
  sensitive   = true
}

output "backend_env" {
  description = "Ready-to-use environment for the backend (`terraform output -json backend_env`). Sensitive."
  sensitive   = true
  value = var.create_backend_token ? {
    CSL_R2_ENDPOINT          = local.s3_endpoint
    CSL_R2_BUCKET            = cloudflare_r2_bucket.clips.name
    CSL_R2_REGION            = "auto"
    CSL_R2_ACCESS_KEY_ID     = cloudflare_account_token.backend[0].id
    CSL_R2_SECRET_ACCESS_KEY = sha256(cloudflare_account_token.backend[0].value)
    CSL_R2_PATH_STYLE        = "true"
  } : null
}

output "lifecycle_summary" {
  description = "Human-readable summary of the lifecycle policy that was applied."
  value = {
    abort_incomplete_multipart_after_days = var.multipart_abort_after_days
    expire_prefix                         = var.unreviewed_retention_days > 0 ? var.unreviewed_prefix : null
    expire_after_days                     = var.unreviewed_retention_days > 0 ? var.unreviewed_retention_days : null
    never_expired_prefix                  = var.approved_prefix
  }
}
