# Distribute Wingsuit for macOS

For normal installation, follow the [Mac download instructions](../README.md#quick-start). These steps are for the maintainer publishing a new version.

## One-time Apple setup

1. Use a team in the [Apple Developer Program](https://developer.apple.com/help/account/membership/program-enrollment/). The standard fee is USD 99 per year or the local equivalent.
2. Have the Account Holder create a [Developer ID Application certificate](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/) for distribution outside the App Store. Use the Mac that created the signing request, or import the certificate and its private key into Keychain on the build Mac. A Developer ID Installer certificate is for installer packages.
3. Run `security find-identity -v -p codesigning`. Copy the full **Developer ID Application** name, including the team ID in parentheses. If the name is missing, check the private key and certificate trust in Keychain Access.
4. Store a notarization profile on this Mac. Run the following interactive command in Terminal. Use your Apple Account, developer team ID and an app-specific password when prompted, or an App Store Connect API key. Keep credentials out of the repo, shell history, build logs and chat.

```sh
xcrun notarytool store-credentials Wingsuit
```

See [Apple’s notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow) for credential options and submission logs.

## Build a release

Use an Apple silicon Mac with the source build tools, the pinned Rust toolchain with `rust-docs`, Python 3.9+, OpenSSL 3 for the updater, the GitHub CLI (`gh`), and Apple’s `notarytool` and `stapler` for a notarized build. Use the existing Wingsuit update key matching `shell/Resources/UpdateKey.pub`. It is separate from the Apple certificate. Never regenerate that key for a release.

1. Bump the workspace version, lockfile and `CFBundleShortVersionString` together. Increase `CFBundleVersion`. Commit the release source.
2. Set the certificate name below to the identity printed by Keychain. Run from the repo root.

```sh
export WINGSUIT_DEVELOPER_ID='Developer ID Application: Your Name (TEAMID)'
export WINGSUIT_NOTARY_PROFILE=Wingsuit
scripts/package-mac.sh --notarize
```

The script checks credentials first. It verifies the pinned driver and Ollama signatures, signs the other components inside out with the hardened runtime and secure timestamps, then submits the app to Apple. It requires **Accepted** before stapling the ticket. It checks the ticket and Gatekeeper assessment again on the extracted app before signing both update ZIPs. For a rejected submission, use the ID printed by the script.

```sh
xcrun notarytool log SUBMISSION_ID --keychain-profile Wingsuit
```

## Publish a stable release

Use `scripts/release_mac.py` for every stable release. It keeps the [Download for Mac](https://github.com/dalton-hq/wingsuit/releases/latest/download/Wingsuit.dmg) link working and gives existing installations a signed update.

1. Build from a clean release commit. For an ad-hoc build use `scripts/package-mac.sh` without flags. For Developer ID use the notarized build above. Test the result, then push the release commit to `main` and the matching `vX.Y.Z` tag.
2. Run the draft command from that commit with a short summary of the changes. It checks the tag, app version, three checksums, both ZIP signatures and the contents of both updates. It uploads the eight release files from `build/download/vX.Y.Z/` and writes the install and update instructions.
3. Review the draft. Keep the first line linking to this version’s `Wingsuit.dmg`. Run the publish command to compare all uploaded digests with the local files again and mark the verified release as latest.

```sh
scripts/release_mac.py draft --changes "Describe what changed for Mac users."
scripts/release_mac.py publish
```

The disk image contains Wingsuit and an Applications shortcut. Always use the same name, `Wingsuit.dmg`. Each download has a `.sha256` file. Each update ZIP also has a detached `.zip.sig`.

- `Wingsuit-X.Y.Z-macOS-arm64.zip` contains the complete `Wingsuit/Wingsuit.app`. Older versions and source builds need this archive.
- `Wingsuit-X.Y.Z-macOS-arm64-compact.zip` is for the updater only. It replaces large runtime files with their SHA-256 hashes in `Wingsuit/Reuse.json`. The updater authenticates the ZIP, copies matching files from the installed app into a private staging folder, then checks the complete app signature. A missing or changed runtime triggers a fresh download of the full ZIP. A signature failure stops the update.

The compact ZIP reuses the driver, Ollama, MLX and the speech models. It also reuses ONNX Runtime on ad-hoc builds. Developer ID builds include that library because signing it adds a fresh timestamp. Packaging reconstructs and verifies the app before release. Keep the runtime paths in `scripts/release_mac.py` and `shell/Sources/Updates/RuntimeReuse.swift` in sync.

After publication, open the public disk image, drag Wingsuit onto Applications and launch it there. Check Setup and **Check for Updates…**. Verify the previous version can update. Use a new version for subsequent changes.

## Local builds

`scripts/package-mac.sh --unsigned` creates an ad-hoc test DMG and both ZIPs with checksums under `build/download/local/vX.Y.Z/` without updater signatures. The script prints all three sizes for comparison. Running it without flags creates an ad-hoc app and signs both ZIPs with the updater key. Neither mode submits anything to Apple. The explicit `--notarize` path signs, submits and staples both the app and the disk image. None of the build commands publish anything.
