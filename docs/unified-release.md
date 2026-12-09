# Unified build and release

The **Prebuild RynthV** workflow builds Windows x64, Linux x64 and Android ARM64 for desktop pushes, PRs and version tags. Android-only branch pushes/PRs targeting the Android branch run the Android job. The Android source for desktop/tag builds is pinned to `25096481b7e9c22b7cf25d6b85118ff6d252ef76`; update the pin in prebuild.yml when adopting a newer mobile revision.

Download artifacts directly (no outer ZIP): `RynthV-Setup.exe` (NSIS), `RynthV-Windows-x64-Portable.zip`, `RynthV-Linux-x64.tar.gz`, `RynthV-Android-arm64.apk`. All four are attached as-is to a version-tag release after successful builds and tests.

Android currently uses debug signing. For upgrade compatibility, set the repository Actions secret `RYNTHV_ANDROID_DEBUG_KEYSTORE_BASE64` to a base64-encoded persistent debug keystore (alias androiddebugkey, default Android debug passwords). Without it each fresh runner may generate a new key and installation over an older APK can fail. Never commit the keystore. Commercial voicebanks and third-party scores are not embedded by this workflow.

The desktop and mobile source revisions are separate until the platform-specific changes are reconciled.

## Local-only starter assets

Public CI must call `bash android/package.sh LIB RynthV-Android-arm64.apk` with exactly two arguments. The packaging script rejects a third argument under GitHub Actions or CI. A separate archive audit rejects any APK asset entries and voicebank/project file extensions before upload. This deliberately fails closed; adding a redistributable starter bank requires a reviewed licensing and allowlist change.

For private offline packaging of resources you are permitted to use, call `bash android/package.sh LIB RynthV-Android-local.apk /absolute/path/to/local-assets` outside CI. The directory must contain the existing `starter/` layout (voice.nofs, example.svp, profile.png, background.png, license.txt, package-config). Keep it outside the tracked tree or under the ignored `android/local-assets/` directory. Do not upload the local APK, voicebank, or example to Actions or Releases. The public app label remains RynthV and the public APK filename is unchanged.
