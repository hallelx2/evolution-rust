#!/usr/bin/env bash
# Build for both processors and publish as the version in Cargo.toml and as latest.
# Needs `docker login ghcr.io` first.
set -euo pipefail
cd "$(dirname "$0")/.."
image=${IMAGE:-ghcr.io/hallelx2/evolution-rust}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [ -n "$(git status --porcelain)" ]; then
  echo "commit your changes first, so the image matches a commit" >&2
  exit 1
fi
docker buildx build --platform linux/amd64,linux/arm64 \
  --label "org.opencontainers.image.version=$version" \
  --label "org.opencontainers.image.revision=$(git rev-parse HEAD)" \
  -t "$image:$version" -t "$image:latest" --push .
docker buildx imagetools inspect "$image:$version"
