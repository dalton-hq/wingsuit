# macOS release checklist

Use the [distribution guide](../distribution.md) for the signing, notarization and publishing commands.

## Before building

- [ ] Bump the version in [Cargo.toml](../../Cargo.toml), the lockfile and [Info.plist](../../shell/Resources/Info.plist). Increase the build number.
- [ ] Review the release diff for credentials, real account details, private paths and recordings. Keep signing keys, scan reports and raw logs outside the checkout.
- [ ] Verify the checks in [CI](../../.github/workflows/ci.yml) and [secret scanning](../../.github/workflows/secrets.yml). Run `make test`, `make lint`, `make deny` and `scripts/test-sign-update.sh`. Use a test account for any live app tests.
- [ ] Check that the [quick start](../../README.md#quick-start), [permission descriptions](../permissions.md) and demos match the release, including model defaults, cloud access and which actions run immediately.

## Build and test

- [ ] Build from a clean release commit using `scripts/package-mac.sh --notarize` on the signing Mac. Keep the existing Apple team and the signing key matching [UpdateKey.pub](../../shell/Resources/UpdateKey.pub). Verify stapled tickets on both the app and disk image.
- [ ] On a fresh Apple silicon Mac account, drag the app from the disk image to Applications. Follow Setup through the model download, permissions and relaunch. Check the first task without Homebrew or a provider key.
- [ ] Test **Check for Updates…** from a previous updater-enabled version. Verify the app version, CLI and permissions after relaunch. Check the [transition notes](../distribution.md#upgrading-from-interim-releases) if changing signing identities.

## Publish

- [ ] Confirm the release tag points to the tested commit. Follow [Publish a stable release](../distribution.md#publish-a-stable-release) to prepare the GitHub draft. Inspect the release notes and verify the DMG and checksum, both updater ZIPs, their checksums and signatures.
- [ ] Publish the verified draft using the release script. Check the stable [Download for Mac](https://github.com/dalton-hq/wingsuit/releases/latest/download/Wingsuit.dmg) link and the [release notes](https://github.com/dalton-hq/wingsuit/releases/latest).
