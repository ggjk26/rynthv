# Unified build and release

**Prebuild RynthV Desktop** (`prebuild.yml`) builds Windows x64 and Linux x64 on master pushes, desktop PRs, and manual dispatch. **Prebuild RynthV Android** (`android.yml`) runs independently on mobile branch pushes, mobile PRs, and manual dispatch. Normal Android changes do not cancel desktop builds: desktop concurrency has cancel-in-progress disabled, and mobile jobs have their own concurrency group. Desktop ignores Android-only paths and this workflow documentation on master pushes. A desktop integration PR sourced from the mobile branch runs the Android check rather than desktop builds. Version tags from master call the reusable Android workflow as a release dependency and publish the four tested files together. The release/desktop-manual Android revision is pinned to `f815b3b0125296440c2c77a2b8dc903fc220273a` in android.yml; update that pin there (not in prebuild.yml) when adopting a newer mobile source. GitHub may still replace a pending run in the same desktop concurrency group; an already running desktop build is preserved.

Download artifacts directly (no outer ZIP): `RynthV-Setup.exe` (NSIS), `RynthV-Windows-x64-Portable.zip`, `RynthV-Linux-x64.tar.gz`, `RynthV-Android-arm64.apk`. All four are attached as-is to a version-tag release after successful builds and tests.

Android currently uses debug signing. For upgrade compatibility, set the repository Actions secret `RYNTHV_ANDROID_DEBUG_KEYSTORE_BASE64` to a base64-encoded persistent debug keystore (alias androiddebugkey, default Android debug passwords). Without it each fresh runner may generate a new key and installation over an older APK can fail. Never commit the keystore. Commercial voicebanks and third-party scores are not embedded by this workflow.

The desktop and mobile source revisions are separate until the platform-specific changes are reconciled.

## Local-only starter assets

Public CI must call `bash android/package.sh LIB RynthV-Android-arm64.apk` with exactly two arguments. The packaging script rejects a third argument under GitHub Actions or CI. A separate archive audit rejects any APK asset entries and voicebank/project file extensions before upload. This deliberately fails closed; adding a redistributable starter bank requires a reviewed licensing and allowlist change.

For private offline packaging of resources you are permitted to use, call `bash android/package.sh LIB RynthV-Android-local.apk /absolute/path/to/local-assets` outside CI. The directory must contain the existing `starter/` layout (voice.nofs, example.svp, profile.png, background.png, license.txt, package-config). Keep it outside the tracked tree or under the ignored `android/local-assets/` directory. Do not upload the local APK, voicebank, or example to Actions or Releases. The public app label remains RynthV and the public APK filename is unchanged.
