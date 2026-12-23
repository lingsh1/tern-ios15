#!/usr/bin/env python3
"""Create a separate TrollStore IPA with App Group pseudo-signatures.

The unsigned IPA is left untouched. Each bundle executable (the app and its
PlugIns) is given the entitlements its TrollStore install needs with the
TrollStore ldid, then the IPA is rebuilt with executable permissions preserved.
This is TrollStore pseudo-signing, not Apple developer signing.
"""
import argparse
import hashlib
import os
from pathlib import Path, PurePosixPath
import plistlib
import shutil
import stat
import subprocess
import tempfile
import zipfile

APP_GROUP = "group.so.stencil.tern"
APP_BUNDLE = "so.stencil.tern"
NOTIFY_BUNDLE = "so.stencil.tern.TernNotify"
SHARE_BUNDLE = "so.stencil.tern.TernShare"


def bundle_info(bundle, expected_identifier=None):
    with (bundle / "Info.plist").open("rb") as stream:
        info = plistlib.load(stream)
    identifier = info.get("CFBundleIdentifier")
    name = info.get("CFBundleExecutable")
    if not isinstance(identifier, str) or not identifier:
        raise ValueError(f"Invalid CFBundleIdentifier in {bundle}")
    if expected_identifier is not None and identifier != expected_identifier:
        raise ValueError(
            f"Unexpected bundle identifier {identifier!r} in {bundle}; expected {expected_identifier!r}"
        )
    if not isinstance(name, str) or not name or Path(name).name != name:
        raise ValueError(f"Invalid CFBundleExecutable in {bundle}")
    executable = bundle / name
    if not executable.is_file():
        raise ValueError(f"Missing bundle executable: {executable}")
    return info, identifier, executable


def extract_ipa(source, root):
    with zipfile.ZipFile(source) as archive:
        if archive.testzip() is not None:
            raise ValueError("Unsigned IPA has a corrupt ZIP member")
        for item in archive.infolist():
            relative = PurePosixPath(item.filename)
            mode = item.external_attr >> 16
            if relative.is_absolute() or ".." in relative.parts or "\\" in item.filename:
                raise ValueError(f"Unsafe IPA member path: {item.filename}")
            if stat.S_ISLNK(mode):
                raise ValueError(f"Unexpected symlink in unsigned IPA: {item.filename}")
            target = root.joinpath(*relative.parts)
            if item.is_dir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            if mode and not stat.S_ISREG(mode):
                raise ValueError(f"Unexpected file type in unsigned IPA: {item.filename}")
            target.parent.mkdir(parents=True, exist_ok=True)
            with archive.open(item) as incoming, target.open("wb") as outgoing:
                shutil.copyfileobj(incoming, outgoing)
            os.chmod(target, stat.S_IMODE(mode) if mode else 0o644)


def entitlements_for(identifier):
    entitlements = {
        "com.apple.security.application-groups": [APP_GROUP],
    }
    if identifier in (APP_BUNDLE, NOTIFY_BUNDLE):
        # The push keys live in a keychain item whose access group is the app
        # group (lib/platform/src/ios/push.rs, KeyStore.swift). Keep the
        # bundle's own access group too for the rest of the app's keychain.
        entitlements["keychain-access-groups"] = [identifier, APP_GROUP]
    if identifier == APP_BUNDLE:
        # There is no embedded provisioning profile, so push.rs treats this
        # device as production (see its SANDBOX calculation).
        entitlements["aps-environment"] = "production"
    return entitlements


def sign_bundles(app, root, ldid):
    plugins = app / "PlugIns"
    expected = {
        "TernNotify.appex": NOTIFY_BUNDLE,
        "TernShare.appex": SHARE_BUNDLE,
    }
    for name in expected:
        if not (plugins / name).is_dir():
            raise ValueError(f"Required extension is missing from the IPA: {name}")

    info, identifier, executable = bundle_info(app, APP_BUNDLE)
    if info.get("StencilAppGroup") != APP_GROUP:
        raise ValueError("The app Info.plist does not name the Tern App Group")

    bundles = [(app, identifier, executable)]
    for appex in sorted(plugins.glob("*.appex")):
        expected_id = expected.get(appex.name)
        info, identifier, executable = bundle_info(appex, expected_id)
        if appex.name == "TernShare.appex" and info.get("StencilAppGroup") != APP_GROUP:
            raise ValueError("TernShare Info.plist does not name the Tern App Group")
        bundles.append((appex, identifier, executable))

    signed = []
    for bundle, identifier, executable in bundles:
        entitlements = root / f"trollstore-{identifier}.plist"
        with entitlements.open("wb") as stream:
            plistlib.dump(entitlements_for(identifier), stream)
        try:
            subprocess.run([ldid, f"-S{entitlements}", str(executable)], check=True)
        finally:
            entitlements.unlink(missing_ok=True)
        os.chmod(executable, stat.S_IMODE(executable.stat().st_mode) | 0o111)

        result = subprocess.run([ldid, "-e", str(executable)], check=True, capture_output=True)
        decoded = plistlib.loads(result.stdout)
        groups = decoded.get("com.apple.security.application-groups")
        if not isinstance(groups, list) or APP_GROUP not in groups:
            raise ValueError(f"ldid output lacks {APP_GROUP}: {executable}")
        if identifier in (APP_BUNDLE, NOTIFY_BUNDLE):
            keychain = decoded.get("keychain-access-groups")
            if not isinstance(keychain, list) or APP_GROUP not in keychain:
                raise ValueError(f"ldid output lacks {APP_GROUP} keychain group: {executable}")
        if identifier == APP_BUNDLE and decoded.get("aps-environment") != "production":
            raise ValueError(f"ldid output lacks the push environment: {executable}")
        signed.append(executable)
    return signed


def archive_ipa(root, output, executables):
    executables = set(executables)
    descriptor, temporary_name = tempfile.mkstemp(prefix=".tern-trollstore-", dir=output.parent)
    os.close(descriptor)
    temporary = Path(temporary_name)
    try:
        expected = {}
        with zipfile.ZipFile(temporary, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as archive:
            for path in sorted(root.rglob("*")):
                if not path.is_file():
                    continue
                name = path.relative_to(root).as_posix()
                mode = 0o755 if path in executables else stat.S_IMODE(path.stat().st_mode)
                info = zipfile.ZipInfo(name)
                info.create_system = 3
                info.compress_type = zipfile.ZIP_DEFLATED
                info.external_attr = (stat.S_IFREG | mode) << 16
                digest = hashlib.sha256()
                with path.open("rb") as source, archive.open(info, "w") as destination:
                    for block in iter(lambda: source.read(1024 * 1024), b""):
                        digest.update(block)
                        destination.write(block)
                expected[name] = (digest.digest(), mode)
        with zipfile.ZipFile(temporary) as archive:
            if archive.testzip() is not None or set(archive.namelist()) != set(expected):
                raise ValueError("TrollStore IPA failed ZIP integrity validation")
            for name, (expected_digest, mode) in expected.items():
                info = archive.getinfo(name)
                checksum = hashlib.sha256()
                with archive.open(name) as stream:
                    for block in iter(lambda: stream.read(1024 * 1024), b""):
                        checksum.update(block)
                if stat.S_IMODE(info.external_attr >> 16) != mode or checksum.digest() != expected_digest:
                    raise ValueError(f"IPA member or permissions changed during packaging: {name}")
        os.link(temporary, output)
    finally:
        temporary.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("unsigned_ipa", type=Path)
    parser.add_argument("trollstore_ipa", type=Path)
    parser.add_argument("--ldid", default="ldid", help="Path to the TrollStore ldid executable")
    args = parser.parse_args()
    source = args.unsigned_ipa.resolve()
    output = args.trollstore_ipa.absolute()
    if source == output or not source.is_file() or source.suffix.lower() != ".ipa":
        parser.error("Input must be an existing IPA distinct from the output")
    if output.suffix.lower() != ".ipa" or output.exists() or output.is_symlink():
        parser.error("Output must be a new IPA path; the unsigned original is never overwritten")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="tern-trollstore-stage-") as temporary:
        root = Path(temporary)
        extract_ipa(source, root)
        payload = root / "Payload"
        apps = sorted(payload.glob("*.app"))
        if len(apps) != 1:
            parser.error(f"Expected one top-level Payload app, found {len(apps)}")
        signed = sign_bundles(apps[0], root, args.ldid)
        archive_ipa(root, output, signed)


if __name__ == "__main__":
    main()
