"""Exercise the release gate without making network requests."""
import io
import json
import os
import unittest
from unittest.mock import patch

from scripts import verify_runtime_release as verifier


def reply(data):
    return io.BytesIO(json.dumps(data).encode())


def published(part):
    return {
        "browser_download_url": part["url"],
        "digest": "sha256:" + part["sha256"],
        "size": part["compressed_bytes"],
    }


class RuntimeReleaseTests(unittest.TestCase):
    def manifest(self, name):
        return json.loads((verifier.ASSETS / f"{name}-runtime.json").read_text())

    def test_all_images_check_every_part_anonymously(self):
        requests = []
        expected = {}
        for name in ("debian", "arch", "omarchy"):
            manifest = self.manifest(name)
            parts = manifest.get("parts", [manifest])
            expected.update({part["url"]: published(part) for part in parts})

        def send(request, timeout):
            if request.get_method() == "GET":
                self.assertTrue(request.full_url.startswith("https://api.github.com/"))
                return reply({"assets": list(expected.values())})
            self.assertEqual(request.get_method(), "HEAD")
            self.assertFalse(request.has_header("Authorization"))
            requests.append(request.full_url)
            response = io.BytesIO()
            response.status = 200
            response.headers = {"Content-Length": str(expected[request.full_url]["size"])}
            return response

        with patch.dict(os.environ, GITHUB_TOKEN="test"), patch("urllib.request.urlopen", send):
            verifier.verify()
        self.assertCountEqual(requests, expected.keys())

    def test_missing_arch_image_fails_release(self):
        with patch("urllib.request.urlopen", return_value=reply({"assets": []})):
            with self.assertRaisesRegex(RuntimeError, "Missing published runtime asset"):
                verifier.verify_image("Retrorerr/ArchPortal", self.manifest("arch"))

    def test_wrong_digest_fails_release(self):
        image = self.manifest("arch")
        asset = dict(published(image), digest="sha256:" + "0" * 64)
        with patch("urllib.request.urlopen", return_value=reply({"assets": [asset]})):
            with self.assertRaisesRegex(RuntimeError, "digest"):
                verifier.verify_image("Retrorerr/ArchPortal", image)

    def test_wrong_part_sequence_or_size_fails_before_download(self):
        image = self.manifest("omarchy")
        with patch("urllib.request.urlopen") as send:
            image["parts"][-1]["compressed_bytes"] += 1
            with self.assertRaisesRegex(RuntimeError, "sizes"):
                verifier.verify_image("Retrorerr/ArchPortal", image)
            image["parts"][-1]["compressed_bytes"] -= 1
            image["parts"][-1]["url"] = image["url"]
            with self.assertRaisesRegex(RuntimeError, "out of order"):
                verifier.verify_image("Retrorerr/ArchPortal", image)
            send.assert_not_called()
