"""Offline checks for the SIEM CLI. No database, network or operator credentials."""

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import secrets
import sys
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("audit_forward", Path(__file__).with_name("audit-forward.py"))
forward = importlib.util.module_from_spec(spec)
spec.loader.exec_module(forward)


class ForwardTest(unittest.TestCase):
    def invoke(self, *args):
        out = io.StringIO()
        with patch.object(sys, "argv", ["audit-forward.py", *args]), contextlib.redirect_stdout(out):
            self.assertEqual(forward.main(), 0)
        return json.loads(out.getvalue())

    def test_status_is_read_only(self):
        metrics = {"pending": 3, "oldest_pending_at": "2026-01-01T00:00:00Z", "oldest_pending_seconds": 60}
        with (
            patch.dict(os.environ, {"AUDIT_WEBHOOK_URL": "https://example.invalid/events"}, clear=True),
            patch.object(forward, "backlog", return_value=metrics),
            patch.object(forward, "send") as send,
            patch.object(forward, "read_cursor") as read_cursor,
        ):
            self.assertEqual(self.invoke("--status"), metrics)
            send.assert_not_called()
            read_cursor.assert_not_called()

    def test_receipt_history_controls_replay(self):
        for state, cursor, required in [("known", 40, False), ("fresh", 0, False),
                                        ("fresh", 40, True), ("new", 0, True)]:
            with self.subTest(state=state, cursor=cursor), patch.object(forward, "psql", return_value=[state]):
                self.assertEqual(forward.replay_required("test", cursor), required)

    def test_timer_and_manual_batch_limits(self):
        config = {"AUDIT_WEBHOOK_URL": "https://example.invalid/events",
                  "AUDIT_WEBHOOK_SECRET": secrets.token_hex(32)}
        for args, count in [(("--once",), 1), (("--max-batches", "2"), 2)]:
            with (
                self.subTest(args=args),
                patch.dict(os.environ, config, clear=True),
                patch.object(forward, "read_cursor", return_value=0),
                patch.object(forward, "replay_required", return_value=False),
                patch.object(forward, "write_cursor") as write,
                patch.object(forward, "fetch", side_effect=[[{"id": 2}], [{"id": 1}]]) as fetch,
                patch.object(forward, "send") as send,
                patch.object(forward, "acknowledge") as ack,
                patch.object(forward, "backlog", return_value={"pending": 2 - count}),
            ):
                result = self.invoke(*args)
                self.assertEqual(result, {"forwarded": count, "batches": count,
                                          "pending": 2 - count, "cursor": 2})
                self.assertEqual([fetch.call_count, send.call_count, ack.call_count], [count] * 3)
                write.assert_called_with(2)


if __name__ == "__main__":
    unittest.main()
