"""Exercise the release collector offline using inert ZIPs and disposable outputs."""

import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
import zipfile


SCRIPTS = Path(__file__).resolve().parent
VERSION = subprocess.check_output(
    ["bash", SCRIPTS / "version.sh"], text=True, timeout=10
).strip()
TAG = f"v{VERSION}"
TARGETS = {"macOS": "arm64", "Linux": "linux-x64", "Windows": "windows-x64"}
APP = "CMspark Native.app/"
ENTRIES = {
    "macOS": (
        APP,
        APP + "Contents/",
        APP + "Contents/Info.plist",
        APP + "Contents/MacOS/",
        APP + "Contents/MacOS/CMsparkNative",
        APP + "Contents/Resources/",
        APP + "Contents/Resources/CMspark.icns",
        APP + "Contents/Resources/whisper-licenses.txt",
        APP + "Contents/_CodeSignature/",
        APP + "Contents/_CodeSignature/CodeResources",
    ),
    "Linux": ("cmspark-native", "README.txt", "audio-licenses.txt"),
    "Windows": ("CMsparkNative.exe", "README.txt", "audio-licenses.txt"),
}


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def package(path, platform, *, target=None, extra=()):
    label = f"CMspark Native {VERSION}\n{target or TARGETS[platform]}\n"
    with zipfile.ZipFile(path, "w") as archive:
        for name in ENTRIES[platform] + extra:
            data = "" if name.endswith("/") else "inert"
            archive.writestr(name, label if name == "README.txt" else data)
    path.with_suffix(".zip.sha256").write_bytes(f"{digest(path)}  {path.name}\n".encode())


class StageRelease(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="native staging ")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.out = self.root / "dist-release"
        self.out.mkdir()
        self.previous = self.out / f"cmspark-{TAG}-linux-x64.zip"
        self.previous.write_bytes(b"old edition")
        self.sources = {}
        for platform, target in TARGETS.items():
            folder = self.root / "artifacts" / f"native-{platform}" / "Native-fixture.abc123"
            folder.mkdir(parents=True)
            path = folder / f"CMspark-Native-{TAG}-{target}.zip"
            package(path, platform)
            self.sources[platform] = path

    def stage(self, *, tag=TAG, reject=None):
        result = subprocess.run(
            ["bash", SCRIPTS / "stage-native-release.sh", tag],
            cwd=self.root, text=True, capture_output=True, timeout=10,
        )
        self.assertEqual(self.previous.read_bytes(), b"old edition")
        if reject is not None:
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn(f"Native release rejected: {reject}", result.stderr)
            self.assertEqual(list(self.out.iterdir()), [self.previous])
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        expected = {self.previous.name}
        for source in self.sources.values():
            expected.add(source.name)
            staged = self.out / source.name
            self.assertFalse(staged.is_symlink())
            self.assertEqual(digest(staged), digest(source))
        self.assertEqual({path.name for path in self.out.iterdir()}, expected)

    def test_three_packages_preserve_bytes_and_existing_output(self):
        # A local packaging run can supply its actual signed macOS bundle.
        if source := os.environ.get("CMSPARK_TEST_RELEASE_APPLE_ZIP"):
            apple = self.sources["macOS"]
            shutil.copyfile(source, apple)
            shutil.copyfile(source + ".sha256", apple.with_suffix(".zip.sha256"))
        self.stage()

    def test_wrong_tag(self):
        self.stage(tag="v0.0.0" if TAG != "v0.0.0" else "v0.0.1", reject="expected exactly")

    def test_missing_windows_package(self):
        self.sources["Windows"].unlink()
        self.stage(reject="expected exactly")

    def test_modified_bytes_do_not_match_checksum(self):
        self.sources["Linux"].write_bytes(b"edited")
        self.stage(reject="digest mismatch")

    def test_linked_package(self):
        # Keep the bytes and digest valid to isolate the link check.
        windows = self.sources["Windows"]
        target = windows.rename(self.root / "original.zip")
        windows.symlink_to(target)
        self.stage(reject="expected exactly")

    def test_extra_archive(self):
        self.sources["Linux"].with_name("stale.zip").write_bytes(b"old")
        self.stage(reject="expected exactly")

    def test_swapped_platform_with_matching_checksum(self):
        package(self.sources["Windows"], "Linux")
        self.stage(reject="wrong platform or contents")

    def test_wrong_linux_architecture_with_matching_checksum(self):
        package(self.sources["Linux"], "Linux", target="linux-arm64")
        self.stage(reject="wrong build")

    def test_extra_mac_executable_with_matching_checksum(self):
        package(self.sources["macOS"], "macOS", extra=(APP + "Contents/MacOS/Other",))
        self.stage(reject="wrong platform or contents")


if __name__ == "__main__":
    unittest.main(verbosity=2)
