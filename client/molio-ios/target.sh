# Shared by the V8, Molio and headless iOS builds.
case ${1:-device} in
    device) platform=device; target=aarch64-apple-ios; sdk=iphoneos ;;
    simulator) platform=simulator; target=aarch64-apple-ios-sim; sdk=iphonesimulator ;;
    *) echo 'Expected device or simulator' >&2; exit 2 ;;
esac
export IPHONEOS_DEPLOYMENT_TARGET=14.0
artifacts="$work/v8-$platform"
