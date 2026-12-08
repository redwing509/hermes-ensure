#!/usr/bin/env bash
# r2fix 2026-10-27: keep the mail-Ollama tunnel 127.0.0.1:${TP} -> mail:11434 up (it died after box suspends / mail timeouts).
# One instance (flock). Checks every 30 s; restarts ssh if the port does not answer; 60 s backoff after a failed start.
H=${HERMES_BOX:-/workspace/hermes-box}; L=$H/logs/ollama-tunnel.log
exec 9>$H/logs/.tunnel-keeper.lock; flock -n 9 || exit 0
while true; do
  if ! curl -s -m 5 -o /dev/null http://127.0.0.1:${TP}/api/tags; then
    pkill -f 'ssh .*-L 127.0.0.1:'$TP':localhost:11434' 2>/dev/null; sleep $S1
    echo "$(date '+%F %T') keeper: tunnel down, starting ssh" >>$L
    setsid nohup ssh -o BatchMode=yes -o ConnectTimeout=15 -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=4 \
      -o TCPKeepAlive=yes -N -L 127.0.0.1:${TP}:localhost:11434 mail >>$L 2>&1 < /dev/null &
    sleep $S8
    curl -s -m 5 -o /dev/null http://127.0.0.1:${TP}/api/tags && echo "$(date '+%F %T') keeper: tunnel up" >>$L || { echo "$(date '+%F %T') keeper: start failed, backoff 60s" >>$L; sleep $S60; }
  fi
  sleep $S30
done
