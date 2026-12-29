#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# The Helm chart (deploy/helm/oliviadb, docs/kubernetes.md) from the outside.
#
#   tools/helm-test.sh lint     helm lint and helm template (Helm 3.19 or later), no image reference
#                               outside values.yaml, no secret accepted as a value
#   tools/helm-test.sh kind     install, function and uninstall on a kind cluster whose namespace
#                               enforces the `restricted` Pod Security Standard; needs kind, kubectl,
#                               curl and the minimal image (OLIVIADB_IMAGE, default oliviadb-minimal:test,
#                               built by tools/docker-minimal-test.sh or docker/minimal.Dockerfile)
#   tools/helm-test.sh existing install, function and uninstall on the cluster the current kubeconfig
#                               points to, as OpenShift does it: platform=openshift, a Route (TLS
#                               passthrough), the cluster's own SCC (restricted-v2), no extra privilege. Writes
#                               and reads through the Route, replaces the pod, runs `helm test`,
#                               uninstalls, deletes its namespace. Needs kubectl, helm, curl, openssl.
#                               Variables: OLIVIADB_IMAGE (image reference as the cluster sees it,
#                               default oliviadb-ubi:test; the image must already be in the cluster's
#                               runtime, pull policy IfNotPresent), OLIVIADB_ROUTE_HOST (route host name;
#                               default: the one the router assigns), OLIVIADB_ROUTE_ADDR and
#                               OLIVIADB_ROUTE_PORT (where the router listens as seen from this
#                               machine, default 127.0.0.1 and 443; curl --resolve is used, so the
#                               host name needs no DNS), OLIVIADB_HELM_ARGS (more `helm install`
#                               arguments, for example --set persistence.size=500Mi on a small disk). MicroShift in a Podman machine:
#                               docs/kubernetes-openshift.md, "Test on MicroShift".
#
# Expected behaviour comes from the marketplaces' chart rules (AWS Marketplace container product
# policies, "Helm chart structure requirements": https://docs.aws.amazon.com/marketplace/latest/userguide/container-product-policies.html)
# and the Kubernetes Pod Security Standards "restricted" profile
# (https://kubernetes.io/docs/concepts/security/pod-security-standards/).
set -eu
# The API key the test configures (a throwaway; only its hash goes into the chart values).
TESTKEY="chart-test-$(printf key)"
ROOT=$(cd "$(dirname "$0")/.." && pwd)
CHART="$ROOT/deploy/helm/oliviadb"
fail() { echo "FAIL: $*" >&2; exit 1; }
ok() { echo "ok   $*"; }

# The names in the Kubernetes pages are the names their install command creates: the pages install
# the release `oliviadb`, so `helm template` of that release says which names they may use.
docs_names() {
  OUT=$(helm template oliviadb "$CHART" -n oliviadb --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth \
    --set platform=openshift --set route.enabled=true --set service.type=LoadBalancer \
    --set 'service.loadBalancerSourceRanges={203.0.113.0/24}')
  # The chart's resources, the pod and claim of its StatefulSet, the Secrets, ConfigMap and restore pod
  # the pages create, and the image names.
  NAMES=$(printf '%s\n' "$OUT" | awk '/^kind:/{k=$2} /^  name:/{ if (k) { print $2; if (k == "StatefulSet") print $2 "-0 data-" $2 "-0" }; k="" }')
  ALLOWED=" $(echo $NAMES) oliviadb-tls oliviadb-auth oliviadb-config oliviadb-restore oliviadb-minimal oliviadb-ubi oliviadb-server "
  PAGES="$ROOT/docs/kubernetes.md $ROOT/docs/kubernetes-gke.md $ROOT/docs/kubernetes-eks.md $ROOT/docs/kubernetes-openshift.md"
  for N in $(cat $PAGES "$ROOT/docs/assets/kubernetes-restore-pod.yaml" | grep -oE '(data-)?oliviadb(-[a-z0-9]+)+' | sort -u); do
    case "$ALLOWED" in *" $N "*) ;; *) fail "a Kubernetes page names $N, which its install command does not create" ;; esac
  done
  OTHER=$(cat $PAGES | grep -oE 'helm (install|upgrade) [a-z][a-z0-9-]*' | awk '$3 != "oliviadb"')
  [ -z "$OTHER" ] || fail "a Kubernetes page installs another release name than the one the names are checked for: $OTHER"
  ok "the Kubernetes pages name the resources their install command creates"
}

lint() {
  helm lint "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a || fail "helm lint"
  ok "helm lint"
  helm template r "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a >/dev/null || fail "helm template"
  helm template r "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a --set platform=openshift \
    --set route.enabled=true --set native.enabled=true >/dev/null || fail "helm template for OpenShift"
  helm template r "$CHART" --set tls.existingSecret=t --set oidc.issuer=https://i.example --set oidc.audience=a \
    --set oidc.jwksUrl=https://i.example/jwks --set ingress.enabled=true --set 'ingress.hosts[0].host=db.example.com' >/dev/null ||
    fail "helm template with OIDC and Ingress"
  ok "helm template for plain Kubernetes, OpenShift (Route) and OIDC"
  docs_names
  # Every image reference comes from values.yaml: with another registry, every image changes.
  OUT=$(helm template r "$CHART" --set image.registry=registry.invalid --set image.repository=x/y --set image.tag=9.9.9)
  [ "$(printf '%s\n' "$OUT" | grep -c '^ *image: ')" -ge 1 ] || fail "no image in the output"
  printf '%s\n' "$OUT" | grep '^ *image: ' | grep -v '"registry.invalid/x/y:9.9.9"' && fail "an image reference does not come from values"
  grep -rn 'ghcr.io\|docker.io\|oliviadb/oliviadb' "$CHART/templates" && fail "a registry or image name in a template"
  ok "image references only in values.yaml"
  # No credential, key or certificate as a value.
  for V in OLIVIADB_API_KEY OLIVIADB_ADMIN_KEY OLIVIADB_SQL_PASSWORD OLIVIADB_TOKEN; do
    helm template r "$CHART" --set "env.$V=x" >/dev/null 2>&1 && fail "the schema accepted env.$V"
  done
  helm template r "$CHART" --set auth.apiKey=x >/dev/null 2>&1 && fail "the schema accepted auth.apiKey"
  helm template r "$CHART" --set tls.crt=x >/dev/null 2>&1 && fail "the schema accepted tls.crt"
  helm template r "$CHART" --set auth.existingSecret=a --set oidc.issuer=https://i >/dev/null 2>&1 && fail "auth and oidc together"
  helm template r "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a --set platform=kubernetes --set route.enabled=true >/dev/null 2>&1 && fail "route.enabled on kubernetes"
  ok "the schema takes Secret names only and refuses Route outside OpenShift"
  # The kubelet adds group write to every file of a volume at each mount unless the policy is
  # OnRootMismatch; the server then refuses its master key (found on MicroShift, TopoLVM volume).
  for PL in kubernetes openshift; do
    helm template r "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a --set platform=$PL | grep -q 'fsGroupChangePolicy: OnRootMismatch' ||
      fail "fsGroupChangePolicy is not OnRootMismatch on $PL"
  done
  ok "fsGroupChangePolicy OnRootMismatch on both platforms"
  # A release name may have 53 characters; a StatefulSet name of more than 52 creates no pod.
  for R in "$(printf 'r%.0s' $(seq 1 44))" "$(printf 'r%.0s' $(seq 1 53))"; do
    N=$(helm template "$R" "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a |
      awk '/^kind:/{k=$2} /^  name:/{ if (k == "StatefulSet") print $2; k="" }')
    [ -n "$N" ] && [ ${#N} -le 52 ] || fail "StatefulSet name of ${#N} characters for a release name of ${#R}"
  done
  ok "a long release name gives a StatefulSet name of at most 52 characters"
  OUT=$(helm template r "$CHART" --set audit.log=stdout --set audit.fail=closed)
  printf '%s\n' "$OUT" | grep -A1 'name: OLIVIADB_AUDIT_LOG' | grep -q '"stdout"' || fail "audit.log is not passed to the image"
  printf '%s\n' "$OUT" | grep -A1 'name: OLIVIADB_AUDIT_FAIL' | grep -q '"closed"' || fail "audit.fail is not passed to the image"
  helm template r "$CHART" --set audit.fail=never >/dev/null 2>&1 && fail "the schema accepted audit.fail=never"
  OUT=$(helm template r "$CHART" --set config.existingConfigMap=own)
  printf '%s\n' "$OUT" | grep -q -- '--config, /etc/oliviadb/config/server.json' || fail "the own configuration is not used"
  helm template r "$CHART" --set config.existingConfigMap=own --set audit.log=stdout >/dev/null 2>&1 && fail "audit.log with an own configuration"
  OUT=$(helm template r "$CHART" --set 'extraVolumes[0].name=lib' --set 'extraVolumes[0].configMap.name=lib' \
    --set 'extraVolumeMounts[0].name=lib' --set 'extraVolumeMounts[0].mountPath=/dli')
  printf '%s\n' "$OUT" | grep -q 'mountPath: /dli' || fail "extraVolumeMounts is not used"
  ok "audit values, an own configuration and extra volumes"
  refusals
  identities
  publish
}

# What the image refuses at its start is refused when the chart is rendered (issue 1177). The
# image's script is run too where it refuses before it touches a file, so that the two agree.
refusals() {
  t() { helm template r "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a "$@"; }
  for CASE in AUDIT_FAIL=closed AUDIT_FAIL=never NATIVE=yes DEMO=2 UPGRADE_FORMAT=true HTTP_LIMITS=no DLI_RUNTIME=ascii \
    MODELS_EMBEDDER=x MODELS_GUARD=on CACHE_MB=0 CACHE_MB=64m MEMTABLE_MB=1048577 CHANGE_INTERVAL_MS=9 \
    TXN_MAX_BYTES=0 TXN_DEFAULT_RECORDS=257 DLI_LOCK_TIMEOUT=0.0 DEMO_DAYS=365 'PRINCIPAL=a"b' MCP_TOOLS=memroy; do
    V="OLIVIADB_$CASE"
    OUT=$(t --set-string "env.$V" 2>&1) && fail "the chart renders env.$V"
    printf '%s' "$OUT" | grep -qE "${V%%=*}|audit\.fail" || fail "the refusal of env.$V does not name it: $OUT"
    RC=0
    env "$V" sh "$ROOT/docker/entrypoint.sh" >/dev/null 2>&1 || RC=$?
    [ "$RC" = 2 ] || fail "the image does not refuse $V (exit $RC), the chart does"
  done
  for CASE in AUTH=none DEMO=1 SQL=1 SQL_WRITES=1 REPLICA=r DLI_STORE=s MODELS_BLOCK=x,env.OLIVIADB_MODELS=m; do
    t --set-string "env.OLIVIADB_$CASE" >/dev/null 2>&1 && fail "the chart renders env.OLIVIADB_$CASE"
  done
  t --set audit.fail=closed 2>&1 | grep -q 'audit.fail=closed needs audit.log' || fail "audit.fail=closed without audit.log renders"
  t --set audit.fail=closed --set audit.log=stdout >/dev/null || fail "audit.fail=closed with audit.log is refused"
  t --set audit.fail=closed --set env.OLIVIADB_AUDIT_LOG=stdout >/dev/null || fail "an audit log of env is not seen"
  t --set-string env.OLIVIADB_CACHE_MB=64 --set-string env.OLIVIADB_SQL=0 --set env.OLIVIADB_REPLICA=r \
    --set env.OLIVIADB_DLI_STORE=s --set env.OLIVIADB_DLI_LIBRARY=l --set env.OLIVIADB_DLI_PSB=p \
    --set-string env.OLIVIADB_DLI_LOCK_TIMEOUT=1.5 --set-string 'env.OLIVIADB_MCP_TOOLS=memory-core\,state' >/dev/null || fail "good values are refused"
  t --set config.existingConfigMap=own --set env.OLIVIADB_NATIVE=yes >/dev/null || fail "env is checked beside an own configuration"
  ok "what the image refuses is refused at render time"
}

# Who may call: the jwt block of oidc.* and the Secret of auth.existingSecret (docs/kubernetes.md, "Install").
identities() {
  o() { helm template r "$CHART" --set tls.existingSecret=t --set oidc.issuer=https://i.example --set oidc.audience=a \
    --set oidc.jwksUrl=https://i.example/jwks "$@"; }
  sum() { o "$@" -s templates/statefulset.yaml | sed -n 's/^ *checksum\/auth: //p'; }
  # The server reads the jwt block at its start only: a change of it must replace the pod.
  A=$(sum); B=$(sum --set oidc.tenantClaim=org)
  [ -n "$A" ] && [ -n "$B" ] && [ "$A" != "$B" ] || fail "a change of oidc.* leaves the pod template as it was"
  [ "$A" = "$(sum)" ] || fail "the checksum changes without a change"
  o --set podAnnotations.x=zed -s templates/statefulset.yaml | grep -q '^ *x: zed' || fail "podAnnotations beside the checksum"
  o --set oidc.jwksUrl=http://i.example/jwks >/dev/null 2>&1 && fail "the schema accepted an http jwksUrl"
  # The issuer's certificate authority: a key of a Secret or a ConfigMap, mounted and named as jwks_ca_file.
  for KIND in Secret ConfigMap; do
    OUT=$(o --set oidc.ca$KIND=corp --set oidc.caKey=corp.pem) || fail "oidc.ca$KIND is refused"
    printf '%s\n' "$OUT" | grep -qF '\"jwks_ca_file\":\"/etc/oliviadb/oidc-ca/ca.pem\"' || fail "oidc.ca$KIND: no jwks_ca_file"
    printf '%s\n' "$OUT" | grep -qF '{key: corp.pem, path: ca.pem}' || fail "oidc.ca$KIND: the key is not mounted"
    printf '%s\n' "$OUT" | grep -q 'mountPath: /etc/oliviadb/oidc-ca' || fail "oidc.ca$KIND: not mounted"
  done
  o --set oidc.caSecret=a --set oidc.caConfigMap=b >/dev/null 2>&1 && fail "two sources of the issuer's CA"
  helm template r "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a --set oidc.caSecret=c >/dev/null 2>&1 &&
    fail "oidc.caSecret without oidc.issuer"
  o | grep -q 'jwks_ca_file' && fail "jwks_ca_file without a CA value"
  # Every key of the Secret is mounted (jwks_file, jwks_ca_file beside auth.json), and auth.secretKey
  # is the file read as auth.json.
  a() { helm template r "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a -s templates/statefulset.yaml "$@"; }
  a | grep -q 'path: auth.json' && fail "only one key of the auth Secret is mounted"
  OUT=$(a --set auth.secretKey=ids.json)
  printf '%s\n' "$OUT" | grep -q 'projected:' && printf '%s\n' "$OUT" | grep -qF '{key: ids.json, path: auth.json}' ||
    fail "auth.secretKey is not mounted as auth.json beside the other keys"
  ok "oidc: the pod follows the jwt block, https only, the issuer's CA; the whole auth Secret is mounted"
}

# Published outside the cluster (docs/kubernetes.md, "Publish the server").
publish() {
  t() { helm template r "$CHART" --set tls.existingSecret=t --set auth.existingSecret=a "$@"; }
  has() { printf '%s\n' "$OUT" | grep -qF -- "$1"; }
  for TY in LoadBalancer NodePort; do
    OUT=$(t --set service.type=$TY 2>&1) && fail "$TY with no client range rendered: the NetworkPolicy would admit no client from outside"
    for W in "service.type=$TY" "service.loadBalancerSourceRanges={203.0.113.0/24}" '{0.0.0.0/0}' networkPolicy.allowFrom; do
      has "$W" || fail "the refusal for $TY does not give $W: $OUT"
    done
    OUT=$(t --set service.type=$TY --set 'service.loadBalancerSourceRanges={203.0.113.0/24}' 2>&1) || fail "$TY with client ranges: $OUT"
    has 'cidr: 203.0.113.0/24' && has 'podSelector: {}' && has 'externalTrafficPolicy: Local' ||
      fail "$TY: the ranges are not admitted beside the namespace, or the client address is not kept"
    t --set service.type=$TY --set networkPolicy.enabled=false >/dev/null || fail "$TY with the NetworkPolicy off"
    t --set service.type=$TY --set 'networkPolicy.allowFrom[0].ipBlock.cidr=192.0.2.0/24' >/dev/null || fail "$TY with allowFrom"
  done
  # The API takes loadBalancerSourceRanges on a LoadBalancer Service only.
  t --set service.type=NodePort --set 'service.loadBalancerSourceRanges={203.0.113.0/24}' -s templates/service.yaml | grep -q loadBalancerSourceRanges &&
    fail "loadBalancerSourceRanges on a NodePort Service"
  # A NodePort that rendered before keeps Kubernetes' traffic policy.
  OUT=$(t --set service.type=NodePort --set 'networkPolicy.allowFrom[0].ipBlock.cidr=192.0.2.0/24')
  has externalTrafficPolicy && fail "the traffic policy of a NodePort with allowFrom changed"
  OUT=$(t --set service.type=LoadBalancer --set 'service.loadBalancerSourceRanges={203.0.113.0/24}' \
    --set service.externalTrafficPolicy=Cluster --set service.loadBalancerClass=example.com/lb)
  has 'externalTrafficPolicy: Cluster' && has 'loadBalancerClass: example.com/lb' || fail "externalTrafficPolicy or loadBalancerClass is not rendered"
  OUT=$(t)
  has externalTrafficPolicy && fail "externalTrafficPolicy on a ClusterIP Service (the API refuses it)"
  OUT=$(t --set 'networkPolicy.allowFrom[0].ipBlock.cidr=192.0.2.0/24' -s templates/networkpolicy.yaml)
  has 'app.kubernetes.io/component: helm-test' || fail "allowFrom shuts out the pod of helm test"
  for V in replicas=3 foo=bar service.externaltrafficPolicy=Local service.externalTrafficPolicy=local persistence.sizes=1Gi; do
    t --set "$V" >/dev/null 2>&1 && fail "the schema accepted $V"
  done
  # Issue 950: Ingress without hosts and malformed persistence.size fail at helm template time.
  t --set ingress.enabled=true >/dev/null 2>&1 && fail "the schema accepted ingress.enabled=true without ingress.hosts"
  t --set ingress.enabled=true --set-json 'ingress.hosts=[]' >/dev/null 2>&1 && fail "the schema accepted ingress.enabled=true with empty ingress.hosts"
  t --set ingress.enabled=false --set-json 'ingress.hosts=[]' >/dev/null || fail "empty ingress.hosts with ingress.enabled=false was refused"
  t --set ingress.enabled=true --set 'ingress.hosts[0].host=db.example.com' >/dev/null || fail "ingress.enabled=true with a host was refused"
  for BAD_SIZE in garbage 20GB 20gi -10Gi 0Gi ""; do
    t --set-string "persistence.size=$BAD_SIZE" >/dev/null 2>&1 && fail "the schema accepted persistence.size=$BAD_SIZE"
  done
  t --set persistence.size=0 >/dev/null 2>&1 && fail "the schema accepted persistence.size=0"
  for GOOD_SIZE in 10Gi 1.5Ti 500M 1073741824 1e9; do
    t --set-string "persistence.size=$GOOD_SIZE" >/dev/null || fail "the schema refused persistence.size=$GOOD_SIZE"
  done
  t --set persistence.size=1073741824 >/dev/null || fail "the schema refused integer persistence.size=1073741824"
  # `helm upgrade --reuse-values` of a release of an older chart renders without the values that
  # chart did not have.
  OUT=$(t --set audit=null --set config=null --set extraVolumes=null --set extraVolumeMounts=null \
    --set service.externalTrafficPolicy=null --set service.loadBalancerClass=null 2>&1) || fail "with the values of an older release: $OUT"
  # As a chart of another chart: Helm passes it the shared values and the parent's switch.
  P=$(mktemp -d)
  mkdir -p "$P/charts"; cp -R "$CHART" "$P/charts/oliviadb"
  printf 'apiVersion: v2\nname: parent\nversion: 0.0.0\ndependencies:\n  - name: oliviadb\n    version: "*"\n    condition: oliviadb.enabled\n' > "$P/Chart.yaml"
  OUT=$(helm template r "$P" --set global.imageRegistry=registry.invalid --set other=1 --set oliviadb.enabled=true \
    --set oliviadb.tls.existingSecret=t --set oliviadb.auth.existingSecret=a 2>&1) || fail "as a chart of another chart: $OUT"
  has 'kind: StatefulSet' || fail "as a chart of another chart, no StatefulSet: $OUT"
  rm -r "$P"
  ok "a published Service: client ranges, the client address, helm test with allowFrom, no unknown value, a parent chart"
}

kind_test() {
  IMAGE="${OLIVIADB_IMAGE:-oliviadb-minimal:test}"
  NAME="oliviadbchart$$"
  W=$(mktemp -d)
  KUBECONFIG="$W/kubeconfig"; export KUBECONFIG
  PF=""
  cleanup() {
    [ -z "$PF" ] || kill "$PF" 2>/dev/null || true
    kind delete cluster --name "$NAME" >/dev/null 2>&1 || true
    rm -rf "$W"
  }
  trap cleanup EXIT INT TERM
  kind create cluster --name "$NAME" --wait 180s >/dev/null 2>&1 || fail "kind create"
  kind load docker-image "$IMAGE" --name "$NAME" >/dev/null 2>&1 || fail "kind load"
  kubectl create ns odb >/dev/null
  kubectl label ns odb pod-security.kubernetes.io/enforce=restricted pod-security.kubernetes.io/enforce-version=latest >/dev/null
  REPO=${IMAGE%:*}; TAGV=${IMAGE##*:}
  ARGS="--set image.registry= --set image.repository=$REPO --set image.tag=$TAGV --set image.pullPolicy=Never"
  # A certificate and one API key (the Secret holds its hash).
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 2 -subj /CN=localhost \
    -addext subjectAltName=DNS:localhost,IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
    -keyout "$W/tls.key" -out "$W/tls.crt" 2>/dev/null
  HASH=$(printf %s "$TESTKEY" | openssl dgst -sha256 | sed 's/.*= //')
  printf '{"api_keys":[{"sha256":"%s","tenant":"acme","principal":"app","profiles":["read","write"]}]}' "$HASH" > "$W/auth.json"

  # 1. No Secret: the pod runs, is not ready, says why, and is not restarted.
  # shellcheck disable=SC2086
  helm install odb "$CHART" -n odb $ARGS >/dev/null
  sleep 30
  kubectl -n odb logs odb-oliviadb-0 2>&1 | grep -q "no credential configured, not serving" || fail "no waiting message in the log"
  [ "$(kubectl -n odb get pod odb-oliviadb-0 -o jsonpath='{.status.containerStatuses[0].ready}')" = false ] || fail "ready without credentials"
  [ "$(kubectl -n odb get pod odb-oliviadb-0 -o jsonpath='{.status.containerStatuses[0].restartCount}')" = 0 ] || fail "restarted while waiting"
  ok "without Secrets: running, not ready, the log says why"

  # 2. The Secrets exist: ready (restricted Pod Security admission passed).
  kubectl -n odb create secret tls odb-tls --cert="$W/tls.crt" --key="$W/tls.key" >/dev/null
  kubectl -n odb create secret generic odb-auth --from-file=auth.json="$W/auth.json" >/dev/null
  # shellcheck disable=SC2086
  helm upgrade odb "$CHART" -n odb $ARGS --set tls.existingSecret=odb-tls --set auth.existingSecret=odb-auth >/dev/null
  kubectl -n odb rollout status sts/odb-oliviadb --timeout=240s >/dev/null || fail "not ready after the Secrets"
  ok "ready with the Secrets, namespace enforcing the restricted Pod Security Standard"

  # 3. A write and a read, and the data survives the pod.
  kubectl -n odb port-forward svc/odb-oliviadb 18443:8443 >/dev/null 2>&1 &
  PF=$!
  sleep 3
  call() { curl -sS --cacert "$W/tls.crt" -H "Authorization: Token $TESTKEY" -H 'Content-Type: application/json' "https://localhost:18443$1" -d "$2"; }
  call /v1/memory/remember '{"step_id":"c1","thread":"t","text":"Ann Lee moved to Lyon.","entities":["Ann Lee"],"facts":[{"entity":"Ann Lee","attr":"city","value":"Lyon"}]}' | grep -q '"episode"' || fail "write"
  call /v1/memory/recall '{"query":"where does Ann Lee live","thread":"t"}' | grep -q 'Lyon' || fail "read"
  kill "$PF"; PF=""
  kubectl -n odb delete pod odb-oliviadb-0 >/dev/null
  sleep 5
  kubectl -n odb rollout status sts/odb-oliviadb --timeout=240s >/dev/null || fail "not ready after the pod was deleted"
  kubectl -n odb port-forward svc/odb-oliviadb 18443:8443 >/dev/null 2>&1 &
  PF=$!
  sleep 3
  call /v1/memory/recall '{"query":"where does Ann Lee live","thread":"t"}' | grep -q 'Lyon' || fail "read after the pod was replaced"
  [ "$(curl -s -o /dev/null -w '%{http_code}' --cacert "$W/tls.crt" https://localhost:18443/v1/admin/stats)" = 401 ] || fail "a request without a key was not refused"
  kill "$PF"; PF=""
  ok "write, read, read after the pod was replaced, 401 without a key"

  # 3b. The guides' backup, restore and resource change (docs/kubernetes-gke.md, -eks.md, -openshift.md).
  kubectl -n odb exec odb-oliviadb-0 -- /usr/local/bin/oliviadb backup --server-dir /data/state --out /data/backups/b1 >/dev/null || fail "backup"
  kubectl -n odb scale statefulset odb-oliviadb --replicas=0 >/dev/null
  kubectl -n odb wait --for=delete pod/odb-oliviadb-0 --timeout=120s >/dev/null || fail "pod did not stop"
  sed -e 's/@IMAGE@/'"$(printf %s "$IMAGE" | sed 's/[\/&]/\\&/g')"'/' -e 's/@PVC@/data-odb-oliviadb-0/' -e 's/@BACKUP@/b1/' \
    "$ROOT/docs/assets/kubernetes-restore-pod.yaml" | sed 's/imagePullPolicy: IfNotPresent/imagePullPolicy: Never/' | kubectl -n odb apply -f - >/dev/null
  kubectl -n odb wait --for=jsonpath='{.status.phase}'=Succeeded pod/oliviadb-restore --timeout=180s >/dev/null || { kubectl -n odb logs oliviadb-restore >&2; fail "restore pod"; }
  kubectl -n odb delete pod oliviadb-restore >/dev/null
  kubectl -n odb scale statefulset odb-oliviadb --replicas=1 >/dev/null
  sleep 5
  kubectl -n odb rollout status sts/odb-oliviadb --timeout=240s >/dev/null || fail "not ready after the restore"
  # shellcheck disable=SC2086
  helm upgrade odb "$CHART" -n odb $ARGS --set tls.existingSecret=odb-tls --set auth.existingSecret=odb-auth \
    --set resources.requests.cpu=300m >/dev/null
  sleep 5
  kubectl -n odb rollout status sts/odb-oliviadb --timeout=240s >/dev/null || fail "not ready after the resources changed"
  kubectl -n odb port-forward svc/odb-oliviadb 18443:8443 >/dev/null 2>&1 &
  PF=$!
  sleep 3
  call /v1/memory/recall '{"query":"where does Ann Lee live","thread":"t"}' | grep -q 'Lyon' || fail "read after restore and resource change"
  kill "$PF"; PF=""
  ok "backup, restore into the volume, change of resources: the data is there"

  helm test odb -n odb >/dev/null || fail "helm test"
  ok "helm test: the Service reaches the ready pod"

  # 3c. The audit log on standard output, extra volumes, and an own configuration.
  printf 'a file of a volume of my own\n' > "$W/note"
  kubectl -n odb create configmap odb-extra --from-file=note="$W/note" >/dev/null
  printf '{"listen":"0.0.0.0:8443","dir":"/data/state","tls":{"cert":"/data/tls/server.pem","key":"/data/tls/server.key"},"identities_file":"/etc/oliviadb/auth/auth.json","audit_log":"stdout"}' > "$W/server.json"
  kubectl -n odb create configmap odb-config --from-file=server.json="$W/server.json" >/dev/null
  SECRETS="--set tls.existingSecret=odb-tls --set auth.existingSecret=odb-auth"
  EXTRA="--set extraVolumes[0].name=extra --set extraVolumes[0].configMap.name=odb-extra --set extraVolumeMounts[0].name=extra --set extraVolumeMounts[0].mountPath=/extra"
  for how in "--set audit.log=stdout --set audit.fail=closed" "--set config.existingConfigMap=odb-config"; do
    # shellcheck disable=SC2086
    helm upgrade odb "$CHART" -n odb $ARGS $SECRETS $EXTRA $how >/dev/null || fail "upgrade with $how"
    sleep 5
    kubectl -n odb rollout status sts/odb-oliviadb --timeout=240s >/dev/null || fail "not ready with $how"
    kubectl -n odb port-forward svc/odb-oliviadb 18443:8443 >/dev/null 2>&1 &
    PF=$!
    sleep 3
    call /v1/memory/recall '{"query":"where does Ann Lee live","thread":"t"}' | grep -q 'Lyon' || fail "read with $how"
    kill "$PF"; PF=""
    sleep 2
    kubectl -n odb logs odb-oliviadb-0 | grep -q '"path":"/v1/memory/recall"' || fail "no audit line in the pod's log with $how"
    [ "$(kubectl -n odb get pod odb-oliviadb-0 -o jsonpath='{.spec.containers[0].volumeMounts[?(@.name=="extra")].mountPath}')" = /extra ] || fail "the extra volume is not mounted"
  done
  ok "audit log in the pod's log (audit.log, and an own configuration); an extra volume"
  # shellcheck disable=SC2086
  helm upgrade odb "$CHART" -n odb $ARGS $SECRETS --set audit.log=audit.jsonl >/dev/null || fail "upgrade with an audit file"
  sleep 5
  kubectl -n odb rollout status sts/odb-oliviadb --timeout=240s >/dev/null || fail "not ready with an audit file"
  kubectl -n odb exec odb-oliviadb-0 -- sh -c 'mv /data/audit.jsonl /data/audit.jsonl.1 && kill -HUP 1' >/dev/null || fail "rotate"
  sleep 3
  kubectl -n odb exec odb-oliviadb-0 -- sh -c 'test -f /data/audit.jsonl' || fail "no new audit file after SIGHUP"
  [ "$(kubectl -n odb get pod odb-oliviadb-0 -o jsonpath='{.status.containerStatuses[0].restartCount}')" = 0 ] || fail "SIGHUP restarted the container"
  ok "an audit file rotates on SIGHUP without a restart"

  # 3d. A release name of the longest length Helm takes still creates its pod.
  LONG=$(printf 'r%.0s' $(seq 1 53))
  # shellcheck disable=SC2086
  helm install "$LONG" "$CHART" -n odb $ARGS >/dev/null || fail "install with a 53 character release name"
  sleep 10
  [ -n "$(kubectl -n odb get pod -l app.kubernetes.io/instance="$LONG" -o name)" ] || fail "no pod for a 53 character release name"
  helm uninstall "$LONG" -n odb >/dev/null
  kubectl -n odb delete pvc -l app.kubernetes.io/instance="$LONG" >/dev/null 2>&1 || true
  kubectl -n odb wait --for=delete pod -l app.kubernetes.io/instance="$LONG" --timeout=120s >/dev/null 2>&1 || true
  ok "a 53 character release name creates its pod"

  # 4. Uninstall: everything the chart made is gone; the volume stays until deleted (a StatefulSet's rule).
  helm uninstall odb -n odb >/dev/null
  ! kubectl -n odb get sts,svc,pdb,networkpolicy,sa -o name | grep -v '^serviceaccount/default$' | grep -q . || fail "resources left after uninstall"
  kubectl -n odb get pvc data-odb-oliviadb-0 >/dev/null || fail "the volume is gone"
  ok "uninstall leaves no chart resource; the volume is kept"
}

existing_test() {
  IMAGE="${OLIVIADB_IMAGE:-oliviadb-ubi:test}"
  NS="${OLIVIADB_NAMESPACE:-odb-existing}"
  W=$(mktemp -d)
  cleanup() { kubectl delete ns "$NS" --wait=false >/dev/null 2>&1 || true; rm -rf "$W"; }
  trap cleanup EXIT INT TERM
  kubectl get ns "$NS" >/dev/null 2>&1 && fail "namespace $NS exists; set OLIVIADB_NAMESPACE"
  kubectl create ns "$NS" >/dev/null
  REPO=${IMAGE%:*}; TAGV=${IMAGE##*:}
  HOST="${OLIVIADB_ROUTE_HOST:-odb-$NS.apps.example.test}"
  ADDR="${OLIVIADB_ROUTE_ADDR:-127.0.0.1}"; PORT="${OLIVIADB_ROUTE_PORT:-443}"
  ARGS="--set platform=openshift --set route.enabled=true --set route.host=$HOST --set image.registry= --set image.repository=$REPO --set image.tag=$TAGV --set image.pullPolicy=IfNotPresent ${OLIVIADB_HELM_ARGS:-}"
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 2 -subj "/CN=$HOST" \
    -addext "subjectAltName=DNS:$HOST" -addext basicConstraints=critical,CA:FALSE \
    -keyout "$W/tls.key" -out "$W/tls.crt" 2>/dev/null
  HASH=$(printf %s "$TESTKEY" | openssl dgst -sha256 | sed 's/.*= //')
  printf '{"api_keys":[{"sha256":"%s","tenant":"acme","principal":"app","profiles":["read","write"]}]}' "$HASH" > "$W/auth.json"
  kubectl -n "$NS" create secret tls odb-tls --cert="$W/tls.crt" --key="$W/tls.key" >/dev/null
  kubectl -n "$NS" create secret generic odb-auth --from-file=auth.json="$W/auth.json" >/dev/null
  # shellcheck disable=SC2086
  helm install odb "$CHART" -n "$NS" $ARGS --set tls.existingSecret=odb-tls --set auth.existingSecret=odb-auth >/dev/null || fail "helm install"
  kubectl -n "$NS" rollout status sts/odb-oliviadb --timeout=300s >/dev/null || { kubectl -n "$NS" describe pod odb-oliviadb-0 >&2; fail "not ready"; }
  UID_=$(kubectl -n "$NS" get pod odb-oliviadb-0 -o jsonpath='{.spec.containers[0].securityContext.runAsUser}')
  SCC=$(kubectl -n "$NS" get pod odb-oliviadb-0 -o jsonpath='{.metadata.annotations.openshift\.io/scc}')
  ok "ready under the cluster's own rules (scc: ${SCC:-none}, runAsUser in the spec: ${UID_:-unset: the cluster assigns one})"
  [ -n "$(kubectl -n "$NS" get route odb-oliviadb -o name 2>/dev/null)" ] || fail "no Route"
  # The router loads a new Route or a new endpoint after a delay: a refused connection is retried for a minute.
  call() {
    N=0
    until curl -sS --cacert "$W/tls.crt" --resolve "$HOST:$PORT:$ADDR" -H "Authorization: Token $TESTKEY" -H 'Content-Type: application/json' "https://$HOST:$PORT$1" -d "$2" 2>/dev/null; do
      N=$((N + 1)); [ "$N" -lt 30 ] || return 1; sleep 2
    done
  }
  call /v1/memory/remember '{"step_id":"c1","thread":"t","text":"Ann Lee moved to Lyon.","entities":["Ann Lee"],"facts":[{"entity":"Ann Lee","attr":"city","value":"Lyon"}]}' | grep -q '"episode"' || fail "write through the Route"
  call /v1/memory/recall '{"query":"where does Ann Lee live","thread":"t"}' | grep -q 'Lyon' || fail "read through the Route"
  ok "write and read through the Route"
  kubectl -n "$NS" delete pod odb-oliviadb-0 >/dev/null
  sleep 5
  kubectl -n "$NS" rollout status sts/odb-oliviadb --timeout=300s >/dev/null || fail "not ready after the pod was deleted"
  call /v1/memory/recall '{"query":"where does Ann Lee live","thread":"t"}' | grep -q 'Lyon' || fail "read after the pod was replaced"
  [ "$(curl -s -o /dev/null -w '%{http_code}' --cacert "$W/tls.crt" --resolve "$HOST:$PORT:$ADDR" "https://$HOST:$PORT/v1/admin/stats")" = 401 ] || fail "a request without a key was not refused"
  ok "read after the pod was replaced, 401 without a key"
  helm test odb -n "$NS" >/dev/null || fail "helm test"
  ok "helm test"
  helm uninstall odb -n "$NS" >/dev/null
  ! kubectl -n "$NS" get sts,svc,pdb,networkpolicy,route -o name | grep -q . || fail "resources left after uninstall"
  ok "uninstall leaves no chart resource"
}

case "${1:-}" in
  lint) lint ;;
  kind) kind_test ;;
  existing) existing_test ;;
  *) sed -n 3,25p "$0" >&2; exit 2 ;;
esac
