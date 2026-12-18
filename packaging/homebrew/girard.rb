# Template for Casks/girard.rb in uxsoft/homebrew-tap; scripts/render-packaging.sh
# fills in the placeholders and the release workflow publishes it.
cask "girard" do
  version "@VERSION@"
  sha256 "@SHA256_MACOS_ARM64@"

  url "https://github.com/uxsoft/girard-rs/releases/download/v#{version}/Girard-#{version}-macos-arm64.dmg"
  name "Girard"
  desc "Run coding agents side by side"
  homepage "https://github.com/uxsoft/girard-rs"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on arch: :arm64
  depends_on macos: ">= :monterey"

  app "Girard.app"
  binary "#{appdir}/Girard.app/Contents/MacOS/girard"

  zap trash: "~/.girard"
end
