# hermes-ensure

Idempotent supervisor for a handful of local helper services and one SSH port-forward. Rust port (std only,
no crates) of two small Bash scripts.

```
hermes-ensure ensure     # was ensure-services.sh: run from cron/boot; starts whatever is not answering
hermes-ensure keeper     # was ollama-tunnel-keeper.sh: keep `ssh -L 127.0.0.1:11535:localhost:11434 mail` alive
```

`ensure`: for each of three local helpers (ports 31520, 31521, 31522; paths `/ovh/v1/models`, `/health`, `/health`)
that does not answer an HTTP GET within 3 s, start it detached (`setsid`, HUP/INT/QUIT ignored, stdio to
/dev/null, `nice -n 10`); always start the tunnel keeper (it exits at once if one already runs); start the job
worker (`nice -n 15`, output appended to `logs/worker.log`) only when `bin/hjob-worker.sh` is executable and
nobody holds `jobs/.worker.lock`.

`keeper`: one instance (flock on `logs/.tunnel-keeper.lock`); every 30 s GET `http://127.0.0.1:11535/api/tags`;
when it fails: kill old `ssh .*-L 127.0.0.1:11535:localhost:11434`, wait 1 s, log, start ssh, wait 8 s, log
`tunnel up` or `start failed, backoff 60s` and wait 60 s. Log: `logs/ollama-tunnel.log`.

The defaults reproduce the Bash. Overrides: `HERMES_BOX` (`/workspace/hermes-box`), `HERMES_ENSURE_PORTS`,
`HERMES_TUNNEL_PORT`, `HERMES_KEEPER_SCALE` (multiplies the keeper sleeps), and whitespace-separated replacement
commands `HERMES_ENSURE_PROXY_CMD`, `_THROTTLE_CMD`, `_SHIM_CMD`, `_KEEPER_CMD`, `_WORKER_CMD` (for example
`HERMES_ENSURE_KEEPER_CMD="hermes-ensure keeper"`, `HERMES_ENSURE_THROTTLE_CMD="research-throttle ovh"`,
`HERMES_ENSURE_SHIM_CMD="research-throttle shim"`).

## Tests

`cargo test --release` (about 2 minutes; needs python3 and flock(1)). Stubs replace python3, the keeper, the
worker and ssh, random ports replace the real ones, and nothing real is started. 10 `ensure` scenarios (none, all,
some helpers up; a helper that accepts but never answers; worker lock held; worker not executable; missing
`logs` or `jobs` directory) and 5 `keeper` scenarios (tunnel up, start ok, start fails with back-off, restart
after the tunnel drops, lock held) run on the original Bash (`tests/golden/*.bash`, the production scripts with
only base dir, ports and sleeps made overridable) and on this build. Compared: exit codes, the stubs' argv, nice
value, session leadership, stdio redirections and ignored-signal mask, worker log, lock files, the keeper log
(timestamps normalised) and the ssh invocations (`tests/golden/golden.json`, regenerate with `gen.py`).

Known differences: error text of failed redirections (Bash prints its own) is not reproduced; the health check is
a small built-in HTTP/1.1 GET instead of `curl` (any HTTP response counts as up).

Rust 1.89, Linux. MIT licence.
