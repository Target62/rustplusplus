terraform {
  required_version = ">= 1.6.0"

  required_providers {
    cloudflare = {
      source = "cloudflare/cloudflare"
      # v5 is the current major (5.30.0 at the time of writing). v5 renamed/reshaped the R2
      # resources compared with v4, so do not loosen this to ">= 4".
      version = "~> 5.30"
    }
  }

  # State contains the backend's R2 secret key (derived from the API token value). Use a remote
  # backend with encryption at rest and restricted access for anything but a throwaway apply,
  # e.g. an S3-compatible backend on a *different* bucket. See README "State and secrets".
}

# Authentication: export CLOUDFLARE_API_TOKEN (a bootstrap token, see README) in the shell that
# runs terraform. No credentials belong in this repository.
provider "cloudflare" {}
