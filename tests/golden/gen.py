#!/usr/bin/env python3
"""Side-by-side scenarios for hermes-ensure against the original Bash (ensure-services.bash and keeper.bash:
the production scripts with only base dir, ports and keeper sleeps made overridable).
  gen.py                 write golden.json from the Bash
  gen.py --check BINARY  run BINARY's `ensure` / `keeper` and compare with golden.json
Stubs stand in for python3, the keeper, the worker and ssh; nothing real is started and the real ports are not touched."""
import json, os, re, shutil, signal, socket, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer
HERE = os.path.dirname(os.path.abspath(__file__))
REC = r'''rec() { n=$1; shift; { echo "argv: $*"; echo "nice: $(nice)"; sid=$(ps -o sid= -p $$ | tr -d ' ');
  [ "$sid" = "$$" ] && echo "session_leader: yes" || echo "session_leader: no"; echo "fd0: $(readlink /proc/$$/fd/0)";
  echo "fd1: $(readlink /proc/$$/fd/1 | sed "s#$HERMES_BOX#<H>#")"; echo "fd2: $(readlink /proc/$$/fd/2 | sed "s#$HERMES_BOX#<H>#")";
  grep SigIgn /proc/$$/status; } > "$HERMES_BOX/rec/$n.txt"; }
'''
def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p
class H(BaseHTTPRequestHandler):
    def do_GET(self): self.send_response(200); self.send_header("Content-Length", "2"); self.end_headers(); self.wfile.write(b"ok")
    def log_message(self, *a): pass
class Hang(BaseHTTPRequestHandler):
    def do_GET(self): time.sleep(5)
    def log_message(self, *a): pass
def serve(port, kind="ok"):
    srv = HTTPServer(("127.0.0.1", port), H if kind == "ok" else Hang); srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start(); return srv
def mk_fixture(sc):
    d = tempfile.mkdtemp(prefix="hens-"); hb = f"{d}/H"
    for x in ("bin", "rec", "logs", "jobs", "stubs"): os.makedirs(f"{hb}/{x}")
    if sc.get("no_logs"): os.rmdir(f"{hb}/logs")
    if sc.get("no_jobs"): os.rmdir(f"{hb}/jobs")
    def w(path, body, mode=0o755): open(path, "w").write(body); os.chmod(path, mode)
    w(f"{hb}/stubs/python3", "#!/bin/sh\n" + REC + 'rec "$(basename "$1")" "$@"\n')
    w(f"{hb}/bin/ollama-tunnel-keeper.sh", "#!/bin/sh\n" + REC + 'rec keeper "$@"\n')
    w(f"{hb}/bin/hjob-worker.sh", "#!/bin/sh\n" + REC + 'rec worker "$@"\necho w-out; echo w-err >&2\n', 0o644 if sc.get("worker_not_exec") else 0o755)
    w(f"{hb}/stubs/ssh", "#!/usr/bin/python3\n" + FAKE_SSH)
    return d, hb
FAKE_SSH = r'''import os, sys, time
from http.server import BaseHTTPRequestHandler, HTTPServer
hb = os.environ["HERMES_BOX"]
n = len(os.listdir(hb + "/rec"))
open(f"{hb}/rec/ssh.{n}.txt", "w").write("argv: " + " ".join(sys.argv[1:]) + "\n")
if os.environ.get("FAKE_SSH_MODE") != "ok":
    print("ssh: fake failure", file=sys.stderr); sys.exit(255)
port = int([a for a in sys.argv if a.startswith("127.0.0.1:")][0].split(":")[1])
class H(BaseHTTPRequestHandler):
    def do_GET(self): self.send_response(200); self.send_header("Content-Length", "2"); self.end_headers(); self.wfile.write(b"ok")
    def log_message(self, *a): pass
print("ssh: fake tunnel listening")
sys.stdout.flush()
HTTPServer(("127.0.0.1", port), H).serve_forever()
'''
def kill_tree(d):
    for p in os.listdir("/proc"):
        if p.isdigit() and int(p) != os.getpid():
            try:
                if d.encode() in open(f"/proc/{p}/cmdline", "rb").read(): os.kill(int(p), signal.SIGKILL)
            except Exception: pass
def norm(s, d):
    s = s.replace(d, "<D>"); s = re.sub(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d", "<TS>", s)
    return s
def run_ensure(binary, sc):
    d, hb = mk_fixture(sc); ports = [free_port() for _ in range(3)]; srvs = []
    for i, kind in enumerate(sc.get("up", [None, None, None])):
        if kind: srvs.append(serve(ports[i], kind))
    holder = None
    if sc.get("worker_locked"):
        holder = subprocess.Popen(["flock", "-x", f"{hb}/jobs/.worker.lock", "sleep", "4"]); time.sleep(0.4)
    env = dict(os.environ, HERMES_BOX=hb, HERMES_ENSURE_PORTS=",".join(map(str, ports)), PATH=f"{hb}/stubs:" + os.environ["PATH"],
               P0=str(ports[0]), P1=str(ports[1]), P2=str(ports[2]))
    argv = [binary] + ([] if binary.endswith(".bash") else ["ensure"])
    t0 = time.time()
    p = subprocess.run(argv, env=env, capture_output=True, text=True, stdin=subprocess.DEVNULL)
    time.sleep(1.5)
    res = {"rc": p.returncode, "stdout": p.stdout, "slow": time.time() - t0 > 2.5,
           "rec": {f: norm(open(f"{hb}/rec/{f}").read(), d) for f in sorted(os.listdir(f"{hb}/rec"))}}
    wl = f"{hb}/logs/worker.log"
    res["worker_log"] = open(wl).read() if os.path.exists(wl) else None
    res["lock_files"] = sorted(os.listdir(f"{hb}/jobs")) if os.path.isdir(f"{hb}/jobs") else None
    if holder: holder.kill()
    kill_tree(d); shutil.rmtree(d, ignore_errors=True)
    return res
def run_keeper(binary, sc):
    d, hb = mk_fixture(sc); tp = free_port(); scale = 0.05
    env = dict(os.environ, HERMES_BOX=hb, HERMES_TUNNEL_PORT=str(tp), TP=str(tp), HERMES_KEEPER_SCALE=str(scale),
               S1=str(1 * scale), S8=str(8 * scale), S30=str(30 * scale), S60=str(60 * scale),
               PATH=f"{hb}/stubs:" + os.environ["PATH"], FAKE_SSH_MODE=sc.get("ssh", "fail"))
    pre = serve(tp) if sc.get("tunnel_up") else None
    holder = None
    if sc.get("locked"):
        holder = subprocess.Popen(["flock", "-x", f"{hb}/logs/.tunnel-keeper.lock", "sleep", "3"]); time.sleep(0.4)
    argv = [binary] + (["keeper"] if not binary.endswith(".bash") else [])
    p = subprocess.Popen(argv, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, stdin=subprocess.DEVNULL)
    t0 = time.time(); killed = False
    while time.time() - t0 < sc["run_s"]:
        if p.poll() is not None: break
        if sc.get("kill_ssh_at") and time.time() - t0 > sc["kill_ssh_at"] and not killed:
            killed = True
            for q in os.listdir("/proc"):
                if q.isdigit():
                    try:
                        if f"{hb}/stubs/ssh".encode() in open(f"/proc/{q}/cmdline", "rb").read(): os.kill(int(q), signal.SIGKILL)
                    except Exception: pass
        time.sleep(0.02)
    exited = p.poll() is not None
    if not exited: p.terminate()
    out, err = p.communicate(timeout=10)
    log = f"{hb}/logs/ollama-tunnel.log"
    res = {"exited_early": exited, "rc": p.returncode if exited else "running", "stdout": out,
           "log": [norm(l, d) for l in open(log).read().splitlines()] if os.path.exists(log) else [],
           "ssh_calls": sorted(norm(open(f"{hb}/rec/{f}").read(), d).replace(str(tp), "<TP>") for f in os.listdir(f"{hb}/rec"))}
    if pre: pre.shutdown()
    if holder: holder.kill()
    kill_tree(d); shutil.rmtree(d, ignore_errors=True)
    return res
def all_results(ens_bin, kee_bin):
    scs = json.load(open(f"{HERE}/scenarios.json")); out = {}
    for s in scs["ensure"]: out["ensure:" + s["name"]] = run_ensure(ens_bin, s)
    for s in scs["keeper"]: out["keeper:" + s["name"]] = run_keeper(kee_bin, s)
    return out
if __name__ == "__main__":
    if "--check" in sys.argv:
        b = sys.argv[sys.argv.index("--check") + 1]; g = json.load(open(f"{HERE}/golden.json")); r = all_results(b, b); bad = 0
        for k in g:
            if g[k] != r[k]: bad += 1; print("MISMATCH", k); print(" want", json.dumps(g[k])); print(" got ", json.dumps(r[k]))
        print(f"{len(g) - bad}/{len(g)} scenarios identical"); sys.exit(1 if bad else 0)
    g = all_results(f"{HERE}/ensure-services.bash", f"{HERE}/keeper.bash")
    json.dump(g, open(f"{HERE}/golden.json", "w"), indent=1, sort_keys=True); print(len(g), "scenarios")
