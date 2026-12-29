#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Check cold startup on a fresh Ubuntu runner before timing game probes.
# No shared profile, sandbox overrides or retries.
set -euo pipefail
profile=$(mktemp -d)
trap 'rm -rf -- "$profile"' EXIT
export PATH=/usr/bin:/bin
google-chrome --version
time timeout 30s google-chrome --headless --no-first-run --disable-background-networking \
  --user-data-dir="$profile" --dump-dom 'data:text/html,<p>robio</p>' |
  grep -F '<p>robio</p>'
