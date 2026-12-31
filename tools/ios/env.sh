# Sourced by the tools/ios scripts: the oldest iOS Tern runs on ($ios_target)
# and, on a Mac, the Xcode they run. TERN_IOS_DEPLOYMENT_TARGET overrides it
# (15.0 for the iOS 15 compatibility build).
ios_target=${TERN_IOS_DEPLOYMENT_TARGET:-15.0}
if [[ ! $ios_target =~ ^[0-9]{1,3}(\.[0-9]{1,3}){0,2}$ ]]; then
	echo "tools/ios/env.sh: TERN_IOS_DEPLOYMENT_TARGET must be a numeric version like 15.0, got '$ios_target'" >&2
	exit 2
fi

# The iOS SDKs, simctl,
# actool, symbols and altool come with Xcode, not the Command Line Tools
# xcode-select may point at; then $DEVELOPER_DIR, when set, names the Xcode,
# else the first in /Applications is taken.
if [[ -z ${DEVELOPER_DIR:-} ]] && ! xcrun --sdk iphoneos --show-sdk-path >/dev/null 2>&1; then
	for xcode in /Applications/Xcode.app /Applications/Xcode*.app; do
		if [[ -d $xcode/Contents/Developer ]]; then
			export DEVELOPER_DIR=$xcode/Contents/Developer
			break
		fi
	done
	unset xcode
fi
