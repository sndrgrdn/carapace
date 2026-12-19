"""Isolated bundling regressions: no cargo builds, signing keys, network, or installed app.

Every external command scripts/bundle.sh runs (cargo, rustup, plutil, xcrun, codesign, security) is a mock that
logs its arguments, so these run the real script in a temporary directory.
"""
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
TARGET = "aarch64-apple-darwin"
MOCK = r'''#!/usr/bin/env python3
import json, os, pathlib, sys
name = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]
with open("commands.jsonl", "a") as log:
    log.write(json.dumps([name, *args]) + "\n")
if name == "cargo":
    assert args[0] == "build", args
    if "--target" in args:
        path = pathlib.Path("target", args[args.index("--target") + 1], "release")
    else:
        path = pathlib.Path("target", "release" if "--release" in args else "debug")
    path.mkdir(parents=True, exist_ok=True)
    (path / "gary-wm").write_text("arm64")
    (path / "gary-wm-daemon").write_text("arm64-daemon")
elif name == "rustup":
    assert args[:2] == ["target", "add"], args
elif name == "plutil":
    import plistlib
    path = pathlib.Path(args[-1])
    info = plistlib.loads(path.read_bytes())
    if args[0] == "-extract":
        assert args[2:5] == ["raw", "-o", "-"], args
        print(info[args[1]])
    else:
        assert args[0] == "-replace", args
        info[args[1]] = args[3]
        path.write_bytes(plistlib.dumps(info))
elif name == "xcrun":
    assert args[0] == "actool", args
    out = pathlib.Path(args[args.index("--compile") + 1])
    for filename in ["Assets.car", "GaryWM.icns"]:
        (out / filename).touch()
elif name == "security":
    ident = os.environ.get("MOCK_DEV_ID", "")
    if ident:
        print(f'  1) 0123456789ABCDEF "{ident}"')
elif name != "codesign":
    sys.exit("Unexpected command: " + name)
'''


class BundleTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="gary-wm-bundle-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        shutil.copytree(ROOT / "scripts", self.root / "scripts", ignore=shutil.ignore_patterns("__pycache__"))
        (self.root / "Resources/GaryWM.icon").mkdir(parents=True)
        (self.root / "Resources/Info.plist").write_bytes(plistlib.dumps({
            "CFBundleIdentifier": "com.sndrgrdn.gary-wm",
            "CFBundleShortVersionString": "0.1", "CFBundleVersion": "1",
            "LSMinimumSystemVersion": "27.0",
        }))
        mock_bin = self.root / "mock-bin"
        mock_bin.mkdir()
        for name in ["cargo", "rustup", "plutil", "xcrun", "codesign", "security"]:
            path = mock_bin / name
            path.write_text(MOCK)
            path.chmod(0o755)
        self.env = {**os.environ, "PATH": f"{mock_bin}:{os.environ['PATH']}", "VERSION": "0.24"}
        self.env.pop("IDENTITY", None)
        self.env.pop("MOCK_DEV_ID", None)
        self.env.pop("MACOSX_DEPLOYMENT_TARGET", None)

    def run_script(self, *args, env_extra=None):
        env = {**self.env, **(env_extra or {})}
        return subprocess.run(["bash", "scripts/bundle.sh", *args], cwd=self.root,
                              env=env, text=True, capture_output=True)

    def commands(self):
        return [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]

    def test_release_builds_for_apple_silicon_only(self):
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        builds = [cmd for cmd in self.commands() if cmd[0] == "cargo"]
        self.assertEqual(builds, [
            [
                "cargo", "build", "--locked", "--release",
                "-p", "gary-wm-cli", "--bin", "gary-wm",
                "-p", "gary-wm", "--bin", "gary-wm-daemon",
                "--target", TARGET,
            ],
        ])
        self.assertIn(["rustup", "target", "add", TARGET], self.commands())
        app = self.root / "build/GaryWM.app/Contents"
        self.assertEqual((app / "MacOS/gary-wm").read_text(), "arm64")
        self.assertEqual((app / "MacOS/gary-wm-daemon").read_text(), "arm64-daemon")
        info = plistlib.loads((app / "Info.plist").read_bytes())
        self.assertEqual(info["CFBundleShortVersionString"], "0.24")
        self.assertEqual(info["CFBundleIconName"], "GaryWM")

    def test_debug_stays_native(self):
        result = self.run_script("--debug")
        self.assertEqual(result.returncode, 0, result.stderr)
        builds = [cmd for cmd in self.commands() if cmd[0] == "cargo"]
        self.assertTrue(builds)
        self.assertTrue(all("--target" not in cmd and "--release" not in cmd for cmd in builds))

    def test_the_minimum_macos_comes_from_the_plist(self):
        result = self.run_script("--debug")
        self.assertEqual(result.returncode, 0, result.stderr)
        actool = next(cmd for cmd in self.commands() if cmd[:2] == ["xcrun", "actool"])
        self.assertEqual(actool[actool.index("--minimum-deployment-target") + 1], "27.0")

    def test_the_app_is_signed_with_gary_policy(self):
        result = self.run_script(env_extra={"MOCK_DEV_ID": "Developer ID Application: Example (TEAM)"})
        self.assertEqual(result.returncode, 0, result.stderr)
        signs = [cmd for cmd in self.commands() if cmd[0] == "codesign"]
        self.assertEqual(signs, [
            [
                "codesign", "--force", "--options", "runtime", "--timestamp=none",
                "--sign", "Developer ID Application: Example (TEAM)",
                "--identifier", "com.sndrgrdn.gary-wm.cli",
                "build/GaryWM.app/Contents/MacOS/gary-wm",
            ],
            [
                "codesign", "--force", "--options", "runtime", "--timestamp=none",
                "--sign", "Developer ID Application: Example (TEAM)",
                "build/GaryWM.app",
            ],
        ])
        self.assertFalse((self.root / "build/GaryWM.app/Contents/Frameworks").exists())

    def test_unset_identity_falls_back_to_local_cert(self):
        result = self.run_script("--debug")
        self.assertEqual(result.returncode, 0, result.stderr)
        signs = [cmd for cmd in self.commands() if cmd[0] == "codesign"]
        self.assertTrue(signs)
        self.assertTrue(all(cmd[cmd.index("--sign") + 1] == "Sander Local Signing" for cmd in signs))


RELEASE_MOCK = r'''#!/usr/bin/env python3
import json, os, pathlib, plistlib, shutil, sys
name = pathlib.Path(sys.argv[0]).name
args = sys.argv[1:]
with open("commands.jsonl", "a") as log:
    log.write(json.dumps([name, *args]) + "\n")
if name == "cargo":
    path = pathlib.Path("target", args[args.index("--target") + 1], "release")
    path.mkdir(parents=True, exist_ok=True)
    cli = path / "gary-wm"
    cli.write_text("#!/bin/sh\nprintf 'gary-wm %s (%s)\\n' \"$MOCK_VER\" \"$MOCK_BUILD\"\n")
    cli.chmod(0o755)
    (path / "gary-wm-daemon").write_text("arm64-daemon")
elif name == "rustup":
    pass
elif name == "git":
    if args[:2] == ["rev-list", "--count"]:
        print(os.environ.get("MOCK_BUILD", "42"))
elif name == "plutil":
    path = pathlib.Path(args[-1])
    raw = path.read_bytes()
    if args[0] == "-extract":
        data = json.loads(raw) if path.suffix == ".json" else plistlib.loads(raw)
        print(data[args[1]])
    elif args[0] == "-replace":
        info = plistlib.loads(raw)
        info[args[1]] = args[3]
        path.write_bytes(plistlib.dumps(info))
elif name == "xcrun":
    if args[0] == "actool":
        out = pathlib.Path(args[args.index("--compile") + 1])
        for filename in ["Assets.car", "GaryWM.icns"]:
            (out / filename).touch()
    elif args[:2] == ["notarytool", "submit"]:
        status = os.environ.get("MOCK_NOTARY_STATUS", "Accepted")
        print(json.dumps({"id": "sub-123", "status": status}))
    elif args[:2] == ["notarytool", "log"]:
        print('{"issues": [{"message": "mock rejection"}]}')
    elif args[:2] == ["stapler", "staple"]:
        pass
elif name == "security":
    ident = os.environ.get("MOCK_DEV_ID", "")
    if ident:
        print(f'  1) 0123456789ABCDEF "{ident}"')
elif name == "ditto":
    if args[:2] == ["-c", "-k"]:
        src, dst = pathlib.Path(args[-2]), pathlib.Path(args[-1])
        shutil.make_archive(str(dst.with_suffix("")), "zip", root_dir=src.parent, base_dir=src.name)
    elif args[:2] == ["-x", "-k"]:
        src, dst = pathlib.Path(args[-2]), pathlib.Path(args[-1])
        dst.mkdir(parents=True, exist_ok=True)
        shutil.unpack_archive(str(src), str(dst), "zip")
        cli = dst / "GaryWM.app/Contents/MacOS/gary-wm"
        if cli.exists():
            cli.chmod(0o755)
elif name == "spctl":
    print(f"{args[-1]}: accepted\nsource=Notarized Developer ID")
elif name != "codesign":
    sys.exit("Unexpected command: " + name)
'''


class PackageReleaseTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="gary-wm-release-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        shutil.copytree(ROOT / "scripts", self.root / "scripts", ignore=shutil.ignore_patterns("__pycache__"))
        (self.root / "Resources/GaryWM.icon").mkdir(parents=True)
        (self.root / "Resources/Info.plist").write_bytes(plistlib.dumps({
            "CFBundleIdentifier": "com.sndrgrdn.gary-wm",
            "CFBundleShortVersionString": "0.1", "CFBundleVersion": "1",
            "LSMinimumSystemVersion": "27.0",
        }))
        mock_bin = self.root / "mock-bin"
        mock_bin.mkdir()
        for name in ["cargo", "rustup", "plutil", "xcrun", "codesign", "security", "ditto", "spctl", "git"]:
            path = mock_bin / name
            path.write_text(RELEASE_MOCK)
            path.chmod(0o755)
        self.env = {
            **os.environ,
            "PATH": f"{mock_bin}:{os.environ['PATH']}",
            "MOCK_DEV_ID": "Developer ID Application: Example Corp (TEAM123456)",
            "MOCK_VER": "0.5.0",
            "MOCK_BUILD": "42",
        }
        for key in ("DEVELOPER_ID_APPLICATION", "DEVELOPER_TEAM_ID", "NOTARYTOOL_PROFILE", "IDENTITY"):
            self.env.pop(key, None)

    def run_pkg(self, *args, env_extra=None):
        env = {**self.env, **(env_extra or {})}
        return subprocess.run(["bash", "scripts/package-release.sh", *args], cwd=self.root,
                              env=env, text=True, capture_output=True)

    def commands(self):
        return [json.loads(line) for line in (self.root / "commands.jsonl").read_text().splitlines()]

    def test_notarizes_staples_and_verifies_shipping_zip(self):
        result = self.run_pkg("v0.5.0")
        self.assertEqual(result.returncode, 0, result.stderr)
        cmds = self.commands()
        self.assertTrue(any(c[0] == "codesign" and "--timestamp" in c for c in cmds))
        self.assertTrue(any(c[:3] == ["xcrun", "notarytool", "submit"] and "GaryNotary" in c for c in cmds))
        self.assertTrue(any(c[:3] == ["xcrun", "stapler", "staple"] for c in cmds))
        verify_dr = [c for c in cmds if c[0] == "codesign" and any(a.startswith("-R=") for a in c)]
        self.assertEqual(len(verify_dr), 1)
        self.assertIn('subject.OU] = "TEAM123456"', verify_dr[0][4])
        self.assertIn('identifier "com.sndrgrdn.gary-wm"', verify_dr[0][4])
        cask = (self.root / "dist/gary-wm.rb").read_text()
        self.assertIn('version "0.5.0"', cask)
        self.assertNotIn("@VERSION@", cask)
        self.assertNotIn("@SHA256@", cask)
        self.assertTrue((self.root / "dist/GaryWM-0.5.0.zip").exists())
        self.assertTrue((self.root / "dist/GaryWM-0.5.0.zip.sha256").exists())

    def test_rejected_notarization_prints_log_and_fails(self):
        result = self.run_pkg("0.5.0", env_extra={"MOCK_NOTARY_STATUS": "Invalid"})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Apple did not accept submission sub-123", result.stderr)
        self.assertTrue(any(c[:3] == ["xcrun", "notarytool", "log"] for c in self.commands()))
        self.assertFalse((self.root / "dist/GaryWM-0.5.0.zip").exists())


if __name__ == "__main__":
    unittest.main()
