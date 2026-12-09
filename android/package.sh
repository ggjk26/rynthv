#!/usr/bin/env bash
# Package the compiled Rust cdylib into a locally signed, installable test APK.
set -euo pipefail
base=$(cd "$(dirname "$0")" && pwd)
so=$(realpath "${1:?pass the ARM64 librynthv.so}")
apk=$(realpath -m "${2:?pass the output APK path}")
starter_args=()
# A bundled starter bank is a local-only opt-in, never an Actions input.
# Reject rather than silently ignoring it so a mistaken workflow fails closed.
if [[ $# -gt 3 ]]; then
    echo "Usage: package.sh LIB OUTPUT [LOCAL_STARTER_ASSETS]" >&2
    exit 1
fi
if [[ $# -gt 2 ]]; then
    if [[ "${GITHUB_ACTIONS:-false}" == "true" || "${CI:-false}" == "true" ]]; then
        echo "Local starter assets are forbidden in CI/public APK builds" >&2
        exit 1
    fi
    starter=$(realpath "${3:?pass the starter assets directory}")
    for file in voice.nofs license.txt package-config; do
        [[ -s "$starter/starter/$file" ]] || { echo "Missing starter/$file" >&2; exit 1; }
    done
    shopt -s dotglob nullglob
    # Only the known private starter assets are accepted. Do not accidentally
    # embed other files from a user-supplied directory.
    for file in "$starter"/starter/*; do
        case "$(basename "$file")" in
            voice.nofs|license.txt|package-config|profile.png|background.png|example.svp) ;;
            *) echo "Unexpected starter asset: $file" >&2; exit 1 ;;
        esac
        [[ -f "$file" && ! -L "$file" && -s "$file" ]] || { echo "Invalid starter asset: $file" >&2; exit 1; }
    done
    for file in "$starter"/*; do
        [[ "$file" == "$starter/starter" && -d "$file" && ! -L "$file" ]] || { echo "Unexpected local asset root entry: $file" >&2; exit 1; }
    done
    shopt -u dotglob nullglob
    starter_args=(-A "$starter")
fi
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
mkdir -p res/drawable-nodpi res/values
cp "$base/../assets/branding/app-icon.png" res/drawable-nodpi/app_icon.png
cp "$base/strings.xml" res/values/strings.xml
"$bt/aapt2" compile --dir res -o resources.zip
"$bt/aapt2" link "${starter_args[@]}" -I "$platform" --manifest "$base/AndroidManifest.xml" -o unsigned.apk resources.zip
cp dex/classes.dex .
cp "$so" lib/arm64-v8a/librynthv.so
zip -q -0 unsigned.apk classes.dex lib/arm64-v8a/librynthv.so
"$bt/zipalign" -f -P 16 4 unsigned.apk aligned.apk
keystore=${ANDROID_DEBUG_KEYSTORE:-$HOME/.android/debug.keystore}
if [[ ! -f "$keystore" ]]; then
    mkdir -p "$(dirname "$keystore")"
    keytool -genkeypair -keystore "$keystore" -storepass android -keypass android \
        -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 -dname 'CN=Android Debug'
fi
"$bt/apksigner" sign --ks "$keystore" --ks-key-alias androiddebugkey --ks-pass pass:android --out "$apk" aligned.apk
"$bt/apksigner" verify --verbose "$apk"
"$bt/zipalign" -c -P 16 4 "$apk"
unzip -tqq "$apk"
if [[ ${#starter_args[@]} -eq 0 ]]; then
    python3 "$base/check-public-apk.py" "$apk"
fi
"$bt/aapt" dump badging "$apk" > package-info.txt
grep -Fq "application-label:'RynthV'" package-info.txt
grep -Fq "native-code: 'arm64-v8a'" package-info.txt
