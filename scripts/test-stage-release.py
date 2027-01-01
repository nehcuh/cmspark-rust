"""Check collection, offline release assembly and draft integrity with inert fixtures."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
import zipfile


SCRIPTS = Path(__file__).resolve().parent
VERSION = subprocess.check_output(
    ["bash", SCRIPTS / "version.sh"], text=True, timeout=10
).strip()
TAG = f"v{VERSION}"
SETUP = f"CMspark-Native-{TAG}-windows-x64-Setup.exe"
WINDOWS_BYTES = b"inert windows executable\x00\xff\r\n"
WORKER_BYTES = b"// inert Chrome worker\n"
WORKER_ENTRY = f"static/background/index.{hashlib.sha256(WORKER_BYTES).hexdigest()[:16]}.js"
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


def receipt(path):
    return f"{digest(path)}  {path.name}\n".encode()


def seal(path):
    path.with_suffix(path.suffix + ".sha256").write_bytes(receipt(path))


def package(path, platform, *, target=None, extra=()):
    label = f"CMspark Native {VERSION}\n{target or TARGETS[platform]}\n"
    with zipfile.ZipFile(path, "w") as archive:
        for name in ENTRIES[platform] + extra:
            data = "" if name.endswith("/") else "inert"
            if name == "CMsparkNative.exe":
                data = WINDOWS_BYTES
            archive.writestr(name, label if name == "README.txt" else data)
    seal(path)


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
        self.installer = self.sources["Windows"].with_name(SETUP)
        self.installer.write_bytes(WINDOWS_BYTES)
        seal(self.installer)
        self.sources["Setup"] = self.installer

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

    def test_three_archives_and_setup_preserve_bytes_and_existing_output(self):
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

    def test_missing_setup(self):
        self.installer.unlink()
        self.stage(reject="expected exactly")

    def test_missing_setup_receipt(self):
        self.installer.with_suffix(".exe.sha256").unlink()
        self.stage(reject="expected exactly")

    def test_setup_receipt_cannot_name_the_portable_binary(self):
        path = self.installer.with_suffix(".exe.sha256")
        path.write_bytes(path.read_bytes().replace(SETUP.encode(), b"CMsparkNative.exe"))
        self.stage(reject="digest mismatch")

    def test_setup_from_another_build_even_with_a_fresh_receipt(self):
        self.installer.write_bytes(WINDOWS_BYTES + b"other")
        seal(self.installer)
        self.stage(reject="installer differs")

    def test_wrong_setup_name(self):
        self.installer.rename(self.installer.with_name("CMsparkNative.exe"))
        self.stage(reject="expected exactly")

    def test_linked_setup(self):
        actual = self.installer.rename(self.root / "outside.exe")
        self.installer.symlink_to(actual)
        self.stage(reject="expected exactly")

    def test_setup_is_not_added_inside_the_portable_archive(self):
        package(self.sources["Windows"], "Windows", extra=(SETUP,))
        self.stage(reject="wrong platform or contents")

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

    def release_inputs(self, *, worker=WORKER_BYTES, entry=WORKER_ENTRY, version=f"{VERSION}.1"):
        self.stage()
        desktops = self.root / "desktops"
        extension = self.root / "extension"
        desktops.mkdir()
        extension.mkdir()
        for source in self.sources.values():
            shutil.copyfile(self.out / source.name, desktops / source.name)
        self.seal_desktops(desktops)

        # The Chrome build publishes a git archive with a pinned PAX comment.
        # Exercise the real offline release checks without fetching its contents.
        rev = (SCRIPTS.parent / "chrome-extension/scripts/aac-ffmpeg-revision.txt").read_text().strip()
        source = extension / f"ffmpeg-{rev}.tar.gz"
        with tarfile.open(source, "w:gz", format=tarfile.PAX_FORMAT, pax_headers={"comment": rev}):
            pass
        self.write_extension(source, version, worker=worker, entry=entry)
        return desktops, extension

    @staticmethod
    def write_extension(source, version, *, version_name=VERSION, worker=WORKER_BYTES, entry=WORKER_ENTRY):
        client = source.with_name(f"CMspark-Chrome-Extension-{TAG}.zip")
        manifest = {
            "version": version, "manifest_version": 3, "name": "CMspark Browser Agent",
            "background": {"service_worker": entry},
        }
        if version_name is not None:
            manifest["version_name"] = version_name
        with zipfile.ZipFile(client, "w") as archive:
            archive.writestr("manifest.json", json.dumps(manifest))
            if worker is not None:
                archive.writestr(entry, worker)
            archive.writestr("licenses/aac-encoder/SOURCE.txt",
                             f"https://github.com/nehcuh/cmspark-rust/releases/download/{TAG}/{source.name}\n")
        seal(client)

    @staticmethod
    def seal_desktops(desktops):
        files = sorted(desktops.glob("*.zip")) + sorted(desktops.glob("*.exe"))
        (desktops / "SHA256SUMS").write_bytes(b"".join(map(receipt, files)))

    def prepare(self, *, reject=False):
        result = subprocess.run(
            ["bash", SCRIPTS / "prepare-release.sh", TAG, self.root],
            cwd=self.root, text=True, capture_output=True, timeout=10,
        )
        release = self.root / "release"
        if reject:
            self.assertNotEqual(result.returncode, 0)
            if isinstance(reject, str):
                self.assertIn(f"Release rejected: {reject}", result.stderr)
            self.assertFalse(release.exists())
        else:
            self.assertEqual(result.returncode, 0, result.stderr)
        return release

    def test_release_contains_exactly_eight_assets_with_checked_digests(self):
        desktops, extension = self.release_inputs()
        release = self.prepare()
        self.assertEqual(len(list(release.iterdir())), 8)
        originals = [p for folder in (desktops, extension) for p in folder.iterdir() if p.name != "SHA256SUMS"]
        for source in originals:
            self.assertEqual(digest(release / source.name), digest(source))
        expected = b"".join(receipt(p) for p in sorted(originals, key=lambda p: p.name))
        self.assertEqual((release / "SHA256SUMS").read_bytes(), expected)

    def test_release_accepts_highest_chrome_build(self):
        self.release_inputs(version=f"{VERSION}.65535")
        self.prepare()

    def test_release_rejects_invalid_chrome_build_or_display_version(self):
        _, extension = self.release_inputs()
        (source,) = extension.glob("ffmpeg-*.tar.gz")
        other = "0.0.0" if VERSION != "0.0.0" else "0.0.1"
        versions = [None, 1, VERSION, f"{other}.1", f"{VERSION}.1.2"]
        versions += [f"{VERSION}.{part}" for part in ("", "0", "01", "65536", "-1", "+1", "1a", "1 ", "1\n")]
        cases = [(version, VERSION) for version in versions]
        cases += [(f"{VERSION}.1", name) for name in (None, VERSION + ".1")]
        for version, name in cases:
            with self.subTest(version=version, version_name=name):
                self.write_extension(source, version, version_name=name)
                self.prepare(reject="invalid Chrome worker entry or manifest")

    def test_release_rejects_unversioned_worker_entry(self):
        self.release_inputs(entry="static/background/index.js")
        self.prepare(reject="invalid Chrome worker entry")

    def test_release_rejects_missing_worker_file(self):
        self.release_inputs(worker=None)
        self.prepare(reject="missing or duplicate Chrome worker")

    def test_release_rejects_empty_worker_even_with_matching_hash(self):
        empty = hashlib.sha256(b"").hexdigest()[:16]
        self.release_inputs(worker=b"", entry=f"static/background/index.{empty}.js")
        self.prepare(reject="empty Chrome worker")

    def test_release_rejects_stale_worker_even_with_a_fresh_zip_receipt(self):
        self.release_inputs(worker=WORKER_BYTES + b"// changed\n")
        self.prepare(reject="Chrome worker hash mismatch")

    def test_release_rejects_a_zip_only_desktop_manifest(self):
        desktops, _ = self.release_inputs()
        (desktops / "SHA256SUMS").write_bytes(b"".join(map(receipt, sorted(desktops.glob("*.zip")))))
        self.prepare(reject=True)

    def test_release_rechecks_setup_against_zip_after_artifact_download(self):
        desktops, _ = self.release_inputs()
        (desktops / SETUP).write_bytes(WINDOWS_BYTES + b"other")
        self.seal_desktops(desktops)
        self.prepare(reject=True)

    def test_release_rejects_a_second_installer(self):
        desktops, _ = self.release_inputs()
        (desktops / "other.exe").write_bytes(WINDOWS_BYTES)
        self.seal_desktops(desktops)
        self.prepare(reject=True)

    def test_only_a_complete_matching_uploaded_draft_returns_a_publishable_id(self):
        self.release_inputs()
        files = sorted(self.prepare().iterdir())
        assets = [
            {"name": p.name, "state": "uploaded", "size": p.stat().st_size, "digest": f"sha256:{digest(p)}"}
            for p in files
        ]
        draft = {"tag_name": TAG, "draft": True, "prerelease": False, "id": 42, "assets": assets}

        def verify(record):
            (self.root / "draft.json").write_text(json.dumps(record))
            return subprocess.run(
                ["bash", SCRIPTS / "verify-release-draft.sh", TAG, self.root],
                cwd=self.root, text=True, capture_output=True, timeout=10,
            )

        checked = verify(draft)
        self.assertEqual(checked.returncode, 0, checked.stderr)
        self.assertEqual(checked.stdout, "42\n")
        setup = next(item for item in assets if item["name"] == SETUP)
        rest = [item for item in assets if item is not setup]
        invalid = [
            {"draft": False}, {"prerelease": True}, {"tag_name": TAG + "-other"},
            {"assets": rest}, {"assets": assets + [setup]}, {"assets": rest + [rest[0]]},
        ]
        for change in [
            {"state": "pending"}, {"size": 0}, {"digest": None}, {"digest": setup["digest"][7:]},
            {"digest": "sha256:" + "0" * 64}, {"name": "other.exe"},
        ]:
            invalid.append({"assets": rest + [setup | change]})
        for index, override in enumerate(invalid):
            with self.subTest(invalid=index):
                refused = verify(draft | override)
                self.assertNotEqual(refused.returncode, 0)
                self.assertEqual(refused.stdout, "")


if __name__ == "__main__":
    unittest.main(verbosity=2)
