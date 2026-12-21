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

## Preserve permissions across releases

Keep the bundle identifier `dev.wingsuit.app` and the same Apple developer team for every release. macOS uses the app’s [designated requirement](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements) to recognize an update. The standard Developer ID requirement allows certificate renewal within the team. The updater checks this requirement before replacing a signed installation. The ZIP signatures authenticate the downloads separately.

Users moving from an ad-hoc download may need to approve access once more. Test both **Check for Updates…** and a manual reinstall using the disk image. Compare `codesign -d -r- /Applications/Wingsuit.app` before and after, then confirm the four permissions in **Setup…**. Test local builds separately because they use a per-Mac certificate.

## Interim releases while Apple enrollment is pending

Use this option only if you need to distribute builds before Developer ID is ready. Each interim download uses the same self-signed **Wingsuit Interim** certificate. Customers do not install keys, change trust settings or run scripts. [Gatekeeper may block the first launch](https://support.apple.com/en-us/102445). Users may have to grant access when moving from an ad-hoc build to an interim build, and again when moving to Developer ID. If the next release can wait for Apple, skip the intermediate switch.

The release Mac holds the certificate and private key in `~/Library/Application Support/Wingsuit Release/interim.pem` with mode 600. Keep an encrypted backup outside Git. Only its public fingerprint, `shell/Resources/InterimSigner.sha1`, belongs in the repo. Restore the same file on any replacement release Mac. The one-time `scripts/sign-interim.sh --init` has already been run. Never regenerate this identity for an update. The separate updater key is still required.

Follow the version, commit, tag and draft review steps below. Use the interim mode explicitly for each command. The first two commands run locally and put the installer and updates in `build/download/interim/vX.Y.Z/`.

```sh
scripts/sign-interim.sh --check
# Optional for a smaller update. Point this at the previous published full ZIP.
export WINGSUIT_PREVIOUS_INTERIM_ZIP="$PWD/build/download/interim/v0.1.4/Wingsuit-0.1.4-macOS-arm64.zip"
scripts/package-mac.sh --interim
```

After testing the build and pushing the release tag, create the draft. Review the signing disclosure and uploaded files before publishing.

```sh
scripts/release_mac.py draft --interim --changes "Describe what changed for Mac users."
scripts/release_mac.py publish --interim
```

Once Developer ID is ready, use `--notarize` and the normal release commands below. The updater allows the switch from a verified interim install to a notarized Developer ID app with Wingsuit’s bundle ID and authenticated update ZIP. Subsequent updates must match that Apple team. Never publish an interim build after switching to Developer ID.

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

1. Build from a clean release commit with `scripts/package-mac.sh --notarize`. Test the result, then push the release commit to `main` and the matching `vX.Y.Z` tag.
2. Keep `WINGSUIT_DEVELOPER_ID` set for both commands. The release script checks the app and disk image against that Developer ID team and validates their stapled tickets. It also checks the tag, app version, three checksums, both ZIP signatures and the contents of both updates. The draft command uploads the eight release files from `build/download/vX.Y.Z/` and writes the install and update instructions.
3. Review the draft. Keep the first line linking to this version’s `Wingsuit.dmg`. Run the publish command to compare all uploaded digests with the local files again and mark the verified release as latest.

```sh
scripts/release_mac.py draft --changes "Describe what changed for Mac users."
scripts/release_mac.py publish
```

The disk image contains Wingsuit and an Applications shortcut. Always use the same name, `Wingsuit.dmg`. Each download has a `.sha256` file. Each update ZIP also has a detached `.zip.sig`.

- `Wingsuit-X.Y.Z-macOS-arm64.zip` contains the complete `Wingsuit/Wingsuit.app`. Older versions and source builds need this archive.
- `Wingsuit-X.Y.Z-macOS-arm64-compact.zip` is for the updater only. It replaces large runtime files with their SHA-256 hashes in `Wingsuit/Reuse.json`. The updater authenticates the ZIP, copies matching files from the installed app into a private staging folder, then checks the complete app signature. A missing or changed runtime triggers a fresh download of the full ZIP. A signature failure stops the update.

The compact ZIP reuses the driver, Ollama, MLX and the speech models. It also reuses ONNX Runtime on ad-hoc builds. To reuse ONNX Runtime for an interim update, set `WINGSUIT_PREVIOUS_INTERIM_ZIP` to the absolute path of the previous full ZIP. The packager checks the pinned publisher and library identifier on both copies, strips signatures from temporary copies and compares their bytes. It carries forward the previous signed library only on an exact match, then checks its final hash again before omitting it. Invalid inputs fail the build. Leave the variable unset to include a fresh copy. Changed libraries and Developer ID builds always include the library. Packaging reconstructs and verifies the app before release. Keep the runtime paths in `scripts/release_mac.py` and `shell/Sources/Updates/RuntimeReuse.swift` in sync.

After publication, open the public disk image, drag Wingsuit onto Applications and launch it there. Check Setup and **Check for Updates…**. Verify the previous version can update. Use a new version for subsequent changes.

## Local builds

`scripts/package-mac.sh --unsigned` creates an ad-hoc test DMG and both ZIPs with checksums under `build/download/local/vX.Y.Z/` without updater signatures. It prints all three sizes for comparison and skips submission to Apple. Keep these test bundles separate from your everyday installation. For local development, run `make setup` once and use `make app` to reuse the same [Wingsuit Dev identity](onboarding.md#why-rebuilds-stop-asking). Packaging requires an explicit mode and never publishes anything.
