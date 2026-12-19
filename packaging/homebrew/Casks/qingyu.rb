cask "qingyu" do
  arch arm: "arm64", intel: "x86_64"

  version "0.2.6"
  sha256 arm:   "REPLACE_WITH_ARM64_SHA256",
         intel: "REPLACE_WITH_X86_64_SHA256"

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
