import copy
import http.client
import http.server
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import blue_green as bg


class HandoffTests(unittest.TestCase):
    def setUp(self):
        self.profile = {"container": "test-app-1", "service": "app", "protected_containers": ["db"],
                        "strategy": "blue-green"}
        self.entry = {"Id": "gateway", "Config": {"Labels": {}}, "State": {"Running": True}}
        self.initial = {"services": {"db": {"image": "db"}, "app": {
            "image": "old", "ports": ["8080:8080"], "restart": "unless-stopped",
            "user": "10001:10001", "environment": {
                "CPR_SERVER_PORT": "8080", "CPR_DATABASE_URL": "postgres://db/fixture",
                "CPR_REDIS_URL": "redis://cache/4", "TZ": "UTC"},
            "configs": [{"source": "settings", "target": "/app/deploy/config.yaml"}],
            "networks": {"data": {"ipv4_address": "192.0.2.7"},
                         "external": {"aliases": ["stable"], "gw_priority": 1}},
            "sysctls": {key: "1" for key in bg.egress_check.IPV6_SYSCTLS},
            "volumes": [bg.mount("./data", bg.DATA), bg.mount("./logs", bg.LOGS)],
        }}}

    def test_enroll_and_alternate_without_replacing_entry_or_protected_service(self):
        original = copy.deepcopy(self.initial)
        root = Path("/example")
        document = self.initial
        record = None
        stable = None
        for generation, expected in enumerate(("a", "b", "a"), 1):
            rotation = bg.plan(self.profile, self.entry, record)
            self.assertEqual(rotation["target"], expected)
            document = bg.compose_for(document, self.profile, rotation, "new" + str(generation), root)
            services = document["services"]
            stable = stable or services["app"]
            self.assertEqual(services["app"], stable)
            self.assertEqual(services["db"], original["services"]["db"])
            self.assertEqual(stable["networks"], original["services"]["app"]["networks"])
            self.assertNotIn("environment", stable)
            self.assertEqual(set(services), {"app", "db", "app-" + expected})
            backend = services["app-" + expected]
            self.assertEqual(backend["networks"], {"external": {"gw_priority": 1}, "data": {}})
            self.assertNotIn("ports", backend)
            self.assertEqual(backend["sysctls"], original["services"]["app"]["sysctls"])
            source = original["services"]["app"]
            self.assertEqual(backend["environment"], {**source["environment"], "CPR_HANDOFF_SLOT": expected})
            self.assertEqual(backend["configs"], source["configs"])
            self.assertIn(bg.mount("./data", bg.DATA), backend["volumes"])
            self.assertNotIn("configs", stable)
            self.entry["Config"]["Labels"] = {bg.ROLE: "entry", bg.VERSION: "1"}
            record = {"generation": generation, "entry": "gateway", "phase": "stable", "active": expected,
                      "image": backend["image"], "application": expected + str(generation)}
        self.assertEqual(original, self.initial)

    def test_refuse_drift_or_silent_downgrade(self):
        self.entry["Config"]["Labels"] = {bg.ROLE: "entry", bg.VERSION: "1"}
        record = {"generation": 2, "entry": "gateway", "phase": "stable", "active": "a",
                  "image": "new", "application": "old"}
        for update in ({"entry": "wrong"}, {"active": "other"}, {"phase": "verifying"}, {"generation": 0}):
            with self.assertRaises(ValueError):
                bg.plan(self.profile, self.entry, {**record, **update})
        with self.assertRaises(ValueError):
            bg.plan({**self.profile, "strategy": "single"}, self.entry, record)
        with self.assertRaises(ValueError):
            bg.plan(self.profile, self.entry)

    def test_deadline_includes_verification_and_early_exit(self):
        for remaining, elapsed in [(0, 5), (1, 120)]:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "state").mkdir()
                (root / "control").mkdir()
                (root / "state/a.status").write_text(f"pause:1:{remaining}")
                now = [5.0]
                with patch.object(bg.time, "monotonic", side_effect=lambda: now[0]), \
                        patch.object(bg.time, "sleep", side_effect=lambda n: now.__setitem__(0, now[0] + n)), \
                        patch.object(bg, "entry_workers", return_value={6, 7}), \
                        patch.object(bg, "inspect", return_value={"State": {"Running": False}}), \
                        patch.object(bg, "command", return_value=b"0") as docker:
                    result = bg.drain(root, "a", "old", 0, "entry", {4, 5})
                self.assertEqual(result["drain_expired"], bool(remaining))
                self.assertAlmostEqual(result["drain_seconds"], elapsed, delta=0.11)
                self.assertLessEqual(docker.call_args.kwargs["timeout"], 180 - elapsed + 0.01)
                self.assertEqual((root / "control/a").read_text(), "finish")

    def test_entry_workers_use_the_master_children_not_process_titles(self):
        with patch.object(bg, "command", return_value=b"3 4 5 \n") as docker:
            self.assertEqual(bg.entry_workers("entry"), {3, 4, 5})
            self.assertIn("/tmp/nginx.pid", docker.call_args.args[-1])
        for invalid in (b"", b"3 ?"):
            with patch.object(bg, "command", return_value=invalid), self.assertRaises(RuntimeError):
                bg.entry_workers("entry")

    def test_old_entry_can_finish_forwarding_before_pause_with_one_deadline(self):
        for stuck in (False, True):
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "state").mkdir()
                (root / "control").mkdir()
                control = root / "control/a"
                control.write_text("retire")
                (root / "state/a.status").write_text("retire:1:0")
                now = [118.0]

                def workers(entry, **kwargs):
                    self.assertEqual(entry, "entry")
                    self.assertEqual(control.read_text(), "retire")
                    return {5, 6, 7} if stuck or now[0] < 119 else {6, 7}

                def advance(seconds):
                    now[0] += seconds
                    if control.read_text() == "pause":
                        (root / "state/a.status").write_text("pause:1:0")

                with patch.object(bg.time, "monotonic", side_effect=lambda: now[0]), \
                        patch.object(bg.time, "sleep", side_effect=advance), \
                        patch.object(bg, "entry_workers", side_effect=workers), \
                        patch.object(bg, "inspect", return_value={"State": {"Running": False}}), \
                        patch.object(bg, "command", return_value=b"0"):
                    result = bg.drain(root, "a", "old", 0, "entry", {4, 5})
                self.assertEqual(result["drain_expired"], stuck)
                self.assertLessEqual(now[0], 120)
                self.assertGreaterEqual(now[0], 120 if stuck else 119)
                self.assertEqual(control.read_text(), "finish")

    def test_proxy_preserves_streams_and_disallows_replay(self):
        config = bg.route(self.profile, "b")
        self.assertNotIn("proxy_set_header X-Real-IP", config)
        for item in ("proxy_next_upstream off;", "proxy_request_buffering off;", "proxy_buffering off;",
                     "Upgrade $http_upgrade", "Connection $upgrade_connection", "test-app-1-b:8080"):
            self.assertIn(item, config)

    def test_entry_reserves_the_address_without_forwarding_during_enrollment(self):
        self.assertIn("return 503;", bg.route(self.profile, "a", maintenance=True))
        self.assertNotIn("return 503;", bg.route(self.profile, "a"))

    def test_network_identity_preserves_fixed_addresses_and_aliases(self):
        endpoint = {"NetworkID": "test", "IPAMConfig": {"IPv4Address": "192.0.2.7"},
                    "IPAddress": "192.0.2.7", "Aliases": ["app", "stable"]}
        entry = {"NetworkSettings": {"Networks": {"test": endpoint}}, "HostConfig": {}}
        original = bg.entry_identity(entry)
        endpoint["Aliases"].reverse()
        self.assertEqual(bg.entry_identity(entry), original)
        endpoint["Aliases"].remove("stable")
        self.assertNotEqual(bg.entry_identity(entry), original)
        endpoint["IPAddress"] = "192.0.2.8"
        with self.assertRaises(RuntimeError):
            bg.entry_identity(entry)

    def test_unconfirmed_exit_is_not_a_successful_drain(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "control").mkdir()
            with patch.object(bg.time, "monotonic", return_value=121), \
                    patch.object(bg, "command", return_value=b"1"), self.assertRaises(RuntimeError):
                bg.drain(root, "a", "old", 0, "entry", {4, 5})
            with patch.object(bg.time, "monotonic", return_value=121), \
                    patch.object(bg, "command", side_effect=[subprocess.TimeoutExpired("wait", 59), b""]) as docker, \
                    self.assertRaises(RuntimeError):
                bg.drain(root, "a", "old", 0, "entry", {4, 5})
            docker.assert_called_with("kill", "old")


@unittest.skipUnless(os.environ.get("CPR_EDGE_TEST") == "1", "isolated nginx test")
class EdgeTests(unittest.TestCase):
    def test_slow_stream_across_two_real_reloads(self):
        self.exercise_stream(expire=False)

    @unittest.skipUnless(os.environ.get("CPR_EDGE_DEADLINE") == "1", "full real-time drain window")
    def test_stuck_stream_expires_without_replaying_post(self):
        self.exercise_stream(expire=True)

    def exercise_stream(self, expire):
        finish = threading.Event()
        self.addCleanup(finish.set)
        deliveries = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                deliveries.append((self.server.slot, self.headers.get("X-Real-IP"), self.headers.get("X-Forwarded-For")))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("X-Accel-Buffering", "no")
                self.send_header("X-Accel-Redirect", "/private")
                self.end_headers()
                self.wfile.write(b"data: first\n\n")
                self.wfile.flush()
                if finish.wait(bg.DRAIN + 12 if expire else 10) and not expire:
                    self.wfile.write(b"data: last\n\n")

            def do_GET(self):
                self.send_response(200)
                self.end_headers()
                self.wfile.write(self.server.slot.encode())

        upstreams = {}
        for slot in ("a", "b"):
            server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
            server.slot = slot
            threading.Thread(target=server.serve_forever, daemon=True).start()
            self.addCleanup(server.server_close)
            self.addCleanup(server.shutdown)
            upstreams[slot] = "127.0.0.1:" + str(server.server_port)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        with tempfile.TemporaryDirectory() as tmp:
            config = Path(tmp) / "nginx.conf"
            nginx = [shutil.which("nginx"), "-p", tmp, "-e", "stderr", "-c", str(config)]

            def write(slot, *, maintenance=False):
                config.write_text(bg.nginx_config(upstreams[slot], listen=f"127.0.0.1:{port}",
                                                  scratch=tmp, maintenance=maintenance))
                subprocess.run([*nginx, "-t"], check=True, timeout=5)

            def wait(slot):
                deadline = time.monotonic() + 4
                while time.monotonic() < deadline:
                    client = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
                    try:
                        client.request("GET", "/healthz")
                        response = client.getresponse()
                        if slot is None and response.status == 503:
                            return
                        if slot is not None and response.status == 200 and response.read() == slot.encode():
                            return
                    except ConnectionRefusedError:
                        pass
                    finally:
                        client.close()
                    time.sleep(0.03)
                self.fail(f"entry did not route to {slot}")

            write("a", maintenance=True)
            process = subprocess.Popen([*nginx, "-g", "daemon off;"], stderr=subprocess.DEVNULL)
            stream = http.client.HTTPConnection("127.0.0.1", port, timeout=bg.DRAIN + 10 if expire else 3)
            try:
                wait(None)
                write("a")
                process.send_signal(signal.SIGHUP)
                wait("a")
                if not expire:
                    # This client is already at the entry, but not yet visible to slot A.
                    pending = socket.create_connection(("127.0.0.1", port), timeout=3)
                    self.addCleanup(pending.close)
                    pending.sendall(b"GET /delayed HTTP/1.1\r\nHost: local\r\nConnection: close\r\nX-Test: ")
                stream.request("POST", "/stream", headers={"X-Real-IP": "192.0.2.9", "X-Forwarded-For": "192.0.2.8"})
                body = stream.getresponse()
                self.assertEqual(body.readline(), b"data: first\n")
                self.assertEqual(body.getheader("X-Accel-Buffering"), "no")
                self.assertIsNone(body.getheader("X-Accel-Redirect"))
                started = time.monotonic()
                for slot in (("b",) if expire else ("b", "a")):
                    write(slot)
                    process.send_signal(signal.SIGHUP)
                    wait(slot)
                    if not expire and slot == "b":
                        pending.sendall(b"complete\r\n\r\n")
                        with http.client.HTTPResponse(pending) as response:
                            response.begin()
                            self.assertEqual(response.status, 200)
                            self.assertEqual(response.read(), b"a")
                if expire:
                    with self.assertRaises(http.client.IncompleteRead):
                        body.read()
                    self.assertAlmostEqual(time.monotonic() - started, bg.DRAIN, delta=5)
                    wait("b")
                else:
                    finish.set()
                    self.assertEqual(body.read(), b"\ndata: last\n\n")
                self.assertEqual(deliveries, [("a", "192.0.2.9", "192.0.2.8, 127.0.0.1")])
            finally:
                finish.set()
                stream.close()
                process.terminate()
                process.wait(timeout=5)
