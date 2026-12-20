# Template for narbs/homebrew-tap's Formula/narbs-ptui.rb.
#
# update-ptui-homebrew.sh fills in @VERSION@ and the @SHA256_*@ placeholders from the
# release's checksums.sha256 and opens a pull request to the tap with the result (this
# comment block is dropped). Edit the formula here, not in the tap: each release
# overwrites it.
#
# It installs the prebuilt release binaries rather than building from source: the
# binaries need only the C library, so installs take seconds and need no Rust toolchain.
# The Linux builds target glibc 2.35, Homebrew on Linux's minimum.
#
# No `version` line: Homebrew 7 reads it from the URLs (brew audit rejects it as
# redundant). Older Homebrew misreads these URLs ("64"), but brew updates itself.
class NarbsPtui < Formula
  desc "Terminal image viewer with a file browser and live previews"
  homepage "https://github.com/narbs/ptui"
  license "MIT"

  # Run-time tools ptui shells out to (it checks for both at startup).
  depends_on "chafa"
  depends_on "imagemagick"

  on_macos do
    on_arm do
      url "https://github.com/narbs/ptui/releases/download/v@VERSION@/ptui-@VERSION@-mac-arm64.tar.gz"
      sha256 "@SHA256_MAC_ARM64@"
    end
    on_intel do
      url "https://github.com/narbs/ptui/releases/download/v@VERSION@/ptui-@VERSION@-mac-x86_64.tar.gz"
      sha256 "@SHA256_MAC_X86_64@"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/narbs/ptui/releases/download/v@VERSION@/ptui-@VERSION@-aarch64.tar.gz"
      sha256 "@SHA256_LINUX_AARCH64@"
    end
    on_intel do
      url "https://github.com/narbs/ptui/releases/download/v@VERSION@/ptui-@VERSION@-x86_64.tar.gz"
      sha256 "@SHA256_LINUX_X86_64@"
    end
  end

  def install
    bin.install "ptui"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/ptui --version")
  end
end
