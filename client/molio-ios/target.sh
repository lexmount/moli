# Shared by the Molio and headless iOS builds.
case ${1:-device} in
    device) platform=device; target=aarch64-apple-ios; sdk=iphoneos ;;
    simulator) platform=simulator; target=aarch64-apple-ios-sim; sdk=iphonesimulator ;;
    *) echo 'Expected device or simulator' >&2; exit 2 ;;
esac
# Both SDK builds need the V8 archive even if the shell skips it for cargo check.
unset RUSTY_V8_SKIP_DOWNLOAD
export IPHONEOS_DEPLOYMENT_TARGET=14.0
