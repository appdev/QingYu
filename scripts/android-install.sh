#!/bin/zsh
# Build QingYu for Android, install it with ADB, and launch it.
set -e
cd "${0:A:h}/.."

usage='Usage: scripts/android-install.sh [release|debug]'
if (( $# > 1 )); then
  print -u2 -- "$usage"
  exit 2
fi
variant=${1:-release}
case $variant in
  release|debug) ;;
  -h|--help) print -- "$usage"; print 'Defaults to release. Set ANDROID_SERIAL to select a device.'; exit 0 ;;
  *) print -u2 -- "$usage"; exit 2 ;;
esac

source packaging/android/env.sh
adb="$ANDROID_HOME/platform-tools/adb"
serial=$("$adb" get-serialno)
if [[ $("$adb" -s "$serial" get-state) != device ]]; then
  print -u2 'Connect and authorize an Android device with USB debugging enabled.'
  exit 1
fi

if [[ $variant == release ]]; then
  packaging/android/apk.sh
else
  packaging/android/build-rust.sh
  (cd packaging/android && ./gradlew assembleDebug)
fi

apk="packaging/android/app/build/outputs/apk/$variant/app-$variant.apk"
"$adb" -s "$serial" install -r "$apk"
exec "$adb" -s "$serial" shell am start -n com.s1dashu.quietmd/.QuietActivity
