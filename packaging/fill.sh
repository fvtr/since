#!/bin/sh
# Writes the Homebrew formula and the Scoop manifest for one release.
#   packaging/fill.sh 0.1.0              takes SHA256SUMS from the release (gh)
#   packaging/fill.sh 0.1.0 SHA256SUMS   takes this file
# Publishes nothing: the results land in packaging/out.
set -eu
version=${1:?"which version? packaging/fill.sh 0.1.0"}
version=${version#v}
here=$(cd "$(dirname "$0")" && pwd)
sums=${2:-}
if [ -z "$sums" ]; then
  sums=$(mktemp)
  trap 'rm -f "$sums"' EXIT
  gh release download "v$version" --repo fvtr/since --pattern SHA256SUMS --output - >"$sums"
fi
mkdir -p "$here/out"
for file in homebrew/since.rb scoop/since.json; do
  text=$(sed "s/@VERSION@/$version/g" "$here/$file.in")
  for target in $(printf '%s\n' "$text" | sed -n 's/.*@SHA_\([^@]*\)@.*/\1/p'); do
    sum=$(awk -v t="since-$version-$target." 'index($2, t) == 1 || index($2, "*" t) == 1 { print $1 }' "$sums")
    if [ "${#sum}" -ne 64 ]; then
      echo "no checksum for $target in $version" >&2
      exit 1
    fi
    text=$(printf '%s\n' "$text" | sed "s/@SHA_$target@/$sum/")
  done
  printf '%s\n' "$text" >"$here/out/$(basename "$file")"
done
echo "packaging/out/since.rb"
echo "packaging/out/since.json"
