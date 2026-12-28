#!/usr/bin/env bash
set -euo pipefail

[[ ${GITHUB_EVENT_NAME:-} == push && ${GITHUB_REF:-} == refs/heads/main ]]
[[ $(git rev-parse HEAD) == "${GITHUB_SHA:?}" ]]
IFS=, read -ra tags <<< "${TAGS:?}"
source_image=oci-archive:candidate.oci
digest() { skopeo inspect --raw "$1" | sha256sum | cut -d ' ' -f1; }
expected=$(digest "$source_image")
echo "Promoting sha256:$expected"

# A retry may find a partially completed publication. Never replace a release
# or commit tag with a different manifest, even after a fallback rebuild.
errors=$(mktemp)
trap 'rm -f "$errors"' EXIT
for tag in "${tags[@]}"; do
  [[ $tag != *:latest ]] || continue
  if existing=$(digest "docker://$tag" 2>"$errors"); then
    if [[ $existing != "$expected" ]]; then
      echo "Refusing to replace $tag with a different digest" >&2
      exit 1
    fi
  elif ! grep -Eiq 'manifest unknown|name unknown|manifest_unknown|name_unknown' "$errors"; then
    cat "$errors" >&2
    exit 1
  fi
done

publish() {
  skopeo copy --preserve-digests "$source_image" "docker://$1"
  [[ $(digest "docker://$1") == "$expected" ]] || { echo "Digest mismatch for $1" >&2; exit 1; }
}
for tag in "${tags[@]}"; do
  if [[ $tag != *:latest ]]; then publish "$tag"; fi
done
# A newer main push may have completed while this one was building.
for tag in "${tags[@]}"; do
  [[ $tag == *:latest ]] || continue
  tip=$(git ls-remote --exit-code origin refs/heads/main | cut -f1)
  if [[ $tip != "$GITHUB_SHA" ]]; then
    echo 'Main advanced; leaving latest to the newer run.'
    exit 0
  fi
  publish "$tag"
done
