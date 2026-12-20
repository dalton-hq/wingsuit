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

Use an Apple silicon Mac with the source build tools, the pinned Rust toolchain with `rust-docs`, Python 3.9+, OpenSSL 3 for the updater, and Apple’s `notarytool` and `stapler`. Use the existing Wingsuit update key matching `shell/Resources/UpdateKey.pub`. It is separate from the Apple certificate. Never regenerate that key for a release.

1. Bump the workspace version, lockfile and `CFBundleShortVersionString` together. Increase `CFBundleVersion`. Commit the release source.
2. Set the certificate name below to the identity printed by Keychain. Run from the repo root.

```sh
export WINGSUIT_DEVELOPER_ID='Developer ID Application: Your Name (TEAMID)'
export WINGSUIT_NOTARY_PROFILE=Wingsuit
scripts/package-mac.sh --notarize
```

The script checks credentials first. It verifies the pinned driver and Ollama signatures, signs the other components inside out with the hardened runtime and secure timestamps, then submits the app to Apple. It requires **Accepted** before stapling the ticket. It checks the ticket and Gatekeeper assessment again on the extracted app before signing the final ZIP for updates. For a rejected submission, use the ID printed by the script.

```sh
xcrun notarytool log SUBMISSION_ID --keychain-profile Wingsuit
```

3. Upload all three files from `build/download` to the GitHub release for the exact source tag. The updater needs the matching `.zip` and `.zip.sig`. The `.zip.sha256` is for manual verification. Keep the archive root at `Wingsuit/Wingsuit.app` and use a fresh version for any subsequent change.
4. Update the signing notice in the README and release notes only after verifying that specific public artifact. On a clean Mac, open the download from Finder and check Setup. macOS still asks users for privacy permissions.

## Local builds

`scripts/package-mac.sh --unsigned` creates an ad-hoc test app and checksum under `build/download/local` without an updater signature. Running the script without flags creates an ad-hoc app and signs the ZIP with the updater key. Neither mode submits anything to Apple. Only the explicit `--notarize` path produces a stapled download. None of the build commands publish anything.
