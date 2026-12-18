"""Tests of versions.py (scripts/check.sh runs them)."""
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


if __name__ == "__main__":
    unittest.main()
