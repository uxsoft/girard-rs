# Template for Casks/wisp.rb in uxsoft/homebrew-tap; scripts/render-packaging.sh
# fills in the placeholders and the release workflow publishes it.
cask "wisp" do
  version "@VERSION@"
  sha256 "@SHA256_MACOS_ARM64@"

  url "https://github.com/uxsoft/wisp/releases/download/v#{version}/Wisp-#{version}-macos-arm64.dmg"
  name "Wisp"
  desc "Run coding agents side by side"
  homepage "https://github.com/uxsoft/wisp"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on arch: :arm64
  depends_on macos: ">= :monterey"

  app "Wisp.app"
  binary "#{appdir}/Wisp.app/Contents/MacOS/wisp"

  zap trash: "~/.wisp"
end
