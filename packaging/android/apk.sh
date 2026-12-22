#!/bin/zsh
# The signed release APK: builds the Rust library (PROFILE=dist, fat LTO, stripped; ABIS default
# arm64-v8a), then Gradle's release APK signed with Quiet's key, then checks the signature and the
# 16 KB alignment. Writes dist/android-<version>/QingYu-<version>-android-arm64.apk and its .sha256
# (scripts/publish-downloads.sh takes it as it is).
# --play builds a separate signed Google Play bundle (docs/mobile/google-play.md).
#
# Explicit signing environment or a local signing file takes precedence over the login keychain.
# The keychain stores `quiet-android-keystore` (base64 PKCS12, alias "quiet") and its password
# as `quiet-android-keystore-password`. Android updates require the same signing key.
set -e
cd "${0:A:h}/../.."
source packaging/android/env.sh
abis=(${=ABIS:-arm64-v8a})
if [[ $1 == --play && $# == 1 ]]; then
  : ${BUNDLETOOL_JAR:?Set BUNDLETOOL_JAR to the official bundletool-all jar}
  abis=(arm64-v8a)
  unset SKIP_RUST
elif (( $# )); then
  print -u2 'Usage: packaging/android/apk.sh [--play]'
  exit 2
fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[[ -n $SKIP_RUST ]] || ABIS="$abis" PROFILE=dist packaging/android/build-rust.sh

if [[ -z ${QUIET_ANDROID_KEYSTORE:-} && ! -f packaging/android/signing.local.properties ]]; then
  tmp=$(mktemp -d); trap 'rm -rf $tmp' EXIT
  security find-generic-password -s quiet-android-keystore -w | base64 -d > $tmp/quiet.p12
  export QUIET_ANDROID_KEYSTORE=$tmp/quiet.p12 QUIET_ANDROID_KEY_ALIAS=quiet
  export QUIET_ANDROID_KEYSTORE_PASSWORD="$(security find-generic-password -s quiet-android-keystore-password -w)"
fi
if [[ $1 == --play ]]; then
  native=target/aarch64-linux-android/dist
  # Gradle extracts the Play symbol table before stripping the installed library.
  jni=packaging/android/app/build/play-jni/arm64-v8a
  mkdir -p "$jni"
  cp "$native/libquiet_md.full.so" "$jni/libquiet_md.so"
  (cd packaging/android && ./gradlew -q --no-daemon -PgooglePlay=true :app:bundleRelease)
  outputs=packaging/android/app/build/outputs
  bundle=$outputs/bundle/release/app-release.aab
  tool=("$JAVA_HOME/bin/java" -jar "$BUNDLETOOL_JAR")
  "${tool[@]}" validate --bundle="$bundle" > /dev/null
  [[ $("${tool[@]}" dump manifest --bundle="$bundle" --xpath=/manifest/@package) == com.qynotes.qingyu ]] || exit 1
  "${tool[@]}" dump config --bundle="$bundle" | grep PAGE_ALIGNMENT_16K
  "$JAVA_HOME/bin/jarsigner" -verify "$bundle"
  "$JAVA_HOME/bin/keytool" -printcert -jarfile "$bundle" | grep SHA256:
  out=$PWD/dist/google-play-$version
  name=QingYu-$version-play.aab
  mkdir -p "$out"
  unzip -p "$bundle" BUNDLE-METADATA/com.android.tools.build.debugsymbols/arm64-v8a/libquiet_md.so.sym | "$READELF" -SW - | grep '\.symtab'
  unzip -p "$bundle" base/lib/arm64-v8a/libquiet_md.so | "$READELF" -lW - |
    awk '$1 == "LOAD" { count++; if ($NF != "0x4000") exit 1 } END { if (!count) exit 1 }'
  cp "$native/quiet_md.dwp" "$outputs/mapping/release/mapping.txt" "$out/"
  cp "$bundle" "$out/$name"
  (cd "$jni/.." && zip -q "$out/native-debug-symbols.zip" arm64-v8a/libquiet_md.so)
  (cd "$out" && shasum -a 256 "$name" mapping.txt native-debug-symbols.zip quiet_md.dwp > SHA256SUMS)
  ls -l "$out/$name"
  exit 0
fi
(cd packaging/android && ./gradlew -q --no-daemon assembleRelease)

bt=$(ls -d $ANDROID_HOME/build-tools/* | sort -V | tail -1)
apk=packaging/android/app/build/outputs/apk/release/app-release.apk
$bt/zipalign -c -P 16 -v 4 $apk > /dev/null
certs=$("$bt/apksigner" verify --print-certs "$apk")
printf '%s\n' "$certs" | grep -E 'certificate (DN|SHA-256)'
out=dist/android-$version
mkdir -p $out
name=QingYu-$version-android-${abis[1]/arm64-v8a/arm64}.apk
(( ${#abis} > 1 )) && name=QingYu-$version-android.apk
cp $apk $out/$name
(cd $out && shasum -a 256 $name > $name.sha256)
ls -l $out/$name
