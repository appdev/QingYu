"""Run: python3 -m unittest discover -s tools -p 'test_compare_site_speed.py'."""

import contextlib
import csv
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

import compare_site_speed as speed


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "/")
            self.end_headers()
            return
        code = 404 if self.path == "/missing" else 200
        self.send_response(code)
        self.send_header("Content-Type", "text/plain")
        self.end_headers()
        self.wfile.write(b"test page")

    def log_message(self, *args):
        pass


class SpeedTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()
        cls.base = f"http://127.0.0.1:{cls.server.server_port}"

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join()

    def test_success_redirect_and_http_error(self):
        for path, ok, redirects in (("/", True, "0"), ("/redirect", True, "1"), ("/missing", False, "0")):
            with self.subTest(path=path):
                result = speed.measure(self.base + path, 2)
                self.assertEqual(result["ok"], ok)
                self.assertEqual(result["num_redirects"], redirects)
        output = io.StringIO()
        rows = [dict(speed.measure(self.base + "/missing", 2), path="/", site="EdgeOne")]
        with contextlib.redirect_stdout(output):
            speed.summarize(rows)
        self.assertIn("0/1", output.getvalue())

    def test_connection_error(self):
        with patch("compare_site_speed.subprocess.run") as run:
            run.return_value = speed.subprocess.CompletedProcess([], 28, "", "Timed out")
            result = speed.measure(self.base, 2)
        self.assertFalse(result["ok"])
        self.assertEqual(result["curl_exit"], 28)

    def test_alternating_order_csv_and_no_overwrite(self):
        sites = (("EdgeOne", self.base), ("Current", self.base))
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "result.csv"
            args = ["--rounds", "2", "--label", "local-test", "--output", str(output)]
            with patch.object(speed, "SITES", sites), patch.object(speed, "PATHS", ("/",)), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(speed.main(args), 0)
                with output.open(encoding="utf-8-sig") as handle:
                    rows = list(csv.DictReader(handle))
                self.assertEqual([r["site"] for r in rows], ["EdgeOne", "Current", "Current", "EdgeOne"])
                self.assertTrue(all(r["ok"] == "True" for r in rows))
                with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                    speed.main(args)
                with output.open(encoding="utf-8-sig") as handle:
                    self.assertEqual(len(list(csv.DictReader(handle))), 4)


if __name__ == "__main__":
    unittest.main()
