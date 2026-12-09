# Unified build and release

**Prebuild RynthV Desktop** (`prebuild.yml`) builds Windows x64 and Linux x64 on master pushes, desktop PRs, and manual dispatch. **Prebuild RynthV Android** (`android.yml`) runs independently on mobile branch pushes, mobile PRs, and manual dispatch. Normal Android changes do not cancel desktop builds: desktop concurrency has cancel-in-progress disabled, and mobile jobs have their own concurrency group. Desktop ignores Android-only paths and this workflow documentation on master pushes. A desktop integration PR sourced from the mobile branch runs the Android check rather than desktop builds. Version tags from master call the reusable Android workflow as a release dependency and publish the four tested files together. The release/desktop-manual Android revision is pinned to `77402538b196ca1560535864f7d552cae109da10` in android.yml; update that pin there (not in prebuild.yml) when adopting a newer mobile source. GitHub may still replace a pending run in the same desktop concurrency group; an already running desktop build is preserved.

Download artifacts directly (no outer ZIP): `RynthV-Setup.exe` (NSIS), `RynthV-Windows-x64-Portable.zip`, `RynthV-Linux-x64.tar.gz`, `RynthV-Android-arm64.apk`. All four are attached as-is to a version-tag release after successful builds and tests.

Android currently uses debug signing. For upgrade compatibility, set the repository Actions secret `RYNTHV_ANDROID_DEBUG_KEYSTORE_BASE64` to a base64-encoded persistent debug keystore (alias androiddebugkey, default Android debug passwords). Without it each fresh runner may generate a new key and installation over an older APK can fail. Never commit the keystore. Commercial voicebanks and third-party scores are not embedded by this workflow.

The desktop and mobile source revisions are separate until the platform-specific changes are reconciled.

## Public and private Android packaging

Public Android CI checks the pinned mobile source and audits the APK before uploading; private starter assets and voicebank packages must not be committed or uploaded. Local-only packaging is documented on `mobile/android-landscape` in `docs/unified-release.md`. A future public voicebank bundle requires documented redistribution rights and a reviewed allowlist change. No commercial bank or private example is included by default.

Android users can import their own ZIP-format SFPK from the launcher's system document picker. The archive is extracted to a local, content-addressed directory in Workspace/Flat, not bundled in CI. JSON NOFS banks use existing model validation; unsupported binary or incomplete NOFS resources are listed with manifest metadata and dependency diagnostics, not falsely enabled for synthesis.
