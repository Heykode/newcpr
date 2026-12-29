"""Single-host deployment contract. Only the stable entry inherits inbound addresses."""

import copy
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time

import egress_check

VERSION = "io.newcpr.handoff-version"
ROLE = "io.newcpr.handoff-role"
ROOT = ".cpr-handoff"
DRAIN = 120
CLEANUP = 30
LIMIT = 180
ENTRY_CONFIG = "/run/cpr-entry/nginx.conf"
DATA = "/app/.runtime/data"
LOGS = "/app/.runtime/logs"


def slot_profile(profile, slot):
    if slot not in ("a", "b"):
        raise ValueError("Unknown deployment slot")
    return {**profile, "service": profile["service"] + "-" + slot,
            "container": profile["container"] + "-" + slot}


def plan(profile, entry, record=None):
    labels = entry["Config"].get("Labels") or {}
    enrolled = labels.get(ROLE) == "entry"
    configured = profile.get("strategy") == "blue-green"
    if not configured and ROLE not in labels and record is None:
        return None
    if not configured or enrolled != (record is not None) or not entry["State"]["Running"]:
        raise ValueError("Deployment strategy does not match the running entry")
    if any(slot_profile(profile, s)["container"] in profile["protected_containers"] for s in ("a", "b")):
        raise ValueError("Protected application slot")
    if not enrolled:
        if ROLE in labels:
            raise ValueError("Invalid entry role")
        return {"mode": "enroll", "entry": entry["Id"], "source": None, "target": "a", "generation": 0}
    if (labels.get(VERSION) != "1" or record.get("entry") != entry["Id"]
            or record.get("active") not in ("a", "b") or record.get("phase") != "stable"
            or type(record.get("generation")) is not int or record["generation"] < 1):
        raise ValueError("Unfinished or incompatible handoff; inspect the private record")
    old = record["active"]
    return {"mode": "rotate", "entry": entry["Id"], "source": old,
            "target": "a" if old == "b" else "b", "generation": record["generation"],
            "application": record["application"], "image": record["image"]}


def nginx_config(upstream, *, listen="8080", scratch="/tmp", resolver="127.0.0.11", maintenance=False):
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*:[0-9]+", upstream):
        raise ValueError("Invalid application destination")
    gate = "return 503;\n        " if maintenance else ""
    return f"""worker_processes 2;
pid {scratch}/nginx.pid;
error_log stderr warn;
worker_shutdown_timeout {DRAIN}s;
events {{ worker_connections 16384; }}
http {{
    access_log off;
    client_body_temp_path {scratch}/body;
    proxy_temp_path {scratch}/proxy;
    fastcgi_temp_path {scratch}/fastcgi;
    scgi_temp_path {scratch}/scgi;
    uwsgi_temp_path {scratch}/uwsgi;
    resolver {resolver} valid=1s ipv6=off;
    resolver_timeout 2s;
    map $http_upgrade $upgrade_connection {{ default upgrade; '' close; }}
    server {{
        listen {listen};
        client_max_body_size 0;
        underscores_in_headers on;
        large_client_header_buffers 8 32k;
        {gate}location / {{
            set $backend {upstream};
            proxy_pass http://$backend;
            proxy_http_version 1.1;
            proxy_set_header Host $http_host;
            proxy_set_header Upgrade $http_upgrade;
            proxy_set_header Connection $upgrade_connection;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
            proxy_ignore_headers X-Accel-Redirect X-Accel-Buffering;
            proxy_pass_header X-Accel-Buffering;
            proxy_redirect off;
            proxy_next_upstream off;
            proxy_request_buffering off;
            proxy_buffering off;
            proxy_buffer_size 64k;
            proxy_buffers 8 32k;
            proxy_read_timeout 24h;
            proxy_send_timeout 24h;
            send_timeout 24h;
        }}
    }}
}}
"""


def atomic(path, value, mode=0o600):
    fd, name = tempfile.mkstemp(dir=path.parent)
    try:
        with os.fdopen(fd, "w") as output:
            os.fchmod(fd, mode)
            output.write(value)
            output.flush()
            os.fsync(fd)
        os.replace(name, path)
        directory = os.open(path.parent, os.O_DIRECTORY)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        Path(name).unlink(missing_ok=True)


def mount(source, target, readonly=False):
    return {"type": "bind", "source": str(source), "target": target,
            "read_only": readonly, "bind": {"create_host_path": False}}


def compose_for(document, profile, rotation, image, root):
    result = copy.deepcopy(document)
    services = result["services"]
    old = rotation["source"]
    slot = rotation["target"]
    target = slot_profile(profile, slot)
    app = services.pop(slot_profile(profile, old)["service"] if old else profile["service"])
    if (target["service"] in services or app.get("network_mode") or app.get("privileged")
            or app.get("entrypoint") or app.get("command") or app.get("devices")
            or app.get("restart") != "unless-stopped" or app.get("user") != "10001:10001"):
        raise ValueError("Unsupported single-host application configuration")
    env = egress_check.mapping(app.get("environment"))
    if (str(env.get("CPR_SERVER_PORT", 8080)) != "8080" or env.get("CPR_CLUSTER_ID")
            or (not old and "CPR_HANDOFF_SLOT" in env)):
        raise ValueError("Unsupported listener or deployment topology")
    labels = egress_check.mapping(app.get("labels"))
    if not old:
        if ROLE in labels:
            raise ValueError("Application already enrolled")
        entry = {k: copy.deepcopy(app[k]) for k in (
            "networks", "ports", "user", "init", "security_opt", "sysctls", "cap_drop",
            "ulimits", "tmpfs", "logging", "restart", "healthcheck", "read_only",
        ) if k in app}
        entry.update({
            "image": image, "container_name": profile["container"],
            "labels": {**labels, ROLE: "entry"},
            "command": ["/usr/sbin/nginx", "-e", "stderr", "-c", ENTRY_CONFIG, "-g", "daemon off;"],
            "volumes": [mount(root / "entry", "/run/cpr-entry", True)],
        })
        services[profile["service"]] = entry
    elif (labels.get(ROLE) != old or env.get("CPR_HANDOFF_SLOT") != old
          or egress_check.mapping(services[profile["service"]].get("labels")).get(ROLE) != "entry"):
        raise ValueError("Unexpected slot configuration")
    for key in ("ports", "build", "hostname", "mac_address", "links"):
        app.pop(key, None)
    if isinstance(app.get("networks"), dict):
        for settings in app["networks"].values():
            if settings:
                for key in ("ipv4_address", "ipv6_address", "aliases", "mac_address"):
                    settings.pop(key, None)
    volumes = app.get("volumes", [])
    if any(not isinstance(item, dict) or item.get("type") != "bind" for item in volumes):
        raise ValueError("Explicit bind mounts are required")
    paths = {v["target"]: v for v in volumes}
    extra = {DATA + "/mihomo", "/run/cpr-control", "/run/cpr-state"}
    if set(paths) != ({DATA, LOGS} | (extra if old else set())) or len(volumes) != len(paths):
        raise ValueError("Unexpected application mounts")
    app.update({
        "image": image, "container_name": target["container"], "stop_grace_period": "180s",
        "environment": {**env, "CPR_HANDOFF_SLOT": slot}, "labels": {**labels, ROLE: slot},
        "volumes": [paths[DATA], mount(root / slot / "logs", LOGS),
                    mount(root / slot / "mihomo", DATA + "/mihomo"),
                    mount(root / "control", "/run/cpr-control", True),
                    mount(root / "state", "/run/cpr-state")],
    })
    services[target["service"]] = app
    return result


def command(*args, timeout=10):
    return subprocess.run(["docker", *args], capture_output=True, check=True, timeout=timeout).stdout


def probe(container, slot):
    for path in ("healthz", "readyz"):
        data = command("exec", container, "curl", "-q", "-sS", "--noproxy", "*",
                       "--max-time", "2", "-D", "-", "-o", "/dev/null",
                       f"http://127.0.0.1:8080/{path}", timeout=4).lower().splitlines()
        if (not data or not re.match(rb"http/1\.[01] 2\d\d ", data[0])
                or f"x-cpr-slot: {slot}".encode() not in data):
            return False
    return True


def probe_via_ssh(ssh, host, entry, slot):
    headers = ssh(host, "docker", "exec", entry, "curl", "-q", "-fsS", "--noproxy", "*",
                  "--max-time", "3", "-D", "-", "-o", "/dev/null", "http://127.0.0.1:8080/readyz")
    return f"x-cpr-slot: {slot}" in headers.lower().splitlines()


def await_probe(container, slot, seconds):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        try:
            if probe(container, slot):
                return
        except subprocess.SubprocessError:
            pass
        time.sleep(0.25)
    raise RuntimeError("Application routing probe failed")


def inspect(name):
    return json.loads(command("inspect", name))[0]


def route(profile, slot, *, maintenance=False):
    return nginx_config(slot_profile(profile, slot)["container"] + ":8080", maintenance=maintenance)


def fingerprint(path):
    if path.is_symlink():
        raise RuntimeError("Unexpected managed proxy symlink")
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else None


def entry_identity(entry):
    """Hash only persistent inbound settings, not dynamic endpoint addresses."""
    networks = {}
    for name, details in entry["NetworkSettings"]["Networks"].items():
        fixed = details.get("IPAMConfig") or {}
        if fixed.get("IPv4Address") and fixed["IPv4Address"] != details.get("IPAddress"):
            raise RuntimeError("Entry lost its assigned address")
        networks[name] = [details["NetworkID"], sorted(details.get("Aliases") or []),
                          fixed, details.get("GwPriority", 0)]
    data = [networks, entry["HostConfig"].get("PortBindings") or {}]
    return hashlib.sha256(json.dumps(data, sort_keys=True).encode()).hexdigest()


def unchanged(before, after):
    return (after["State"]["Running"] and before["Id"] == after["Id"]
            and before["State"]["StartedAt"] == after["State"]["StartedAt"]
            and before["RestartCount"] == after["RestartCount"])


def entry_workers(entry, *, timeout=5):
    """Only the master owns workers; init and Docker probes are not its children."""
    children = command("exec", entry, "sh", "-ec",
                       'pid=$(cat /tmp/nginx.pid); cat "/proc/$pid/task/$pid/children"',
                       timeout=timeout).split()
    if not children or not all(pid.isdigit() for pid in children):
        raise RuntimeError("Cannot identify entry workers")
    return {int(pid) for pid in children}


def drain(root, slot, container, start, entry, outgoing):
    """All verification since routing changed consumes the same monotonic deadline."""
    status = root / "state" / (slot + ".status")
    deadline = start + DRAIN
    # An old worker may still be reading headers, with no registration in the app yet.
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            if outgoing.isdisjoint(entry_workers(entry, timeout=min(remaining, 5))):
                atomic(root / "control" / slot, "pause", 0o644)
                break
        except subprocess.TimeoutExpired:
            pass
        time.sleep(max(0, min(0.5, deadline - time.monotonic())))
    timed_out = True
    while (remaining := deadline - time.monotonic()) > 0:
        if status.read_text() in ("pause:1:0", "pause:0:0"):
            timed_out = False
            break
        time.sleep(min(0.1, remaining))
    elapsed = time.monotonic() - start
    atomic(root / "control" / slot, "finish", 0o644)
    try:
        code = command("wait", container, timeout=max(0.1, start + LIMIT - time.monotonic()))
    except subprocess.TimeoutExpired:
        command("kill", container)
        raise RuntimeError("Slot exceeded absolute shutdown budget") from None
    if code.strip() != b"0" or inspect(container)["State"]["Running"]:
        raise RuntimeError("Unconfirmed slot shutdown")
    return {"drain_seconds": round(elapsed, 3), "drain_expired": timed_out,
            "shutdown_seconds": round(time.monotonic() - start, 3)}


class Rotation:
    def __init__(self, worker):
        self.w = worker
        self.profile = worker.entry_profile
        self.root = worker.compose.parent / ROOT
        self.record = self.root / "deployment.json"
        self.config = self.root / "entry" / "nginx.conf"
        self.old = worker.rotation["source"]
        self.slot = worker.rotation["target"]
        self.target = slot_profile(self.profile, self.slot)
        self.next_id = None
        self.touched = self.routing = self.finishing = False
        self.previous = None
        self.entry = None
        self.installed = None

    def validate(self):
        w = self.w
        if (w.upgrade or w.disable_ipv6 or (not self.old and w.skip_backup)
                or self.root.is_symlink() or self.record.is_symlink()):
            raise RuntimeError("Unsupported handoff transition")
        entry = inspect(self.profile["container"])
        record = json.loads(self.record.read_text()) if self.record.exists() else None
        if not w.rotation or plan(self.profile, entry, record) != w.rotation:
            raise RuntimeError("Stale deployment generation")
        if self.entry and not unchanged(self.entry, entry):
            raise RuntimeError("Entry restarted during preparation")
        self.entry = entry
        self.identity = entry_identity(entry)
        self.check_source()
        if self.old:
            if (w.old["Id"] != record["application"] or w.old["Image"] != record["image"]
                    or self.identity != record["identity"]
                    or self.config.read_text() != route(self.profile, self.old)
                    or (self.root / "control" / self.old).read_text() != "live"
                    or (self.root / "state" / (self.old + ".status")).read_text() != "live:1:0"
                    or not probe(self.profile["container"], self.old)):
                raise RuntimeError("Active application or entry drifted")
            self.previous = record
        if command("ps", "-aq", "--filter", "name=^/" + re.escape(self.target["container"]) + "$").strip():
            raise RuntimeError("Target slot is occupied")
        if hasattr(w, "protected"):
            self.verify_dependencies()

    def check_source(self):
        before = self.w.old
        if not unchanged(before, inspect(self.w.profile["container"])):
            raise RuntimeError("Active application changed during handoff")

    def check_entry(self):
        entry = inspect(self.profile["container"])
        if (entry["Config"]["Labels"].get(ROLE) != "entry" or entry_identity(entry) != self.identity
                or (self.old and not unchanged(self.entry, entry))):
            raise RuntimeError("Entry identity or network changed during handoff")
        return entry

    def verify_dependencies(self):
        for name, before in self.w.protected.items():
            after = inspect(name)
            if (after["Id"], after["State"]["StartedAt"]) != (before["Id"], before["State"]["StartedAt"]):
                raise RuntimeError("Protected service changed")
        if any(fingerprint(path) != value for path, value in self.w.configs.items()):
            raise RuntimeError("Configuration changed")

    def save(self, phase):
        atomic(self.record, json.dumps({**self.w.rotation, "phase": phase,
                                        "identity": self.identity, "new_image": self.w.new_image,
                                        "candidate": self.next_id}))

    def control(self, slot, mode, expected=None):
        atomic(self.root / "control" / slot, mode, 0o644)
        if expected:
            until = time.monotonic() + 10
            status = self.root / "state" / (slot + ".status")
            while time.monotonic() < until:
                if status.is_file() and status.read_text() == expected:
                    return
                time.sleep(0.1)
            raise RuntimeError("Handoff acknowledgement missing")

    def configure_entry(self, slot):
        atomic(self.config, route(self.profile, slot), 0o644)
        args = ("exec", self.profile["container"], "/usr/sbin/nginx", "-e", "stderr", "-c", ENTRY_CONFIG)
        command(*args, "-t")
        started = time.monotonic()
        command(*args, "-s", "reload")
        return started

    def up(self, service, *, create=False):
        result = self.w.compose_run("up", "--no-start" if create else "-d",
                                    "--no-deps", "--no-build", "--pull", "never", service)
        (self.w.backup / ("start-" + service + ".log")).write_bytes(result.stdout)
        if result.returncode:
            raise RuntimeError("Slot start failed")

    def prepare_files(self):
        for directory in (self.root, self.root / "entry", self.root / "control",
                          self.root / "state", self.root / self.slot, self.root / self.slot / "logs"):
            if directory.is_symlink():
                raise RuntimeError("Unexpected handoff directory")
            directory.mkdir(exist_ok=True, mode=0o700)
        for name in ("entry", "control"):
            (self.root / name).chmod(0o755)
        for path in (self.root / "state", self.root / self.slot / "logs"):
            os.chown(path, 10001, 10001)
        (self.root / "state" / (self.slot + ".status")).unlink(missing_ok=True)
        self.control(self.slot, "standby" if self.old else "live")

    def prepare_proxy(self):
        mounts = {m["Destination"]: Path(m["Source"]) for m in self.w.old["Mounts"] if m["Type"] == "bind"}
        source = mounts[DATA + "/mihomo"] if self.old else mounts[DATA] / "mihomo"
        destination = self.root / self.slot / "mihomo"
        if ((self.old and source != self.root / self.old / "mihomo")
                or source.is_symlink() or destination.is_symlink()
                or any(p.is_symlink() for p in source.rglob("*"))):
            raise RuntimeError("Unexpected proxy directory layout")
        self.settings = source / "settings.json"
        self.proxy_digest = fingerprint(self.settings)
        if destination.exists():
            if destination.is_mount() or not (destination.parent / ".managed").is_file():
                raise RuntimeError("Unexpected inactive proxy state")
            if self.w.skip_backup:
                shutil.rmtree(destination)
            else:
                os.replace(destination, self.w.backup / "previous-inactive-mihomo")
        atomic(destination.parent / ".managed", self.slot)
        if source.exists():
            shutil.copytree(source, destination)
        else:
            destination.mkdir()
        for path in [destination, *destination.rglob("*")]:
            os.chown(path, 10001, 10001)
        if fingerprint(destination / "settings.json") != self.proxy_digest:
            raise RuntimeError("Proxy configuration changed during copy")

    def check_entry_config(self):
        with tempfile.TemporaryDirectory(dir=self.w.backup) as temporary:
            directory = Path(temporary)
            directory.chmod(0o755)
            for maintenance in ([False] if self.old else [True, False]):
                atomic(directory / "nginx.conf", route(self.profile, self.slot, maintenance=maintenance), 0o644)
                command("run", "--pull=never", "--rm", "--network=none", "--cap-drop=ALL",
                        "--security-opt=no-new-privileges", "--read-only", "--user=10001:10001",
                        "--tmpfs=/tmp:size=64m,mode=1777", "-v", f"{directory}:/run/cpr-entry:ro",
                        "--entrypoint=/usr/sbin/nginx", self.w.new_image,
                        "-e", "stderr", "-c", ENTRY_CONFIG, "-t", timeout=30)

    def check_candidate(self):
        app = inspect(self.target["container"])
        labels = app["Config"]["Labels"]
        networks = app["NetworkSettings"]["Networks"]
        original = self.w.old["NetworkSettings"]["Networks"]
        mounts = {m["Destination"]: m["Source"] for m in app["Mounts"]}
        old = {m["Destination"]: m["Source"] for m in self.w.old["Mounts"]}
        if (app["Id"] != self.next_id or app["Image"] != self.w.new_image
                or not app["State"]["Running"] or app["RestartCount"]
                or labels.get(ROLE) != self.slot or labels.get(VERSION) != "1"
                or labels.get("com.docker.compose.project") != self.w.project
                or labels.get("com.docker.compose.service") != self.target["service"]
                or set(networks) != set(original)
                or any(n["NetworkID"] != original[k]["NetworkID"]
                       or n.get("GwPriority", 0) != original[k].get("GwPriority", 0)
                       or self.profile["service"] in (n.get("Aliases") or [])
                       for k, n in networks.items())
                or mounts.get(DATA) != old[DATA]
                or mounts.get(DATA + "/mihomo") != str(self.root / self.slot / "mihomo")
                or mounts.get("/run/cpr-state") != str(self.root / "state")
                or mounts.get("/run/cpr-control") != str(self.root / "control")
                or (self.old and not (self.root / "state/charges/.ready").is_file())
                or not probe(self.target["container"], self.slot)):
            raise RuntimeError("Candidate failed verification")
        return app

    def start(self, result):
        w = self.w
        result.update(strategy=w.rotation["mode"], from_slot=self.old, to_slot=self.slot,
                      generation=w.rotation["generation"] + 1)
        self.prepare_files()
        w.check_unchanged()
        self.save("starting")
        self.touched = True
        if not self.old:
            # Reserve the address without exposing the first slot before its egress checks.
            atomic(self.config, route(self.profile, self.slot, maintenance=True), 0o644)
            print("First enrollment: releasing the legacy application address.", flush=True)
            command("stop", w.old["Id"], timeout=180)
        else:
            self.control(self.old, "mirror", "mirror:1:0")
        self.prepare_proxy()
        if fingerprint(w.compose) != w.compose_digest:
            raise RuntimeError("Configuration drift before candidate start")
        if w.skip_backup:
            self.original = w.compose.read_text()
        self.installed = fingerprint(w.pending)
        os.replace(w.pending, w.compose)
        if not self.old:
            # Reserve the legacy fixed address before Docker allocates dynamic slot addresses.
            self.up(self.profile["service"])
            egress_check.verify_network_policy(self.profile, self.check_entry())
        self.up(self.target["service"], create=True)
        self.next_id = inspect(self.target["container"])["Id"]
        self.save("warming")
        if self.old:
            command("update", "--restart=no", self.next_id)
        command("start", self.next_id, timeout=30)
        if self.old:
            self.wait_standby()
        else:
            await_probe(self.next_id, self.slot, 90)
        current = self.check_candidate()
        result["egress_after"] = egress_check.verify(self.target, current, w.protected)
        self.verify_dependencies()
        if fingerprint(self.settings) != self.proxy_digest or fingerprint(w.compose) != self.installed:
            raise RuntimeError("Configuration or application drift during warmup")
        self.check_entry()
        if self.old:
            self.check_source()
            self.check_candidate()
            self.outgoing = entry_workers(self.profile["container"])
        self.save("switching")
        self.routing = True
        if self.old:
            command("update", "--restart=unless-stopped", self.next_id)
        self.started = self.configure_entry(self.slot)
        await_probe(self.profile["container"], self.slot, 15)
        if self.old:
            # After a host restart the selected slot may claim the lock even if
            # its predecessor was paused just before the controller disappeared.
            self.control(self.slot, "live")
            self.control(self.old, "retire")
        self.save("verifying")
        return current

    def wait_standby(self):
        until = time.monotonic() + 90
        status = self.root / "state" / (self.slot + ".status")
        while time.monotonic() < until:
            if status.exists() and status.read_text() == "standby:0:0":
                self.control(self.slot, "accept", "accept:0:0")
                await_probe(self.next_id, self.slot, 15)
                return
            if not inspect(self.next_id)["State"]["Running"]:
                break
            time.sleep(0.25)
        raise RuntimeError("Standby did not warm up")

    def complete(self, result):
        w = self.w
        entry = self.check_entry()
        self.check_candidate()
        self.verify_dependencies()
        if (not probe(entry["Id"], self.slot) or fingerprint(w.compose) != self.installed
                or self.config.read_text() != route(self.profile, self.slot)
                or (self.old and entry["Id"] != w.rotation["entry"])):
            raise RuntimeError("Entry or deployment changed during verification")
        egress_check.verify_network_policy(self.profile, entry)
        if self.old:
            self.check_source()
            self.save("retiring")
            self.finishing = True
            command("update", "--restart=no", w.old["Id"])
            result.update(drain(self.root, self.old, w.old["Id"], self.started, entry["Id"], self.outgoing))
        self.control(self.slot, "live", "live:1:0")
        self.check_candidate()
        self.verify_dependencies()
        if self.check_entry()["Id"] != entry["Id"] or not probe(entry["Id"], self.slot):
            raise RuntimeError("Entry lost its selected slot")
        if self.old:
            command("rm", w.old["Id"])
        atomic(self.record, json.dumps({"phase": "stable", "active": self.slot,
                                       "generation": result["generation"], "image": w.new_image,
                                       "application": self.next_id, "entry": entry["Id"],
                                       "identity": self.identity}))

    def recover(self, result):
        from rollout import atomic_copy
        w = self.w
        if not self.touched:
            return "not_switched"
        if self.finishing or (self.routing and w.skip_backup):
            return "manual_recovery_required"
        if self.old and self.routing:
            self.check_source()
            self.check_entry()
            self.control(self.old, "mirror", "mirror:1:0")
            await_probe(w.old["Id"], self.old, 10)
            # Workers from the original slot can keep completing its requests.
            outgoing = entry_workers(self.profile["container"]) - self.outgoing
            started = self.configure_entry(self.old)
            await_probe(self.profile["container"], self.old, 10)
            self.control(self.slot, "retire")
            command("update", "--restart=no", self.next_id)
            result["reverse"] = drain(self.root, self.slot, self.next_id, started,
                                      self.profile["container"], outgoing)
        elif self.next_id and inspect(self.next_id)["State"]["Running"]:
            command("stop", self.next_id, timeout=190)
        if self.next_id:
            command("rm", self.next_id)
        if self.old:
            self.control(self.old, "live", "live:1:0")
        if fingerprint(w.compose) != (self.installed or w.compose_digest):
            raise RuntimeError("Refusing to overwrite concurrent edits")
        if self.installed and w.skip_backup:
            # No route changed; discard the speculative Compose edit without an on-disk backup.
            stat = w.compose.stat()
            atomic(w.compose, self.original, stat.st_mode & 0o777)
            os.chown(w.compose, stat.st_uid, stat.st_gid)
        elif not w.skip_backup:
            atomic_copy(w.backup / "rollback.yaml", w.compose)
        if self.old:
            atomic(self.record, json.dumps(self.previous))
        else:
            w.up("rollback.log")
            self.record.unlink()
        restored = w.ready(w.old_image)
        result["egress_rollback"] = egress_check.verify(w.profile, restored, w.protected)
        return "rolled_back" if self.routing or not self.old else "not_switched"
