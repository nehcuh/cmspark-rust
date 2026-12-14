"""Run in the pinned Dexter environment. No weights or real input needed."""
import base64
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from PIL import Image
import numpy as np
import predict


class Contract(unittest.TestCase):
    @staticmethod
    def request(**updates):
        buf = io.BytesIO()
        Image.new("RGB", (1024, 768), "white").save(buf, "PNG")
        data = dict(width=1024, height=768, cursor_x=100, cursor_y=100,
                    image_png_base64=base64.b64encode(buf.getvalue()).decode(),
                    instruction="Click the Save button.")
        return (json.dumps(data | updates) + "\n").encode()

    def test_strict_frame_and_dimensions(self):
        image, prompt, cursor = predict.parse(self.request())
        self.assertEqual((image.size, prompt, cursor), ((1024, 768), "Click the Save button.", (100, 100)))
        for bad in [dict(width=1280, height=800), dict(width=999), dict(cursor_x=-1),
                    dict(cursor_y=768), dict(image_png_base64="not PNG"), dict(cursor_y=False),
                    dict(instruction="x\ny"), dict(instruction=""), dict(instruction="x"*513),
                    dict(path="/tmp/untrusted"), dict(width=1024.0)]:
            with self.assertRaises(ValueError):
                predict.parse(self.request(**bad))
        for raw in (self.request()[:-1], self.request() + b'\n', b'{"width":42,"width":43}\n', b'a'*(predict.LINE_LIMIT + 1)):
            with self.assertRaises(ValueError):
                predict.parse(raw)

    def test_preview_abstains_instead_of_treating_motion_as_click(self):
        image, task, cursor = predict.parse(self.request())
        runner = Mock(checkpoint=SimpleNamespace(control_hz=30))
        with self.assertRaisesRegex(ValueError, "no visible content"):
            predict.preview_intent(runner, image, task, cursor)
        runner.run.assert_not_called()
        image.putpixel((1, 1), (0, 0, 0))
        runner.run.return_value = SimpleNamespace(actions=np.array([[0.3, 0.4, 0, 0, 0]] * 4),
                                                  task_status=(1.0, 0.0, 0.0))
        with patch.object(predict, "start"):
            with self.assertRaisesRegex(ValueError, "no interaction proposed"):
                predict.preview_intent(runner, image, task, cursor)
            self.assertEqual(runner.run.call_count, 5)
            runner.run.return_value.task_status = (0.0, 0.0, 1.0)
            answer = predict.preview_intent(runner, image, task, cursor)
            self.assertEqual(answer["status"], "impossible")
            self.assertEqual(runner.run.call_count, 6)

    def test_projection_follows_protocol_thresholds_and_pixel_bounds(self):
        result = SimpleNamespace(actions=np.array([[0.5, 1, 0.51, 0, -1]] * 4),
                                 task_status=(0.0, 0.0, 1.0))
        answer = predict.projection(result, (1280, 800))
        self.assertEqual(answer, {"status": "impossible", "actions": [[640, 799, 1, 0, -1]] * 4})
        result.actions[1][0] = np.nan
        with self.assertRaises(ValueError):
            predict.projection(result, (1280, 800))

    def test_invalid_request_silent_and_offline(self):
        with tempfile.TemporaryDirectory() as root:
            result = subprocess.run([sys.executable, "-I", str(Path(predict.__file__).resolve()),
                                     "--model-dir", root],
                                    input=self.request(instruction="private test"), capture_output=True,
                                    timeout=10, check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((result.stdout, result.stderr), (b"", b""))

    def test_reject_unverified_checkpoint(self):
        with tempfile.TemporaryDirectory() as root:
            for name in predict.SHA256:
                dest = Path(root) / name
                dest.parent.mkdir(exist_ok=True)
                dest.write_text("untrusted")
            with self.assertRaises(ValueError):
                predict.verify(Path(root))
            unexpected = Path(root) / "extra.json"
            unexpected.touch()
            with self.assertRaisesRegex(ValueError, "invalid model root"):
                predict.verify(Path(root))
            unexpected.unlink()
            (Path(root) / "processor" / "unexpected.py").touch()
            with self.assertRaises(ValueError):
                predict.verify(Path(root))


if __name__ == "__main__":
    unittest.main()
