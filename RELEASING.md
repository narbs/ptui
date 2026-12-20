PTUI - Picture TUI - RELEASING
==============================

Releases are built and published by GitHub Actions. Locally you only bump the
version and push a tag; `.github/workflows/release.yml` does everything else on
GitHub's runners, so the release machine needs no nasm, makepkg, cargo-aur, AUR
SSH key or Homebrew tap checkout.

Cutting a release
-----------------

1. Merge the work into `main`.
2. Add a `CHANGELOG.md` entry for the new version and commit it. The entry must start
   with `PTUI X.Y.Z released` - it becomes the GitHub release notes, and both
   `release.sh` and the workflow refuse to release without it. Update `README.md` if
   controls or configuration changed, and `NEWS.md` if the release deserves an
   announcement.
3. Run:

       ./release.sh --minor          # or --patch / --major
       ./release.sh --dry-run --minor  # rehearse: bump + test, then restore; commits nothing

   It checks you are on a clean `main` in sync with origin, that the CHANGELOG entry
   exists, bumps `Cargo.toml`, runs `cargo test` (which also refreshes `Cargo.lock`),
   commits `Bump release to vX.Y.Z`, creates the annotated tag, asks before pushing
   (`YES=1` skips the prompt) and pushes `main` and the tag.

4. Follow the workflow it prints. End to end it takes about 25-40 minutes, most of it the
   Homebrew step waiting for the tap's own CI.

What the release workflow does
------------------------------

Triggered by the `vX.Y.Z` tag. Jobs:

- **version** - checks the tag matches `Cargo.toml` and that the CHANGELOG entry exists.
- **build** - builds with `--features fast-jpeg` for Linux x86_64 and aarch64 (on
  Ubuntu 22.04, so the binaries need only glibc 2.35 - Homebrew on Linux's minimum,
  and enough for Debian 12; the build fails if that creeps up) and macOS arm64 +
  x86_64. Runs the tests on Linux. **Signs the macOS binaries** with the Developer ID
  Application certificate (hardened runtime, secure timestamp) and **notarizes** them
  with Apple. Packs each as the name `src/upgrade.rs` expects -
  `ptui-X.Y.Z-x86_64.tar.gz`, `ptui-X.Y.Z-aarch64.tar.gz`,
  `ptui-X.Y.Z-mac-arm64.tar.gz`, `ptui-X.Y.Z-mac-x86_64.tar.gz` - and runs
  `ptui --version` from each. The Linux tarballs also carry LICENSE, README/NEWS/CHANGELOG
  and the example config, because the AUR package installs them from the x86_64 one.
- **publish** - creates the GitHub release with the CHANGELOG entry as notes, uploads the
  four tarballs and one `checksums.sha256` (what `ptui upgrade` verifies against). It
  also uploads `ptui-X.Y.Z-mac-aarch64.tar.gz`, an identical copy of the arm64 one:
  `ptui upgrade` in 2.8.0 and earlier asked for that name on Apple Silicon, so this lets
  those versions upgrade. A re-run updates the notes and replaces the assets.
- **aur** - in an `archlinux:base-devel` container: downloads the Linux asset *as
  published* (so the checksum is of the bytes AUR users will fetch), renders
  `packaging/aur/PKGBUILD` with `packaging/aur/render.sh` (pkgver, sha256sums,
  `.SRCINFO`), builds the package with `makepkg` to prove it verifies and installs, and
  pushes `PKGBUILD` + `.SRCINFO` to `ssh://aur@aur.archlinux.org/ptui.git`. AUR's host key
  is pinned in `packaging/aur/known_hosts`.
- **homebrew** - calls `.github/workflows/homebrew.yml`, which taps `narbs/tap`, trusts the
  `narbs-ptui` formula (Homebrew 6 refuses untrusted non-official taps) and runs
  `./update-ptui-homebrew.sh X.Y.Z`: renders `packaging/homebrew/narbs-ptui.rb` with the
  release's checksums (the formula installs the prebuilt binaries, no compiling), opens
  a pull request to the tap, waits for the tap's CI to install and test it
  (`check-homebrew-ci.sh --formula`), then squash-merges it.

Pre-release tags (`vX.Y.Z-rc1`) publish a GitHub pre-release and skip AUR and Homebrew.

Rehearsals on pull requests: a PR that changes the workflow, `packaging/`, `scripts/`,
the Homebrew scripts or `Cargo.toml`/`Cargo.lock` runs the same workflow without
publishing - all four builds (macOS signed and notarized), the release notes, the AUR
render, an AUR SSH login check, and a Homebrew tap-token check. Nothing is pushed
anywhere. Dependabot's PRs get no repository secrets, so on those the macOS binaries are
left unsigned and the credential checks are skipped.

`.github/workflows/ci.yml` runs clippy and the tests on Linux and macOS for every push
to `main` and every pull request.

Secrets
-------

Repository secrets (Settings -> Secrets and variables -> Actions):

- `AUR_SSH_PRIVATE_KEY` - an ed25519 private key whose public half is on the AUR account
  that maintains `ptui` (AUR -> My Account -> SSH Public Key; one key per line).
- `HOMEBREW_TAP_TOKEN` - a fine-grained personal access token for `narbs/homebrew-tap`
  only, with Contents: read and write, Pull requests: read and write, Actions: read.
  Set an expiry and renew it before then.
- macOS signing and notarization (same names as funcspec-cli):
  - `APPLE_CERTIFICATE_BASE64` - the **Developer ID Application: Tambit Software LLC**
    certificate with its private key, exported from Keychain Access as `.p12`, base64.
    Not an Apple Distribution certificate (App Store only). **Expires 2028-01-19**
    (Apple now issues these for about 13 months): renew it and update this and the next
    secret before then, or releases fail to sign. Do not revoke the old certificate -
    let it expire - or software already signed with it may stop launching.
  - `APPLE_CERTIFICATE_PASSWORD` - the `.p12` export password.
  - `APPLE_ID` - the Apple ID's **primary** email (christian@tambitsoftware.com), not a
    sign-in alias: notarytool rejects an alias with "The account does not exist".
  - `APPLE_ID_PASSWORD` - an app-specific password for that Apple ID
    (account.apple.com -> Sign-In and Security -> App-Specific Passwords), format
    `xxxx-xxxx-xxxx-xxxx`, not the account password.
  - `APPLE_TEAM_ID` - `89A85NT3Y4`.

  Check them without releasing anything: `gh workflow run check-signing.yml -R narbs/ptui`
  (imports the certificate, signs a scratch binary, and checks the notary credentials
  read-only; prints names, dates and pass/fail, never values).

If a release fails part-way
---------------------------

Every job can be re-run from the workflow run page (`gh run rerun <id> --failed`) and is
safe to repeat: publish replaces the assets, aur pushes only if the PKGBUILD changed,
and the Homebrew script finds an already-open PR or an already-updated formula. If the
Homebrew tap's CI fails, the PR is left open and unmerged (users stay on the previous
version); push a fix to its branch, then re-run the job or run
`./update-ptui-homebrew.sh X.Y.Z` locally.

A re-run uses the workflow files as they were at the tag. If the fix is in a workflow,
re-run the Homebrew step from `main` for the released version instead - it never
rebuilds or touches the release assets:

    gh workflow run homebrew.yml -R narbs/ptui -f version=X.Y.Z

Don't re-run the whole release for that: rebuilding replaces the tarballs with different
bytes, which no longer match the checksum the AUR package was published with.

Packaging lives in this repository: change `packaging/aur/PKGBUILD` here, not in the AUR
repository, since each release overwrites it. To check a change locally on Arch:

    packaging/aur/render.sh 2.8.0 <sha256-of-linux-asset> /tmp/aur-out
    (cd /tmp/aur-out && makepkg --nodeps)

The Homebrew tap
----------------

`update-ptui-homebrew.sh` (run by the workflow, or by hand to retry) downloads
`https://github.com/narbs/ptui/archive/refs/tags/vX.Y.Z.tar.gz`, updates
`Formula/narbs-ptui.rb`, runs `brew style` and `brew audit --strict --online`, commits
`Update ptui to vX.Y.Z` on branch `narbs-ptui-X.Y.Z`, opens a pull request, waits for the
tap's CI and squash-merges it. Options: `--no-merge` (open and wait, don't merge),
`--no-push` (commit locally only). It is safe to re-run with the same version.

### The tap's CI

Every push and pull request to the tap runs `brew test-bot` (`.github/workflows/tests.yml` in the tap) on Linux
and macOS 26, against the latest Homebrew. It can fail for reasons no local check
covers: from 2.3.0 to 2.7.6 every run failed in `brew doctor` because the Linux runner's glibc
was too old for Homebrew, and nothing reported it. To check a run by hand:

    ./check-homebrew-ci.sh                                    # the run for the tap's HEAD
    ./check-homebrew-ci.sh <commit>                           # or a given tap commit
    ./check-homebrew-ci.sh --formula narbs/tap/narbs-ptui <pr-head-commit>

Pushes to the tap's `main` check setup and syntax only. The formula itself is built and tested
(`brew test-bot --only-formulae`) only on pull requests, and only on those that change the
formula: a pull request touching just the workflows builds nothing. That is why releases go
through a pull request: until 2.7.6 they were pushed straight to `main`, never built, and a
missing `pkgconf` build dependency went unnoticed. Make any other change to the formula as a
pull request too.

A green run alone does not prove the formula was built: test-bot also goes green when it
skips a formula, or with a failed step "ignored" (a linkage failure was, once). `--formula`
reads every job's log and passes only if each one ran `brew install --build-bottle` and
`brew test` for the formula, with nothing FAILED, SKIPPED or ignored.

Running `brew doctor` on your own machine is not a stand-in: it checks your Homebrew install,
not the clean one CI uses. Run the Linux checks locally in CI's own container instead:

    ./check-homebrew-linux.sh                 # setup, syntax, and a full build + test (~10 min)
    ./check-homebrew-linux.sh --syntax-only   # setup and syntax only (~1 min)

It runs `brew test-bot`'s Linux steps in `ghcr.io/homebrew/brew:main` against the tap as it is
on disk, uncommitted changes included, and never modifies it. Run it before pushing a change to
how the formula builds. It needs Docker without sudo (membership of the `docker` group). It is
not part of `release.sh`, since it takes about ten minutes and a version bump alone does not
change how the formula builds.

After the release
-----------------

- Verify the packages: `yay -S ptui-bin` (AUR), `brew upgrade narbs-ptui` (Homebrew),
  `ptui upgrade` from the previous version.
- `NEWS.md` is a per-release announcement file and ships in the packages. Update it when a
  release deserves an announcement.
- If a default in `config.rs` changes, update `docs/example.config.ptui.json` to match;
  `test_example_config_matches_defaults` fails until you do.

Development builds
------------------

Not part of releasing, but adjacent:

    ./build_and_run.sh            # debug build with fast-jpeg + debug-output, stderr to log.txt
    ./release_build_and_run.sh    # release build with fast-jpeg, stderr to log.txt
