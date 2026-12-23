#!/usr/bin/env bash
set -euo pipefail

app=${1:-target/ios/device/Tern.app}
ipa=${2:-target/ios/Tern.ipa}
if [[ ! -d $app || ! -f $app/Info.plist || ! -f $app/Tern ]]; then
	echo "package-ipa: expected an app bundle containing Info.plist and Tern: $app" >&2
	exit 1
fi
for tool in cp ditto unzip; do
	command -v "$tool" >/dev/null 2>&1 || { echo "package-ipa: $tool is required (run the packager on macOS)" >&2; exit 1; }
done
case $ipa in
	/*) ;;
	*) ipa="$PWD/$ipa" ;;
esac
mkdir -p "$(dirname "$ipa")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/Payload"
cp -Rp "$app" "$work/Payload/Tern.app"
rm -f "$ipa"
ditto -c -k --sequesterRsrc --keepParent "$work/Payload" "$ipa"
unzip -tq "$ipa"
unzip -q "$ipa" -d "$work/verify"
[[ -x "$work/verify/Payload/Tern.app/Tern" ]] || {
	echo "package-ipa: IPA lost the Tern executable bit" >&2
	exit 1
}
entries=$(unzip -Z1 "$ipa")
grep -Fxq 'Payload/Tern.app/Info.plist' <<<"$entries" || {
	echo "package-ipa: archive is missing Payload/Tern.app/Info.plist" >&2
	exit 1
}
grep -Fxq 'Payload/Tern.app/Tern' <<<"$entries" || {
	echo "package-ipa: archive is missing Payload/Tern.app/Tern" >&2
	exit 1
}
printf 'Created and verified %s\n' "$ipa"
