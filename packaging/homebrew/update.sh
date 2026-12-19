#!/bin/bash
# Render packaging/homebrew/Casks/qingyu.rb for a given version and arm64/x86_64 DMG SHA-256 checksums.
# Usage: packaging/homebrew/update.sh <version> <arm64_sha256> <x86_64_sha256> [output_path]
set -euo pipefail
cd "$(dirname "$0")/../.."

if [ $# -lt 3 ] || [ $# -gt 4 ]; then
  echo "Usage: $0 <version> <arm64_sha256> <x86_64_sha256> [output_path]" >&2
  exit 2
fi

version=${1#v}
arm_sha=$2
intel_sha=$3
out=${4:-packaging/homebrew/Casks/qingyu.rb}

for sha in "$arm_sha" "$intel_sha"; do
  if ! [[ "$sha" =~ ^[0-9a-f]{64}$ ]]; then
    echo "Invalid SHA-256: $sha" >&2
    exit 1
  fi
done

mkdir -p "$(dirname "$out")"
cat > "$out" <<RUBY
cask "qingyu" do
  arch arm: "arm64", intel: "x86_64"

  version "$version"
  sha256 arm:   "$arm_sha",
         intel: "$intel_sha"

  url "https://github.com/appdev/QingYu/releases/download/v#{version}/QingYu-#{version}-macos-#{arch}.dmg"
  name "QingYu"
  name "轻羽"
  desc "Fast, local-first rich text notes app compatible with Feishu DocxXML"
  homepage "https://github.com/appdev/QingYu"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :ventura"

  app "Quiet.app"
  binary "#{appdir}/Quiet.app/Contents/MacOS/qingyu"

  postflight do
    system_command "/usr/bin/xattr",
                   args: ["-dr", "com.apple.quarantine", "#{appdir}/Quiet.app"],
                   sudo: false
  end

  zap trash: [
    "~/Library/Application Support/com.s1dashu.quietmd",
    "~/Library/Caches/com.s1dashu.quietmd",
    "~/Library/Preferences/com.s1dashu.quietmd.plist",
    "~/Library/Saved Application State/com.s1dashu.quietmd.savedState",
  ]
end
RUBY

if command -v ruby >/dev/null 2>&1; then
  ruby -c "$out"
fi
