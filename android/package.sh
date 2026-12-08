#!/usr/bin/env bash
# Package the compiled Rust cdylib into a locally signed, installable test APK.
set -euo pipefail
base=$(cd "$(dirname "$0")" && pwd)
so=$(realpath "${1:?pass the ARM64 librynthv.so}")
apk=$(realpath -m "${2:?pass the output APK path}")
sdk=${ANDROID_HOME:?set ANDROID_HOME}
bt=${ANDROID_BUILD_TOOLS:-$sdk/build-tools/35.0.1}
platform=${ANDROID_PLATFORM_JAR:-$sdk/platforms/android-35/android.jar}
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage"/{classes,dex,lib/arm64-v8a} "$(dirname "$apk")"
cd "$stage"
javac -encoding UTF-8 -source 8 -target 8 -bootclasspath "$platform:$bt/core-lambda-stubs.jar" -d classes "$base"/java/*.java
(cd classes && zip -qr "$stage/classes.jar" .)
"$bt/d8" --min-api 28 --lib "$platform" --output dex classes.jar
"$bt/aapt2" link -I "$platform" --manifest "$base/AndroidManifest.xml" -o unsigned.apk
cp dex/classes.dex .
cp "$so" lib/arm64-v8a/librynthv.so
zip -q unsigned.apk classes.dex lib/arm64-v8a/librynthv.so
"$bt/zipalign" -f -P 16 4 unsigned.apk aligned.apk
keystore=${ANDROID_DEBUG_KEYSTORE:-$HOME/.android/debug.keystore}
if [[ ! -f "$keystore" ]]; then
    mkdir -p "$(dirname "$keystore")"
    keytool -genkeypair -keystore "$keystore" -storepass android -keypass android \
        -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 -dname 'CN=Android Debug'
fi
"$bt/apksigner" sign --ks "$keystore" --ks-key-alias androiddebugkey --ks-pass pass:android --out "$apk" aligned.apk
"$bt/apksigner" verify --verbose "$apk"
