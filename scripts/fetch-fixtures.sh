#!/usr/bin/env bash
# Fetch the gitignored Tier 3/4 stress fixtures.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
FIX="$ROOT/crates/oas-cli/tests/fixtures"

mkdir -p "$FIX/stripe" "$FIX/github"

echo "Tier 3: Stripe OpenAPI spec3.json"
curl -fsSL --max-time 300 -o "$FIX/stripe/spec3.json" \
  "https://raw.githubusercontent.com/stripe/openapi/master/openapi/spec3.json"

echo "Tier 4: GitHub REST API description"
curl -fsSL --max-time 300 -o "$FIX/github/api.github.com.json" \
  "https://raw.githubusercontent.com/github/rest-api-description/main/descriptions/api.github.com/api.github.com.json"

echo "Done. Run stress tests with:"
echo "  cargo test -p oas-cli --test e2e -- --ignored"
