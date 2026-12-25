<!-- SPDX-License-Identifier: Apache-2.0 -->
# Google Kubernetes Engine (GKE)

Install OliviaDB on a GKE cluster with the Helm chart: create or pick a cluster, install, connect, write, back up, update, resize and delete. About 20 minutes with a cluster.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/kubernetes-gke.svg"

<figcaption>One pod on one volume; the certificate and identities are Secrets you create</figcaption>
</figure>

!!! note "Basics"
    The chart ([Kubernetes and OpenShift](kubernetes.md)) runs one OliviaDB node. You bring a
    cluster, a certificate, and a key (the server stores only the key's hash). Nothing secret is
    a chart value. If the Secrets are missing the pod waits and says so in its log.

## One-time setup

You need a Google Cloud project with billing, the `gcloud`, `kubectl` and `helm` (3.19 or later) tools, and `openssl`.

```sh
gcloud services enable container.googleapis.com --project=PROJECT_ID
gcloud container clusters create-auto oliviadb --location=LOCATION --project=PROJECT_ID
gcloud container clusters get-credentials oliviadb --location=LOCATION --project=PROJECT_ID
kubectl get storageclass     # the default is standard-rwo (a Persistent Disk)
```

An Autopilot cluster is used here; a Standard cluster works the same ([create an Autopilot
cluster](https://docs.cloud.google.com/kubernetes-engine/docs/how-to/creating-an-autopilot-cluster)). The pod
is already compatible with GKE's restrictions: non-root, no privileges, a read-only root file system.
GKE's default StorageClass for a single-node volume is `standard-rwo` ([persistent
volumes](https://docs.cloud.google.com/kubernetes-engine/docs/concepts/persistent-volumes)).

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
kubectl create namespace oliviadb
kubectl -n oliviadb create secret tls oliviadb-tls --cert=server.pem --key=server.key
KEY=$(openssl rand -hex 24)        # the application's key: keep it where the application can read it
HASH=$(printf %s "$KEY" | openssl dgst -sha256 | sed 's/.*= //')
printf '{"api_keys": [{"sha256": "%s", "tenant": "acme", "principal": "app", "scopes": ["read", "write"]}]}' "$HASH" > auth.json
kubectl -n oliviadb create secret generic oliviadb-auth --from-file=auth.json
helm install oliviadb ./deploy/helm/oliviadb -n oliviadb \
  --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth
kubectl -n oliviadb rollout status statefulset/oliviadb
```

The resources are named after the Helm release, here `oliviadb`: the StatefulSet and Service are
`oliviadb`, the pod `oliviadb-0` and its claim `data-oliviadb-0`. With another release name `NAME` they
are `NAME-oliviadb`, `NAME-oliviadb-0` and `data-NAME-oliviadb-0`, or `NAME`, `NAME-0` and `data-NAME-0`
when `NAME` contains `oliviadb`.

If `rollout status` does not finish, `kubectl -n oliviadb logs statefulset/oliviadb` says why
(see "What can go wrong").

## Reach it from outside the cluster

`port-forward` is enough for a trial. To publish the server, make its Service a load balancer: GKE creates an
external passthrough Network Load Balancer for a Service of type `LoadBalancer`, so the TLS ends at the
server and the certificate you made is what clients see:

```sh
helm upgrade oliviadb ./deploy/helm/oliviadb -n oliviadb --reuse-values --set service.type=LoadBalancer \
  --set 'service.loadBalancerSourceRanges={203.0.113.0/24}'     # your clients' ranges
kubectl -n oliviadb get svc oliviadb      # wait for EXTERNAL-IP
```

Point a DNS name at the address (the one in the certificate). The ranges say who may connect; the
load balancer and the chart's NetworkPolicy both use them. The server sees each client's own
address, and its limits per address count that address
([publish the server](kubernetes.md#publish-the-server)).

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
`@PVC@` with `data-oliviadb-0` and `@BACKUP@` with `b1`.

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
(the pod restarts once; on Autopilot without bursting GKE sets the limits equal to the requests,
so for 4 GiB set `resources.requests.memory=4Gi` as well
([Autopilot resource requests](https://docs.cloud.google.com/kubernetes-engine/docs/concepts/autopilot-resource-requests))), and more space by raising `persistence.size` in the claim
(`kubectl -n oliviadb patch pvc data-oliviadb-0 -p '{"spec":{"resources":{"requests":{"storage":"50Gi"}}}}'`;
the StorageClass must allow volume expansion). A pair with a standby is the Enterprise edition's
([high availability](ha.md)).

## Delete

```sh
helm uninstall oliviadb -n oliviadb
kubectl -n oliviadb delete pvc data-oliviadb-0      # the data: only when you mean it
kubectl delete namespace oliviadb                              # the Secrets with it
```

`helm uninstall` keeps the volume on purpose.

## What can go wrong

| You see | Cause | Do |
|---|---|---|
| the pod is `Running` but `0/1`, the log says `no credential configured, not serving; waiting for: ...` | a Secret is missing or has another key name | create it (`tls.crt`/`tls.key` for TLS, `auth.json` for identities) and run `helm upgrade` with its name |
| `Pending` with `pod has unbound immediate PersistentVolumeClaims` | the cluster has no default StorageClass (on GKE it is `standard-rwo`) | name one: `--set persistence.storageClassName=standard-rwo` |
| the log says `can't create /data/server.json: Permission denied` | the volume is not writable by the pod's group (the chart sets `fsGroup`) | you removed `fsGroup` (platform openshift); keep `platform: kubernetes` on GKE |
| `curl` says `SSL certificate problem` | the certificate does not name the host, or you did not pass `--cacert` | issue it for the host name your clients use |
| `401` | no key, or a key whose hash is not in `auth.json` | `printf %s "$KEY" \| openssl dgst -sha256` and compare |
| `403` on `/v1/admin/...` | the application's key has no `admin` scope (by design) | use an operator key with the `admin` scope |

## What was tested

Tested on a kind cluster in CI (`tools/helm-test.sh kind`): the chart install without and with its
Secrets, the first write and read, a deleted pod, the backup and restore commands above (with the
restore pod manifest), a change of resources, `helm test` and uninstall.

## References

- Google Cloud Marketplace: [Create the app package](https://docs.cloud.google.com/marketplace/docs/partners/kubernetes/create-app-package) (the user guide contents this page follows)
- [Kubernetes and OpenShift](kubernetes.md), [the container image](docker.md), [operations](operations.md)
