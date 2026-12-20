"""Version guard of the bot comparisons: Soulshale, the Vanilla reference and the bots all run the
Minecraft version Soulshale is pinned to (its data/vanilla/version.toml), so no comparison crosses
versions unnoticed.

  versions.py pin <soulshale binary> <cache dir>
      The version.toml of the binary's commit (from its `--version` line), fetched from
      $SOULSHALE_PIN_URL ({commit} is replaced; default: the Soulshale repository) into the cache;
      prints its path. $SOULSHALE_PIN names a version.toml to use instead. A short commit the
      repository does not resolve (its prefix is shared by another object) is looked up among the
      newest commits of its branches.
  versions.py jar <version.toml> <cache dir>
      The pinned Vanilla server jar in the cache (downloaded once, SHA-1 checked); prints its
      path, so the reference follows a new pin by itself.
  versions.py check [--pin <version.toml>] [--reachable-only] [--protocol <name>=<n>]...
                    <name>=<host>:<port>...
      Status-pings the servers: all of them and every given protocol (the bots': `soulbot
      protocol`) must speak the same protocol, with --pin the pinned one, and every server's
      version name must be the pinned id ("26.4", "Paper 26.4"). A server that does not answer
      is a mismatch too, with --reachable-only (a server that may be frozen) it is left out.
Each mismatch is printed as a line `version mismatch: ...`; the exit status is then 1. When the
versions cannot be found out at all (a pin or jar that cannot be fetched), one line
`version check failed: ...` is printed instead, also with exit status 1.
"""
import hashlib
import json
import os
import re
import socket
import struct
import subprocess
import sys
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

PIN_URL = "https://raw.githubusercontent.com/hthoene/soulshale/{commit}/data/vanilla/version.toml"
COMMITS_URL = "https://api.github.com/repos/hthoene/soulshale/commits?sha={branch}&per_page=100"
BRANCHES = ("dev", "main")


class Mismatch(Exception):
    pass


class CheckFailed(Exception):
    pass


def varint(n):
    out = b""
    n &= 0xFFFFFFFF
    while True:
        b, n = n & 0x7F, n >> 7
        out += bytes([b | (0x80 if n else 0)])
        if not n:
            return out


def read_varint(s):
    n = shift = 0
    while shift < 35:
        b = s.recv(1)
        if not b:
            raise OSError("connection closed")
        n |= (b[0] & 0x7F) << shift
        shift += 7
        if not b[0] & 0x80:
            return n
    raise OSError("bad varint")


def ping(address, timeout=10):
    """The `version` of a server's status response: {"name": ..., "protocol": ...}."""
    host, port = address.rsplit(":", 1)
    with socket.create_connection((host, int(port)), timeout) as s:
        handshake = varint(0) + varint(-1) + varint(len(host)) + host.encode() + struct.pack(">H", int(port)) + varint(1)
        s.sendall(varint(len(handshake)) + handshake + varint(1) + varint(0))
        read_varint(s)
        read_varint(s)
        n = read_varint(s)
        data = b""
        while len(data) < n:
            chunk = s.recv(n - len(data))
            if not chunk:
                raise OSError("connection closed")
            data += chunk
    return json.loads(data)["version"]


def mismatches(pin, servers, protocols):
    """`servers`: name -> status version (or an error text); `protocols`: name -> protocol."""
    out = []
    speaks = dict(protocols)
    for name, version in servers.items():
        if isinstance(version, str):
            out.append(f"version mismatch: {name} did not answer the status ping ({version})")
            continue
        speaks[name] = version.get("protocol")
        label = str(version.get("name", ""))
        if pin and (label.split() or [""])[-1] != pin["id"]:
            out.append(f"version mismatch: {name} runs '{label}', the pin is Minecraft {pin['id']}")
    # Without a pin the first server (Soulshale) is the reference.
    first = next((v.get("protocol") for v in servers.values() if isinstance(v, dict)), None)
    expected = pin["protocol"] if pin else first
    for name, protocol in speaks.items():
        if protocol != expected:
            source = f"the pin (Minecraft {pin['id']})" if pin else f"{next(iter(servers))}"
            out.append(f"version mismatch: {name} speaks protocol {protocol}, {source} {expected}")
    return out


def binary_commit(binary):
    line = subprocess.run([binary, "--version"], capture_output=True, text=True, timeout=60).stdout
    m = re.search(r"\(Minecraft [^,)]+, ([0-9a-f]{7,40})\)", line)
    if not m:
        raise Mismatch(f"version mismatch: {binary} names no commit in '{line.strip()}', its pin is unknown")
    return m.group(1)


def fetch(url, target):
    tmp = target.with_suffix(target.suffix + ".part")
    with urllib.request.urlopen(url, timeout=300) as r, open(tmp, "wb") as f:
        while chunk := r.read(1 << 20):
            f.write(chunk)
    return tmp


def full_commit(short, commits_url=COMMITS_URL):
    """The full hash of a short commit among the newest commits of the branches, else None."""
    for branch in BRANCHES:
        with urllib.request.urlopen(commits_url.replace("{branch}", branch), timeout=60) as r:
            found = [c["sha"] for c in json.load(r) if c["sha"].startswith(short)]
        if found:
            return found[0]
    return None


def fetch_pin(commit, target, url=PIN_URL, commits_url=COMMITS_URL):
    """The version.toml of a commit; without commits_url a short commit is not looked up."""
    try:
        try:
            return fetch(url.replace("{commit}", commit), target)
        except urllib.error.HTTPError as e:
            # GitHub answers 404 for a short hash whose prefix another object shares.
            full = e.code == 404 and len(commit) < 40 and commits_url and full_commit(commit, commits_url)
            if not full:
                raise
            return fetch(url.replace("{commit}", full), target)
    except (OSError, ValueError, KeyError) as e:
        raise CheckFailed(f"version check failed: the pin of commit {commit} cannot be fetched from {url}: {e}")


def cmd_pin(binary, cache):
    if os.environ.get("SOULSHALE_PIN"):
        return os.environ["SOULSHALE_PIN"]
    commit = binary_commit(binary)
    target = Path(cache) / f"version-{commit}.toml"
    if not target.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
        url = os.environ.get("SOULSHALE_PIN_URL")
        tmp = fetch_pin(commit, target, url or PIN_URL, None if url else COMMITS_URL)
        tomllib.loads(tmp.read_text())
        tmp.replace(target)
    return str(target)


def cmd_jar(pin_file, cache):
    pin = tomllib.loads(Path(pin_file).read_text())
    sha1 = pin["server_jar_sha1"]
    target = Path(cache) / f"server-{pin['id']}-{sha1[:12]}.jar"
    if not target.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
        try:
            tmp = fetch(pin["server_jar_url"], target)
        except OSError as e:
            raise CheckFailed(f"version check failed: {pin['server_jar_url']} cannot be fetched: {e}")
        actual = hashlib.sha1(tmp.read_bytes()).hexdigest()
        if actual != sha1:
            tmp.unlink()
            raise Mismatch(f"version mismatch: {pin['server_jar_url']} has SHA-1 {actual}, the pin {sha1}")
        tmp.replace(target)
    return str(target)


def cmd_check(args):
    pin = None
    protocols = {}
    servers = {}
    reachable_only = False
    while args:
        arg = args.pop(0)
        if arg == "--pin":
            pin = tomllib.loads(Path(args.pop(0)).read_text())
        elif arg == "--reachable-only":
            reachable_only = True
        elif arg == "--protocol":
            name, value = args.pop(0).split("=", 1)
            protocols[name] = int(value) if value.strip().isdigit() else value.strip()
        else:
            name, address = arg.split("=", 1)
            try:
                servers[name] = ping(address)
            except (OSError, ValueError, KeyError) as e:
                servers[name] = str(e)
    if reachable_only:
        servers = {n: v for n, v in servers.items() if not isinstance(v, str)}
        if not servers and not (pin and protocols):
            return "versions: no server answered, not checked"
    found = mismatches(pin, servers, protocols)
    if found:
        raise Mismatch("\n".join(found))
    speaks = [f"{n} {v['name']} ({v['protocol']})" for n, v in servers.items()]
    speaks += [f"{n} protocol {p}" for n, p in protocols.items()]
    return "versions: " + ", ".join(speaks)


def main(argv):
    try:
        if len(argv) == 3 and argv[0] == "pin":
            print(cmd_pin(argv[1], argv[2]))
        elif len(argv) == 3 and argv[0] == "jar":
            print(cmd_jar(argv[1], argv[2]))
        elif argv and argv[0] == "check":
            print(cmd_check(argv[1:]))
        else:
            print(__doc__, file=sys.stderr)
            return 2
    except (Mismatch, CheckFailed) as e:
        print(e)
        return 1
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as e:
        print(f"version check failed: {e}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
