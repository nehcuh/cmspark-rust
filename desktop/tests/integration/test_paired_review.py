"""Offline checks for the probe's visibility, billing and blind-review boundary."""
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("paired_review", Path(__file__).with_name("paired-review.py"))
study = importlib.util.module_from_spec(spec)
spec.loader.exec_module(study)


def reply(part, text):
    return dict(part=part, text=text, input=5, output=1, finish="stop")


class Paired(unittest.TestCase):
    def test_shared_steps_and_isolated_notes(self):
        seen = {}

        def ask(messages, seed, limit, part, start):
            self.assertTrue(all(s in messages[0]["content"] for s in ("SOURCE", study.FINAL)))
            seen[part] = study.compact(messages)
            return reply(part, "unique-note-" + part)

        for arm in "ABC":
            seen.clear()
            stream = io.StringIO()
            with patch.object(study, "ask", ask):
                study.experiment(stream, "SOURCE", 521, arm)
            self.assertEqual(set(seen), {"0", "1", "2", "final"})
            for i, phase in enumerate(study.PHASES):
                self.assertEqual(phase in seen[str(i)], arm != "A")
                self.assertIn("unique-note-" + str(i), seen["final"])
                for j in range(3):
                    self.assertEqual("unique-note-" + str(j) in seen[str(i)], arm != "C" and j < i)
            self.assertEqual(json.loads(stream.getvalue())["tokens"], 24)

    def test_blind_extraction_never_sees_draft(self):
        seen = []
        case = dict(question="QUESTION", source="SOURCE", answer="DRAFT", quotes=["QUOTE"],
                    id="case", expected="HIDDEN_SOLUTION", kind="HIDDEN_LABEL")
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "p22-01-coverage-cases.json").write_text(json.dumps([case]), "utf8")

            def ask(messages, seed, limit, part, start):
                content = study.compact(messages)
                self.assertNotIn("HIDDEN_", content)
                if part == "note":
                    seen.append(("DRAFT" in content, "QUOTE" in content))
                return reply(part, "answer")

            with patch.object(study, "ask", ask), patch.object(study, "DESIGN", Path(tmp)):
                study.coverage(io.StringIO())
        self.assertEqual(seen, [(True, True), (False, False)])

    def test_cutoff_and_failed_attempt_are_kept(self):
        for field in ({"finish": "length"}, {"input": 30000}, {"part": "0"}):
            stream = io.StringIO()
            study.record(stream, "case", [reply("final", "visible") | field], study.time.monotonic())
            self.assertFalse(json.loads(stream.getvalue())["complete"])

    def test_mask_excludes_metadata_and_hides_unfinished_work(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for filename, count in (("review", 24), ("short", 12)):
                with (root / (filename + ".jsonl")).open("w", encoding="utf8") as out:
                    for n in range(count):
                        calls = [reply("0", "private-note")]
                        if n:
                            calls.append(reply("final", "same result"))
                        print(json.dumps(dict(name=filename + str(n), calls=calls)), file=out)
            study.mask(root)
            key = json.loads((root / "key.json").read_text("utf8"))
            blind = json.loads((root / "blind.json").read_text("utf8"))
            self.assertEqual(len(key), 36)
            self.assertEqual(set(blind.values()), {"same result", ""})
            self.assertEqual(key["short2"], key["review1"])
            self.assertEqual(blind[key["review0"]], "")

    def test_post_reopen_trace_uses_observed_boundaries(self):
        source = importlib.util.spec_from_file_location("paired_results", Path(__file__).with_name("paired-results.py"))
        report = importlib.util.module_from_spec(source)
        source.loader.exec_module(report)
        observed = report.read(study.DESIGN / "p22-02-observations.json")["observation"]
        sent = report.observed_sends(observed)
        self.assertEqual(sent["first-only"]["retry"], [["audit", 2]])
        self.assertEqual(sent["first-only"]["first-only"], [["answer", 1], ["evidence", 1], ["audit", 1]])
        self.assertEqual(sent["all-pending"]["retry"],
                         sent["first-only"]["first-only"] + sent["first-only"]["retry"])
        observed["两批共同前史与重开"][-1]["calls"] += 1
        with self.assertRaises(ValueError):
            report.observed_sends(observed)

    def test_agreement_requires_both_reviewers_and_an_untruncated_delivery(self):
        result = importlib.util.spec_from_file_location("paired_results", Path(__file__).with_name("paired-results.py"))
        report = importlib.util.module_from_spec(result)
        result.loader.exec_module(report)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            def save(name, data):
                (root / (name + ".json")).write_text(json.dumps(data), "utf8")
            save("blind", {"P01": "draft"})
            save("key", {"521A": "P01"})
            vote = dict(bits="111111111", critical=False, note="ok")
            save("left", {"P01": vote})
            save("right", {"P01": vote | dict(bits="101111111", critical=True)})
            call = reply("final", "draft") | {"start": 1, "end": 2}
            row = dict(name="521A", calls=[call], complete=True, wall=2, tokens=6)
            (root / "review.jsonl").write_text(json.dumps(row), "utf8")
            (root / "short.jsonl").write_text("", "utf8")
            joined = report.join(root)["521A"]
            self.assertEqual(joined["score"], 8)
            self.assertTrue(joined["critical"])
            self.assertFalse(joined["usable"])
            save("right", {"P01": vote})
            self.assertTrue(report.join(root)["521A"]["usable"])
            (root / "review.jsonl").write_text(json.dumps(row | {"complete": False}), "utf8")
            self.assertFalse(report.join(root)["521A"]["usable"])
            save("right", {})
            with self.assertRaises(ValueError):
                report.join(root)

    def test_snapshot_is_resolvable(self):
        code, observations = study.packet()
        self.assertNotIn("reopen-final", code)
        self.assertIn("reopen-final", observations)
        self.assertIn("splitCandidates", code)


if __name__ == "__main__":
    unittest.main()
