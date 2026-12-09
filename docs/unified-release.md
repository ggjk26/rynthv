# Unified build and release

The **Prebuild RynthV** workflow builds Windows x64, Linux x64 and Android ARM64 for desktop pushes, PRs and version tags. Android-only branch pushes/PRs targeting the Android branch run the Android job. The Android source for desktop/tag builds is pinned to `f815b3b0125296440c2c77a2b8dc903fc220273a`; update the pin in prebuild.yml when adopting a newer mobile revision.

Download artifacts directly (no outer ZIP): `RynthV-Setup.exe` (NSIS), `RynthV-Windows-x64-Portable.zip`, `RynthV-Linux-x64.tar.gz`, `RynthV-Android-arm64.apk`. All four are attached as-is to a version-tag release after successful builds and tests.

Android currently uses debug signing. For upgrade compatibility, set the repository Actions secret `RYNTHV_ANDROID_DEBUG_KEYSTORE_BASE64` to a base64-encoded persistent debug keystore (alias androiddebugkey, default Android debug passwords). Without it each fresh runner may generate a new key and installation over an older APK can fail. Never commit the keystore. Commercial voicebanks and third-party scores are not embedded by this workflow.

The desktop and mobile source revisions are separate until the platform-specific changes are reconciled.

## Public and private Android packaging

Public Android CI checks the pinned mobile source and audits the APK before uploading; private starter assets and voicebank packages must not be committed or uploaded. Local-only packaging is documented on `mobile/android-landscape` in `docs/unified-release.md`. A future public voicebank bundle requires documented redistribution rights and a reviewed allowlist change. No commercial bank or private example is included by default.

Android users can import their own ZIP-format SFPK from the launcher's system document picker. The archive is extracted to a local, content-addressed directory in Workspace/Flat, not bundled in CI. JSON NOFS banks use existing model validation; unsupported binary or incomplete NOFS resources are listed with manifest metadata and dependency diagnostics, not falsely enabled for synthesis.
