"""Tests of versions.py (scripts/check.sh runs them)."""
import http.server
import json
import socket
import tempfile
import threading
import unittest

import versions

PIN = {"id": "26.4.1", "protocol": 779}


def status_server(name, protocol):
    """A server that answers one status request; returns its address."""
    listener = socket.create_server(("127.0.0.1", 0))

    def serve():
        conn, _ = listener.accept()
        with conn:
            for _ in range(2):  # handshake, status request
                n = versions.read_varint(conn)
                conn.recv(n)
            body = json.dumps({"version": {"name": name, "protocol": protocol}}).encode()
            packet = versions.varint(0) + versions.varint(len(body)) + body
            conn.sendall(versions.varint(len(packet)) + packet)
        listener.close()

    threading.Thread(target=serve, daemon=True).start()
    return f"127.0.0.1:{listener.getsockname()[1]}"


class Versions(unittest.TestCase):
    def test_status_ping(self):
        self.assertEqual(versions.ping(status_server("Paper 26.4.1", 779)), {"name": "Paper 26.4.1", "protocol": 779})

    def test_every_side_runs_the_pin(self):
        same = {"soulshale": {"name": "26.4.1", "protocol": 779}, "vanilla": {"name": "Paper 26.4.1", "protocol": 779}}
        self.assertEqual(versions.mismatches(PIN, same, {"bots": 779}), [])
        self.assertEqual(versions.mismatches(None, same, {"bots": 779}), [])
        # A reference that stayed on the old version, bots of the old protocol, a server down.
        old = dict(same, vanilla={"name": "26.4", "protocol": 778})
        found = versions.mismatches(PIN, old, {"bots": 778})
        self.assertEqual(len(found), 3, found)
        self.assertTrue(all(f.startswith("version mismatch: ") for f in found))
        self.assertEqual(len(versions.mismatches(None, same, {"bots": 778})), 1)
        self.assertEqual(len(versions.mismatches(PIN, dict(same, vanilla="refused"), {})), 1)
        # The same protocol under another version name is still another version.
        renamed = dict(same, vanilla={"name": "26.4.2", "protocol": 779})
        self.assertEqual(len(versions.mismatches(PIN, renamed, {})), 1)

    def test_bots_are_checked_while_the_servers_are_down(self):
        down = "soulshale=127.0.0.1:1"
        self.assertEqual(versions.cmd_check(["--reachable-only", down]), "versions: no server answered, not checked")
        with tempfile.NamedTemporaryFile("w", suffix=".toml") as pin:
            pin.write('id = "26.4.1"\nprotocol = 779\n')
            pin.flush()
            with self.assertRaises(versions.Mismatch):
                versions.cmd_check(["--pin", pin.name, "--reachable-only", "--protocol", "bots=778", down])
            self.assertIn("bots protocol 779", versions.cmd_check(
                ["--pin", pin.name, "--reachable-only", "--protocol", "bots=779", down]))

    def test_short_commit_shared_by_another_object(self):
        full = "b77246a3d1c202abe5a30b6c0e3c9c2f021baa72"

        class Repo(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path.startswith("/commits/"):
                    body = json.dumps([{"sha": "0" * 40}] + ([{"sha": full}] if "main" in self.path else []))
                elif self.path == f"/{full}/version.toml":
                    body = 'id = "26.4.1"\nprotocol = 779\n'
                else:  # the short hash and every other path
                    self.send_error(404)
                    return
                self.send_response(200)
                self.end_headers()
                self.wfile.write(body.encode())

            def log_message(self, *args):
                pass

        server = http.server.HTTPServer(("127.0.0.1", 0), Repo)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        try:
            with tempfile.TemporaryDirectory() as cache:
                target = versions.Path(cache) / "version.toml"
                tmp = versions.fetch_pin(full[:7], target, base + "/{commit}/version.toml", base + "/commits/{branch}")
                self.assertIn("779", tmp.read_text())
                # Without a lookup the 404 is a failed check, not a version mismatch.
                with self.assertRaises(versions.CheckFailed) as e:
                    versions.fetch_pin(full[:7], target, base + "/{commit}/version.toml", None)
                self.assertTrue(str(e.exception).startswith("version check failed: "), e.exception)
        finally:
            server.shutdown()


if __name__ == "__main__":
    unittest.main()
