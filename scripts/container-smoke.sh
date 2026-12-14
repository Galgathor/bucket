#!/usr/bin/env bash
set -euo pipefail
image="${1:-bucket:check}"
name="bucket-smoke-${RANDOM}-$$"
volume="${name}-data"
cert_volume="${name}-certs"
cert_loader="${name}-cert-loader"
fixtures="$(cd "$(dirname "$0")/../backend/tests/fixtures" && pwd)"
cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  docker rm -f "$cert_loader" >/dev/null 2>&1 || true
  docker volume rm "$volume" "$cert_volume" >/dev/null 2>&1 || true
}
trap cleanup EXIT
# Stream fixtures through the Docker API: the daemon may run outside the CI
# runner and cannot bind-mount paths from the runner's filesystem.
tar -C "$fixtures" -cf - https-cert.pem https-key.pem | docker run --rm -i \
  --name "$cert_loader" --user 0:0 --network none --read-only \
  --cap-drop ALL --cap-add CHOWN --security-opt no-new-privileges \
  --mount "type=volume,src=$cert_volume,dst=/certs" --entrypoint sh "$image" -ec '
    tar --no-same-owner --no-same-permissions -xf - -C /certs
    chmod 0750 /certs
    chmod 0444 /certs/https-cert.pem
    chmod 0400 /certs/https-key.pem
    chown 10001:10001 /certs/https-cert.pem /certs/https-key.pem /certs
  '
start() {
  docker run -d --name "$name" --read-only --cap-drop ALL --security-opt no-new-privileges \
    --tmpfs /tmp:size=16m --mount "type=volume,src=$volume,dst=/data" \
    --mount "type=volume,src=$cert_volume,dst=/certs,readonly" \
    -e BUCKET_TLS_CERT=/certs/https-cert.pem -e BUCKET_TLS_KEY=/certs/https-key.pem \
    -e BUCKET_PUBLIC_URL=https://localhost \
    -e BUCKET_MAILCOW_URL=https://mail.invalid \
    -e BUCKET_MAILCOW_API_KEY=test-only-key-not-a-real-secret \
    -e BUCKET_IMAP_HOST=mail.invalid -e BUCKET_ADMIN_EMAIL=admin@example.com "$image" >/dev/null
  for attempt in $(seq 1 30); do
    if docker exec "$name" /usr/local/bin/bucket healthcheck >/dev/null 2>&1; then return; fi
    sleep 1
  done
  docker logs "$name"
  return 1
}
start
test "$(docker exec "$name" id -u)" = 10001
docker exec "$name" curl --cacert /certs/https-cert.pem -fsS https://localhost:8080/ | grep -q '<title>Bucket</title>'
docker exec "$name" curl --cacert /certs/https-cert.pem -fsS https://localhost:8080/manifest.webmanifest | grep -q 'standalone'
# Plaintext never reaches a handler, even when a proxy header claims HTTPS.
if docker exec "$name" curl -fsS --max-time 3 -H 'X-Forwarded-Proto: https' http://127.0.0.1:8080/api/health >/dev/null 2>&1; then
  echo 'Unexpected plaintext HTTP response' >&2
  exit 1
fi
docker kill --signal HUP "$name" >/dev/null
docker exec "$name" /usr/local/bin/bucket healthcheck
# A file in the data volume must survive removal/replacement of the container.
docker exec "$name" sh -c 'printf persistent > /data/smoke-marker'
docker stop --time 45 "$name" >/dev/null
docker rm "$name" >/dev/null
start
test "$(docker exec "$name" cat /data/smoke-marker)" = persistent
docker exec "$name" test -s /data/bucket.db
echo 'HTTPS enforcement, certificate reload, container health, static assets, non-root runtime, restart, and persistence passed.'
