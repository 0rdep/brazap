"""Manual Linux benchmark. Pass one or more Brazap binaries in comparison order."""

import argparse
import hashlib
import json
import os
import shutil
import signal
import socket
import sqlite3
import statistics
import subprocess
import tempfile
import time
import zlib
from contextlib import closing, contextmanager
from pathlib import Path

CHAT = "120363000000001@g.us"
EXPAND = """
CREATE TEMP TABLE extra AS
WITH RECURSIVE q(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM q WHERE i<200000)
SELECT i, printf('300000%06d@g.us',(i-1)%2000) jid,
       printf('fake-%08d',i) mid, 1700000000+i ts FROM q;
INSERT INTO brazap_chats SELECT 1,jid,'Team '||i,'',ts,0 FROM extra WHERE i<=2000;
INSERT INTO brazap_messages
SELECT 1,t.jid,m.sender,t.mid,t.ts,m.status,
       json_set(m.payload,'$.chat',t.jid,'$.id',t.mid,'$.timestamp',t.ts),
       m.encoded,m.metadata
FROM extra t CROSS JOIN (SELECT * FROM brazap_messages WHERE id='demo-history-0' LIMIT 1) m;
INSERT INTO brazap_message_search
SELECT account,chat,sender,id,lower(json_extract(payload,'$.text'))
FROM brazap_messages WHERE id LIKE 'fake-%';
INSERT INTO brazap_identity_links VALUES (1,'99112233','12025550107',1);
INSERT INTO brazap_chat_locks VALUES (1,'300000000008@g.us',1,1);
"""


def launch(binary, profile, *args, **streams):
    env = {k: v for k, v in os.environ.items() if not k.startswith("BRAZAP_")}
    env.update(BRAZAP_DATA_DIR=str(profile), BRAZAP_MCP="0")
    return subprocess.Popen(
        [binary, "--demo", "--data-dir", profile, *args], env=env, **streams
    )


def stop(proc, sig):
    proc.send_signal(sig)
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


@contextmanager
def service(binary, profile, mode="--headless"):
    info = profile / "instance.json"
    info.unlink(missing_ok=True)
    proc = launch(binary, profile, mode)
    try:
        deadline = time.monotonic() + 30
        while not info.exists() or not info.stat().st_size:
            if proc.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError(f"Could not start {binary}")
            time.sleep(0.025)
        time.sleep(0.25)
        yield json.loads(info.read_text())
    finally:
        stop(proc, signal.SIGINT)


def measure(info, method, **params):
    message = dict(jsonrpc="2.0", id=1, method="brazap/" + method, params=params)
    frame = json.dumps(dict(token=info["token"], message=message), separators=(",", ":"))
    data = frame.encode() + b"\n"
    host, port = info["address"].split(":")
    if host != "127.0.0.1":
        raise ValueError("Expected loopback")
    times = []
    for _ in range(13):
        start = time.perf_counter_ns()
        with socket.create_connection((host, int(port)), timeout=30) as stream:
            stream.sendall(data)
            with stream.makefile("rb") as reader:
                reply = reader.readline()
        times.append((time.perf_counter_ns() - start) / 1e6)
    result = json.loads(reply)
    if "error" in result:
        raise RuntimeError(result["error"])
    print(
        method, params, f"{statistics.median(times[2:]):.3f} ms",
        len(data) + len(reply), "B", hashlib.sha256(reply).hexdigest()[:16],
    )


def add_statuses(db, indices):
    with db:
        db.executemany(
            """INSERT INTO brazap_messages
               SELECT 1,chat,sender,:id,:ts,status,json_set(payload,'$.timestamp',:ts,'$.id',:id),
                      encoded,metadata FROM brazap_messages WHERE id='demo-status-0'""",
            (
                dict(id=hashlib.sha256(str(i).encode()).hexdigest()[:32], ts=1900000000 + i)
                for i in indices
            ),
        )


def sync(bridge):
    bridge.stdin.write(b'{"method":"brazap/sync","params":{"force":true}}\n')
    bridge.stdin.flush()
    line = bridge.stdout.readline()
    header = json.loads(line)
    if "zlib" in header:
        data = bridge.stdout.read(header["zlib"])
        return len(line) + len(data), json.loads(zlib.decompress(data))["snapshot"]
    return len(line), header["result"]["snapshot"]


def desktop(binary, root, index):
    profile = root / f"desktop-{index}"
    shutil.copytree(root / "scale", profile)
    # Open a text-only group to avoid starting voice transcription.
    proc = launch(binary, profile, "--open-chat", "300000000119@g.us")
    print(binary, "desktop PID", proc.pid, flush=True)
    tasks = Path(f"/proc/{proc.pid}")

    def counters():
        stat = (tasks / "stat").read_text().rsplit(")", 1)[1].split()
        return int(stat[11]) + int(stat[12]), int((tasks / "io").read_text().split()[1])

    try:
        time.sleep(6)
        start, read = counters()
        rss = []
        for _ in range(32):
            time.sleep(1)
            status = (tasks / "status").read_text().splitlines()
            rss.append(next(int(s.split()[1]) for s in status if s.startswith("VmRSS:")))
        end, total = counters()
        print(
            "idle 32 s, CPU (s)", (end - start) / os.sysconf("SC_CLK_TCK"),
            "median RSS (KiB)", statistics.median(rss), "rchar (B)", total - read,
        )
    finally:
        stop(proc, signal.SIGTERM)


def run(binary, root, index):
    print(binary, flush=True)
    seed = root / f"seed-{index}"
    seed.mkdir()
    with service(binary, seed), closing(sqlite3.connect(seed / "brazap.db")) as db:
        sizes = db.execute(
            """SELECT count(*),sum(length(cast(payload AS blob))),sum(length(encoded)),
                      sum(length(cast(metadata AS blob))) FROM brazap_messages"""
        ).fetchone()
        print("rows, payload, encoded, metadata (B)", sizes)
        if db.execute("SELECT sqlite_compileoption_used('ENABLE_DBSTAT_VTAB')").fetchone()[0]:
            print("brazap_messages pages (B)", db.execute(
                "SELECT sum(pgsize) FROM dbstat WHERE name='brazap_messages'"
            ).fetchone()[0])
    if index == 0:
        shutil.copytree(seed, root / "scale")
        with closing(sqlite3.connect(root / "scale/brazap.db")) as db:
            db.executescript(EXPAND)
    # All binaries read the same messages, timestamps and stored projections.
    scale = root / f"scale-{index}"
    shutil.copytree(root / "scale", scale)
    with service(binary, scale) as info:
        for query in ("zx", "no", "design", "uncommon"):
            measure(info, "call", name="search", arguments=dict(query=query, chat=CHAT))
        measure(info, "call", name="get_status", arguments={})
        measure(info, "desktop", pid=os.getpid(), chat=CHAT, focused=True)
        measure(info, "snapshot", chat=CHAT)
    remote = root / f"remote-{index}"
    shutil.copytree(root / "seed-0", remote)
    with service(binary, remote, "--server"), closing(sqlite3.connect(remote / "brazap.db")) as db:
        add_statuses(db, range(500))
        with launch(binary, remote, "--bridge", stdin=subprocess.PIPE, stdout=subprocess.PIPE) as bridge:
            print("bridge", json.loads(bridge.stdout.readline()))
            size, initial = sync(bridge)
            old = initial["fields"]["statuses"]
            add_statuses(db, [500])
            size2, change = sync(bridge)
            delta = change["lists"]["statuses"]
            rows = [old[i] if isinstance(i, int) else i for i in delta]
            digest = hashlib.sha256(json.dumps(rows, sort_keys=True).encode()).hexdigest()
            print(
                "full / shifted (B)", size, size2, "reused",
                sum(isinstance(i, int) for i in delta), "reconstructed", digest[:16],
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", nargs="+", type=Path)
    parser.add_argument("--desktop", nargs="+", type=Path, help="Also sample these UI binaries")
    parser.add_argument("--keep", type=Path, help="Keep demo profiles in this new directory")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        if args.keep:
            root = args.keep.resolve()
            root.mkdir(mode=0o700)
        for index, binary in enumerate(args.binaries):
            run(binary.resolve(), root, index)
        for index, binary in enumerate(args.desktop or []):
            desktop(binary.resolve(), root, index)
