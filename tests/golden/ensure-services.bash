#!/usr/bin/env bash
# Idempotent: keep box Hermes helpers up (keyless proxy :31520, mail-Ollama tunnel :11535, hjob worker).
H=${HERMES_BOX:-/workspace/hermes-box}
up(){ curl -s -m 3 -o /dev/null "$1"; }
if ! up http://127.0.0.1:${P0}/ovh/v1/models; then (setsid nohup nice -n 10 python3 $H/bin/keyless-proxy.py >/dev/null 2>&1 &); fi
# Research-only OVH pacing proxy (t1043u). Health is local and does not call OVH.
if ! up http://127.0.0.1:${P1}/health; then (setsid nohup nice -n 10 python3 $H/bin/ovh-research-throttle.py >/dev/null 2>&1 &); fi
# DeepSeek reasoning_effort shim in front of the throttle (t1142u). Health is local.
if ! up http://127.0.0.1:${P2}/health; then (setsid nohup nice -n 10 python3 $H/bin/ovh-research-shim.py >/dev/null 2>&1 &); fi
# r2fix: tunnel is supervised by ollama-tunnel-keeper.sh (single instance via flock, restarts it when it drops)
(setsid nohup nice -n 10 $H/bin/ollama-tunnel-keeper.sh >/dev/null 2>&1 < /dev/null &)
if [ -x $H/bin/hjob-worker.sh ]; then
  flock -n $H/jobs/.worker.lock true 2>/dev/null && (setsid nohup nice -n 15 $H/bin/hjob-worker.sh >>$H/logs/worker.log 2>&1 &)
fi
exit 0
