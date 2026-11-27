#!/bin/sh
# Print the Homebrew formula for a release.
# Usage: scripts/homebrew-formula.sh TAG DIR
# DIR holds the release archives' .sha256 files (beepcli-TAG-TARGET.tar.gz.sha256).
set -eu

tag=$1
dir=$2
version=${tag#v}
repo=https://github.com/ousli/beepcli

targets="aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu"
for target in $targets; do
  file="$dir/beepcli-$tag-$target.tar.gz.sha256"
  [ -f "$file" ] || { echo "missing $file" >&2; exit 1; }
done

checksum() {
  cut -d ' ' -f 1 "$dir/beepcli-$tag-$1.tar.gz.sha256"
}

asset() {
  printf '      url "%s/releases/download/%s/beepcli-%s-%s.tar.gz"\n' "$repo" "$tag" "$tag" "$1"
  printf '      sha256 "%s"\n' "$(checksum "$1")"
}

cat <<EOF
class Beepcli < Formula
  desc "Terminal client for Beeper Desktop: real-time messages, TUI, scripting"
  homepage "$repo"
  version "$version"
  license "MIT"

  on_macos do
    on_arm do
$(asset aarch64-apple-darwin)
    end
    on_intel do
$(asset x86_64-apple-darwin)
    end
  end

  on_linux do
    on_arm do
$(asset aarch64-unknown-linux-gnu)
    end
    on_intel do
$(asset x86_64-unknown-linux-gnu)
    end
  end

  def install
    bin.install "beepcli"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/beepcli --version")
  end
end
EOF
