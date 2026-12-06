variable "cloudflare_account_id" {
  description = "Cloudflare account ID that owns the bucket (dashboard -> account home -> Account ID)."
  type        = string

  validation {
    condition     = can(regex("^[0-9a-f]{32}$", var.cloudflare_account_id))
    error_message = "cloudflare_account_id must be a 32 character lowercase hex string."
  }
}

variable "bucket_name" {
  description = "Name of the R2 bucket that stores clips."
  type        = string
  default     = "csl-capture-clips"

  validation {
    condition     = can(regex("^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$", var.bucket_name))
    error_message = "R2 bucket names are 3-63 characters: lowercase letters, digits and hyphens, not starting/ending with a hyphen."
  }
}

variable "location_hint" {
  description = "Preferred bucket location (best effort, only honoured when the bucket is first created): apac, eeur, enam, weur, wnam or oc. Pick the region closest to most players and to the backend."
  type        = string
  default     = "enam"

  validation {
    condition     = contains(["apac", "eeur", "enam", "weur", "wnam", "oc"], var.location_hint)
    error_message = "location_hint must be one of apac, eeur, enam, weur, wnam, oc."
  }
}

variable "jurisdiction" {
  description = "Data jurisdiction guarantee: default, eu or fedramp. Cannot be changed after creation. Use eu if clips must stay in the EU."
  type        = string
  default     = "default"

  validation {
    condition     = contains(["default", "eu", "fedramp"], var.jurisdiction)
    error_message = "jurisdiction must be default, eu or fedramp."
  }
}

variable "storage_class" {
  description = "Default storage class for new objects: Standard or InfrequentAccess (cheaper storage, retrieval fee and higher operation prices; see README cost model)."
  type        = string
  default     = "Standard"

  validation {
    condition     = contains(["Standard", "InfrequentAccess"], var.storage_class)
    error_message = "storage_class must be Standard or InfrequentAccess."
  }
}

variable "force_destroy" {
  description = "Allow `terraform destroy` to delete a non-empty bucket. Leave false in production."
  type        = bool
  default     = false
}

# ---------------------------------------------------------------- lifecycle

variable "multipart_abort_after_days" {
  description = "Abort (and stop billing for) incomplete multipart uploads after this many days. ARCHITECTURE.md §8 specifies 3."
  type        = number
  default     = 3

  validation {
    condition     = var.multipart_abort_after_days >= 1 && var.multipart_abort_after_days <= 365
    error_message = "multipart_abort_after_days must be between 1 and 365."
  }
}

variable "unreviewed_prefix" {
  description = "Key prefix of freshly uploaded clips (csl-storage CLIPS_PREFIX). Objects here expire after unreviewed_retention_days unless the backend moves them to the approved prefix."
  type        = string
  default     = "clips/"

  validation {
    condition     = can(regex("^[a-z0-9_-]+/$", var.unreviewed_prefix))
    error_message = "unreviewed_prefix must be a single path segment ending in a slash, e.g. clips/."
  }
}

variable "approved_prefix" {
  description = "Key prefix of staff-approved clips (csl-storage APPROVED_PREFIX). No lifecycle rule ever touches it."
  type        = string
  default     = "approved/"

  validation {
    condition     = can(regex("^[a-z0-9_-]+/$", var.approved_prefix))
    error_message = "approved_prefix must be a single path segment ending in a slash, e.g. approved/."
  }
}

variable "unreviewed_retention_days" {
  description = "Delete objects under unreviewed_prefix this many days after upload. 0 disables expiry (storage then grows without bound, see cost model)."
  type        = number
  default     = 90

  validation {
    condition     = var.unreviewed_retention_days >= 0 && var.unreviewed_retention_days <= 3650
    error_message = "unreviewed_retention_days must be between 0 and 3650."
  }
}

# ---------------------------------------------------------------- CORS

variable "admin_cors_origins" {
  description = "Browser origins of the admin dashboard that must read clips with fetch/XHR or <video crossorigin> (e.g. [\"https://admin.example.com\"]). Leave empty (default) when playback uses a plain <video src=presigned-url>, which needs no CORS. See README."
  type        = list(string)
  default     = []

  validation {
    condition     = alltrue([for o in var.admin_cors_origins : o != "*" && can(regex("^https?://[^/]+$", o))])
    error_message = "Each origin must look like https://host[:port] (no path, no wildcard)."
  }
}

# ---------------------------------------------------------------- backend token

variable "create_backend_token" {
  description = "Create the scoped API token (and derived S3 credentials) used by the backend. Set false if you manage credentials elsewhere."
  type        = bool
  default     = true
}

variable "backend_token_name" {
  description = "Display name of the backend's account API token."
  type        = string
  default     = "csl-capture-backend-r2"
}

variable "backend_token_expires_on" {
  description = "RFC 3339 expiry of the backend token (e.g. 2027-12-31T00:00:00Z) to force rotation, or null for none."
  type        = string
  default     = null
}

variable "backend_token_allowed_cidrs" {
  description = "Restrict the backend token to these source IPv4/IPv6 CIDRs (the backend's egress IPs). Empty = any IP."
  type        = list(string)
  default     = []
}
