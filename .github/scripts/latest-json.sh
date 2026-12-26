#!/usr/bin/env bash
# Prints the file the PC app reads to find out about a new version.
# Usage: latest-json.sh <version> <notes> <installer url> <signature file>
set -euo pipefail
jq -n --arg version "$1" --arg notes "$2" --arg url "$3" --rawfile signature "$4" --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  '{version: $version, notes: $notes, pub_date: $date, platforms: {"windows-x86_64": {url: $url, signature: $signature}}}'
