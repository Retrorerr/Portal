#!/bin/bash
# Print "<commit> <tag>" of the newest upstream driver tag.
set -euo pipefail
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/source.env"
# Sorted by date, then by revision (-r2 after -r1 after none). An annotated
# tag lists its commit as "<tag>^{}", which replaces the tag object's id.
git ls-remote --tags "$MESA_REPO" 'mesa-*' | awk '
    { tag = $2; sub(/^refs\/tags\//, "", tag); peeled = sub(/\^\{\}$/, "", tag) }
    tag !~ /^mesa-[0-9]+\.[0-9]+\.[0-9]+-devel-[0-9]+(-r[0-9]+)?$/ { next }
    peeled || !(tag in commit) { commit[tag] = $1 }
    END {
        for (tag in commit) {
            n = split(tag, part, "-")
            revision = part[n] ~ /^r/ ? substr(part[n], 2) : 0
            printf "%s %03d %s %s\n", part[4], revision, commit[tag], tag
        }
    }' | sort | tail -n 1 | cut -d" " -f3-
