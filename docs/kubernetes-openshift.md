<!-- SPDX-License-Identifier: Apache-2.0 -->
# OpenShift

Install OliviaDB on OpenShift with the Helm chart: create a project, install with a Route, connect, write, back up, update, resize and delete. About 20 minutes with a cluster. The chart and image run under the default `restricted-v2` security context constraint, with no extra permission.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/kubernetes-openshift.svg"

<figcaption>One pod on one volume; the certificate and identities are Secrets you create</figcaption>
</figure>

!!! note "Basics"
    The chart ([Kubernetes and OpenShift](kubernetes.md)) runs one OliviaDB node. You bring a
    cluster, a certificate, and a key (the server stores only the key's hash). Nothing secret is
    a chart value. If the Secrets are missing the pod waits and says so in its log.

## One-time setup

You need an OpenShift 4.14 or later cluster, the `oc` and
`helm` (3.19 or later) tools, and `openssl`. Log in and make a project; **do not** give the service
account any other SCC:

```sh
oc login --server=https://api.CLUSTER.example.com:6443
oc new-project oliviadb
```

On MicroShift, which has no projects API, use `oc create namespace oliviadb` and then
`oc project oliviadb`; the namespace gets its user id range the same way.

`restricted-v2` gives the pod a user id and an `fsGroup` from the project's range, so the chart
runs with `platform=openshift`, which sets neither
([how the chart and image fit](kubernetes.md#openshift)).

Make a certificate for the host name your clients will use:

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=oliviadb.example.com -addext subjectAltName=DNS:oliviadb.example.com,DNS:localhost \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem
```
The certificate must name the host your clients use. This one is self-signed, for a trial; in production
use your certificate authority or cert-manager and put its `tls.crt` and `tls.key` in the same kind of Secret.

## Install

```sh
kubectl config set-context --current --namespace=oliviadb   # the project made above
kubectl -n oliviadb create secret tls oliviadb-tls --cert=server.pem --key=server.key
KEY=$(openssl rand -hex 24)        # the application's key: keep it where the application can read it
HASH=$(printf %s "$KEY" | openssl dgst -sha256 | sed 's/.*= //')
printf '{"api_keys": [{"sha256": "%s", "tenant": "acme", "principal": "app", "scopes": ["read", "write"]}]}' "$HASH" > auth.json
kubectl -n oliviadb create secret generic oliviadb-auth --from-file=auth.json
helm install oliviadb ./deploy/helm/oliviadb -n oliviadb \
  --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth \
  --set platform=openshift --set route.enabled=true --set route.host=oliviadb.apps.CLUSTER.example.com
kubectl -n oliviadb rollout status statefulset/oliviadb
```

The resources are named after the Helm release, here `oliviadb`: the StatefulSet and Service are
`oliviadb`, the pod `oliviadb-0` and its claim `data-oliviadb-0`. With another release name `NAME` they
are `NAME-oliviadb`, `NAME-oliviadb-0` and `data-NAME-oliviadb-0`, or `NAME`, `NAME-0` and `data-NAME-0`
when `NAME` contains `oliviadb`.

If `rollout status` does not finish, `kubectl -n oliviadb logs statefulset/oliviadb` says why
(see "What can go wrong").

## The Route

With `route.enabled=true` the chart makes a Route with **TLS passthrough**: the router forwards the
encrypted stream, so the client sees the certificate you made (it must name the Route's host) and the
server does the TLS. Plain HTTP is redirected to HTTPS.

```sh
oc get route oliviadb -o jsonpath='{.spec.host}{"\n"}'
curl --cacert server.pem -H "Authorization: Token $KEY" https://oliviadb.apps.CLUSTER.example.com/v1/openapi.json -o /dev/null -w '%{http_code}\n'
```

The chart's NetworkPolicy lets the router's namespace (label `network.openshift.io/policy-group: ingress`)
reach the pod. If you changed the router's placement, add its namespace to `networkPolicy.allowFrom`.

A Route you make yourself (re-encrypt, for example) with `route.enabled=false` needs the router's
namespace in `networkPolicy.allowFrom`, or it answers `503 Application is not available`. The list
replaces the default, so name both:

```yaml
networkPolicy:
  allowFrom:
    - podSelector: {}
    - namespaceSelector: {matchLabels: {network.openshift.io/policy-group: ingress}}
```

## Connect and make a first write

```sh
kubectl -n oliviadb port-forward svc/oliviadb 8443:8443 &
curl --cacert server.pem -H "Authorization: Token $KEY" -H 'Content-Type: application/json' \
  https://localhost:8443/v1/memory/remember \
  -d '{"step_id":"s1","thread":"t","text":"Ann Lee moved to Lyon.","entities":["Ann Lee"],"facts":[{"entity":"Ann Lee","attr":"city","value":"Lyon"}]}'
curl --cacert server.pem -H "Authorization: Token $KEY" -H 'Content-Type: application/json' \
  https://localhost:8443/v1/memory/recall -d '{"query":"where does Ann Lee live","thread":"t"}'
```

The second call answers with the episode and the fact `Lyon`. The key is shown only to the caller:
the server keeps its hash. For the schema-based API, MCP and the native protocol see
[your first write](first-write.md), [MCP](mcp.md) and [the network API](network-api.md).

## Back up and restore

`oliviadb backup --server-dir` copies the data while the server runs ([operations](operations.md#back-up-and-restore)).
Run it in the pod, into the same volume, and also snapshot the volume with your cloud's CSI
VolumeSnapshot so that a copy exists outside it:

```sh
kubectl -n oliviadb exec oliviadb-0 -- /usr/local/bin/oliviadb backup --server-dir /data/state --out /data/backups/b1
kubectl -n oliviadb exec oliviadb-0 -- /usr/local/bin/oliviadb restore --backup /data/backups/b1 --verify-only   # each night, after the copy
```

To restore, stop the server (the volume is `ReadWriteOnce`), run a one-off pod that restores into
the volume, and start the server again. The pod manifest is
[`kubernetes-restore-pod.yaml`](assets/kubernetes-restore-pod.yaml): fill `@IMAGE@` with the image the
StatefulSet runs (`kubectl -n oliviadb get sts oliviadb -o jsonpath='{.spec.template.spec.containers[0].image}'`),
`@PVC@` with `data-oliviadb-0` and `@BACKUP@` with `b1` (delete the `fsGroup` line from the manifest on OpenShift).

```sh
kubectl -n oliviadb scale statefulset oliviadb --replicas=0
kubectl -n oliviadb apply -f restore-pod.yaml
kubectl -n oliviadb wait --for=jsonpath='{.status.phase}'=Succeeded pod/oliviadb-restore --timeout=300s
kubectl -n oliviadb delete pod oliviadb-restore
kubectl -n oliviadb scale statefulset oliviadb --replicas=1
```

The old data stays in `/data/state.before-restore` until you delete it. Restoring from a volume
snapshot instead: create a new claim from the snapshot, and point the chart at it by restoring
into `data-oliviadb-0` before the first start.

## Image updates

```sh
helm upgrade oliviadb ./deploy/helm/oliviadb -n oliviadb --reuse-values --set image.tag=NEW_VERSION
```

The pod gets SIGTERM, drains its requests (up to 32 seconds), and the new pod opens the same
volume. Take a backup first, and read the [upgrade notes](upgrade-0.7.md) before a minor version.
To pin an image by digest use `--set image.digest=sha256:...`.

## Scaling

This is one node: a second replica of the core server would not share the data, so the chart
does not offer it. You scale a node **up**: more CPU and memory with
`helm upgrade ... --reuse-values --set resources.requests.cpu=1 --set resources.limits.memory=4Gi`
(the pod restarts once), and more space by raising `persistence.size` in the claim
(`kubectl -n oliviadb patch pvc data-oliviadb-0 -p '{"spec":{"resources":{"requests":{"storage":"50Gi"}}}}'`;
the StorageClass must allow volume expansion). A pair with a standby is the Enterprise edition's
([high availability](ha.md)).

## Delete

```sh
helm uninstall oliviadb -n oliviadb
kubectl -n oliviadb delete pvc data-oliviadb-0      # the data: only when you mean it
oc delete project oliviadb                                    # the Secrets and the Route with it
```

`helm uninstall` keeps the volume on purpose.

## What can go wrong

| You see | Cause | Do |
|---|---|---|
| the pod is `Running` but `0/1`, the log says `no credential configured, not serving; waiting for: ...` | a Secret is missing or has another key name | create it (`tls.crt`/`tls.key` for TLS, `auth.json` for identities) and run `helm upgrade` with its name |
| `Pending` with `pod has unbound immediate PersistentVolumeClaims` | no default StorageClass, or the project has no storage class | name one: `--set persistence.storageClassName=NAME` |
| no pod at all; `oc get events` shows `FailedCreate ... unable to validate against any security context constraint ... fsGroup: Invalid value` | the chart was installed or upgraded with `platform=kubernetes` | `helm upgrade ... --reuse-values --set platform=openshift` |
| the log says `can't create /data/server.json: Permission denied` | the volume is not writable by the pod's group (the SCC assigns the group; do not set `fsGroup`) | install with `--set platform=openshift`; if the chart was installed with the default platform, upgrade with it |
| `curl` says `SSL certificate problem` | the certificate does not name the host, or you did not pass `--cacert` | issue it for the host name your clients use |
| `401` | no key, or a key whose hash is not in `auth.json` | `printf %s "$KEY" \| openssl dgst -sha256` and compare |
| `403` on `/v1/admin/...` | the application's key has no `admin` scope (by design) | use an operator key with the `admin` scope |

## What was tested

Tested on MicroShift with OpenShift's `restricted-v2` security context and Route, with the minimal
and the UBI image: install, a write and a read through the Route, a replaced pod, `helm test` and
uninstall (below). `tools/helm-test.sh kind` runs the chart steps of this guide on a kind cluster
in CI.

## Test on MicroShift

[MicroShift Upstream](https://github.com/microshift-io/microshift) is the OpenShift edge distribution built from OKD. It has OpenShift's `restricted-v2` SCC (a user id and an `fsGroup` from the project's range), the Route API and the OpenShift router. On macOS it runs in a rootful Podman machine; its [bootc deployment](https://github.com/microshift-io/microshift/blob/main/docs/run-bootc.md) page describes the start. Put the images into the cluster's own container runtime (`skopeo copy docker-archive:FILE.tar containers-storage:docker.io/library/oliviadb-ubi:test` inside the MicroShift container), publish the router's port 443 and the API port 6443 when you start the container, and point your kubeconfig at the published API port. Then:

```sh
OLIVIADB_IMAGE=docker.io/library/oliviadb-ubi:test OLIVIADB_ROUTE_HOST=odb.127.0.0.1.nip.io \
  OLIVIADB_ROUTE_PORT=18443 OLIVIADB_HELM_ARGS="--set persistence.size=400Mi" \
  tools/helm-test.sh existing
```

`tools/helm-test.sh existing` works on the cluster of the current kubeconfig (its header lists the variables): `platform=openshift` with a Route, the cluster's SCC, no extra privilege; it writes and reads through the Route, replaces the pod, runs `helm test`, uninstalls and deletes its namespace. It reports the SCC the pod got (`restricted-v2`) and the user id. The test found one defect: the kubelet adds group write to every file of a volume at each mount, and the server refuses a master key that is group writable, so a replaced pod did not start. The chart now sets `fsGroupChangePolicy: OnRootMismatch` on both platforms.

## References

- Red Hat: [managing security context constraints](https://docs.redhat.com/en/documentation/openshift_container_platform/4.22/html/authentication_and_authorization/managing-pod-security-policies), [creating images](https://docs.redhat.com/en/documentation/openshift_container_platform/4.18/html/images/creating-images) (support for arbitrary user ids)
- [Kubernetes and OpenShift](kubernetes.md), [operations](operations.md)
