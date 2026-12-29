<!-- SPDX-License-Identifier: Apache-2.0 -->
# Kubernetes and OpenShift

The Helm chart in `deploy/helm/oliviadb` runs one OliviaDB server node as a StatefulSet: a
volume on `/data`, a Service, probes, a graceful stop, a PodDisruptionBudget and a
NetworkPolicy, as a non-root user with a read-only root file system. It runs on Kubernetes
(tested on kind with the `restricted` Pod Security Standard enforced) and on OpenShift under the
default `restricted-v2` security context constraint (tested on MicroShift, see
[what is tested](#what-is-tested)). The same chart serves the open core image
and, with another `image.repository`, the Enterprise image.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/kubernetes.svg"

<figcaption>One pod on one volume; the certificate and the identities are Secrets you create; the pod waits, and says so in its log, until they exist</figcaption>
</figure>

!!! note "Basics"
    A *Secret* is where Kubernetes keeps a password, key or certificate. The chart never takes
    one as a value: you create the Secret, and the chart is told
    its name. A *StatefulSet* is a workload whose pod keeps its name and its volume across
    restarts. A *Route* is OpenShift's way to publish a Service.

Step by step on a cloud: [GKE](kubernetes-gke.md), [EKS](kubernetes-eks.md), [OpenShift](kubernetes-openshift.md).

## Install

You need Kubernetes 1.27 or later (or OpenShift 4.14 or later), Helm 3.19 or later (Helm 4 also
renders the chart) and a default StorageClass. Three steps: make the Secrets, install, check.

```sh
# 1. The server certificate (here self-signed for a trial; use your issuer or cert-manager).
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=oliviadb -addext subjectAltName=DNS:oliviadb,DNS:localhost \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem
kubectl create namespace oliviadb
kubectl -n oliviadb create secret tls oliviadb-tls --cert=server.pem --key=server.key

# 2. One application key. The server keeps only its SHA-256, so only the hash goes in the Secret.
KEY=$(openssl rand -hex 24)                       # keep it where your application can read it
HASH=$(printf %s "$KEY" | openssl dgst -sha256 | sed 's/.*= //')
cat > auth.json <<JSON
{"api_keys": [{"sha256": "$HASH", "tenant": "acme", "principal": "app", "scopes": ["read", "write"]}]}
JSON
kubectl -n oliviadb create secret generic oliviadb-auth --from-file=auth.json

# 3. Install from the OCI registry (from 0.7.0) and wait.
helm install oliviadb oci://ghcr.io/oliviadb/charts/oliviadb --version 0.7.1 -n oliviadb \
  --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth
kubectl -n oliviadb rollout status statefulset/oliviadb
```

Or install from a source checkout (also for versions before 0.7.0):

```sh
helm install oliviadb ./deploy/helm/oliviadb -n oliviadb \
  --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth
kubectl -n oliviadb rollout status statefulset/oliviadb
```

The resources are named after the Helm release, here `oliviadb`: the StatefulSet and Service are
`oliviadb`, the pod `oliviadb-0` and its claim `data-oliviadb-0`. With another release name `NAME` they
are `NAME-oliviadb`, `NAME-oliviadb-0` and `data-NAME-oliviadb-0`, or `NAME`, `NAME-0` and `data-NAME-0`
when `NAME` contains `oliviadb`.

**Verify the chart** (from 0.7.0): each release signs the pushed chart digest keylessly with
Sigstore (`cosign`), as it signs the container images ([verify an image](docker.md#verify-an-image);
cosign 3 or later):

```sh
cosign verify ghcr.io/oliviadb/charts/oliviadb:0.7.1 \
  --certificate-identity-regexp '^https://github\.com/OliviaDB/oliviadb/\.github/workflows/release\.yml@refs/tags/v' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Then write and read through the HTTPS API (the memory API needs no schema):

```sh
kubectl -n oliviadb port-forward svc/oliviadb 8443:8443 &
curl --cacert server.pem -H "Authorization: Token $KEY" -H 'Content-Type: application/json' \
  https://localhost:8443/v1/memory/remember \
  -d '{"step_id":"s1","thread":"t","text":"Ann Lee moved to Lyon.","entities":["Ann Lee"],"facts":[{"entity":"Ann Lee","attr":"city","value":"Lyon"}]}'
curl --cacert server.pem -H "Authorization: Token $KEY" -H 'Content-Type: application/json' \
  https://localhost:8443/v1/memory/recall -d '{"query":"where does Ann Lee live","thread":"t"}'
```

`helm test oliviadb -n oliviadb` checks that the Service reaches the ready pod (`oliviadb-server --health --remote`).

**Without the Secrets** you see one of two things. With `auth.existingSecret` or
`tls.existingSecret` naming a Secret that does not exist, the pod stays in `ContainerCreating`
(`kubectl describe pod` shows `FailedMount`) and there is no log to read; create the Secret and the
pod starts. Installed without naming them, the pod runs but is not ready, and
`kubectl logs statefulset/oliviadb` says `no credential configured, not serving; waiting for: ...`
naming the missing files. It is not restarted meanwhile (`probes.startupTimeoutSeconds`, 30
minutes by default). After you create the Secrets and run `helm upgrade` with their names, the
pod is replaced and serves.

## Identities: your Secrets, your issuer

The chart starts the image in `OLIVIADB_AUTH=external` ([credentials by
reference](docker.md#credentials-by-reference)): no key is generated, no password is accepted
in the environment, no certificate is made. Two ways to say who may call:

| You set | The pod gets | Use it when |
|---|---|---|
| `oidc.issuer`, `oidc.audience`, `oidc.jwksUrl` (and optionally `oidc.tenantClaim`, `oidc.defaultTenant`) | a `jwt` block made by the chart (nothing secret in it) | your identity provider issues the tokens; the server fetches its keys over `https` ([identity and access](identity-access.md)) |
| `auth.existingSecret` (key `auth.json`) | your file: `api_keys` (hashes) and/or `jwt` with more settings | applications use API keys, or you need `jwt` settings the chart does not list |

Give one, not both.

* **A private CA.** An issuer whose certificate your own CA signed needs that CA: put the PEM in a ConfigMap
  or a Secret and set `oidc.caConfigMap` or `oidc.caSecret` (`oidc.caKey` names the key, `ca.crt` by default);
  the chart writes it as `jwt.jwks_ca_file`. With `auth.existingSecret`, add the PEM as another key of the
  Secret and set `"jwks_ca_file": "/etc/oliviadb/auth/ca.pem"` (the full path: a relative name is looked for
  in the server's own directory): every key of the Secret is mounted beside `auth.json`.
* **A change.** The server reads the `jwt` block at its start. A `helm upgrade` that changes `oidc.*`
  replaces the pod. The chart does not see a change inside your Secret or ConfigMap: after one that touches
  the `jwt` block or the CA, run `kubectl -n oliviadb rollout restart statefulset/oliviadb`. (API keys are
  also read again by a [reload](#reload).)
* **Tokens that answer 401** `the issuer's key set has not been fetched` carry the cause (an unknown issuer
  of the certificate, a name that does not resolve); the pod is ready meanwhile, and its log says the same.

Mutual TLS as a client's way to authenticate to the HTTP API is not
available (the server checks tokens and keys, not client certificates).

!!! note "DL/I with several tenants"
    With the image's DL/I variables in `env` and keys or tokens of several tenants, set
    `OLIVIADB_DLI_TENANT` too, or every DL/I request answers 403
    ([tenants](docker.md#dli-and-api-keys-of-several-tenants)). On a command line Helm splits
    a value at its commas: write `--set-string 'env.OLIVIADB_DLI_TENANT=acme\,globex'`, or
    separate the names by spaces in a values file.

## The audit log

`audit.log` turns on the [audit log](operations.md#the-audit-log): `stdout` puts its lines in the
pod's log (`kubectl logs`), where your log collector takes them; a file, such as
`audit.jsonl`, is kept on the volume. `audit.fail: closed` refuses requests while it cannot be
written.

```sh
helm upgrade oliviadb oci://ghcr.io/oliviadb/charts/oliviadb -n oliviadb --reuse-values \
  --set audit.log=stdout
```

To rotate a file on the volume, rename it and send `SIGHUP` to the container's first process,
which passes it to the server:

```sh
kubectl -n oliviadb exec oliviadb-0 -- sh -c 'mv /data/audit.jsonl /data/audit.jsonl.1 && kill -HUP 1'
```

## Your own configuration

For what the image's variables do not cover, give the chart a whole `server.json` in a
ConfigMap and name it in `config.existingConfigMap`. The pod then runs `oliviadb-server` on that
file, so `OLIVIADB_*` settings of the image and `audit.*` do not apply: everything is in the file.
Paths are absolute, because a relative one is read against the file's own read-only directory:

```json
{"listen": "0.0.0.0:8443", "dir": "/data/state",
 "tls": {"cert": "/data/tls/server.pem", "key": "/data/tls/server.key"},
 "identities_file": "/etc/oliviadb/auth/auth.json",
 "audit_log": "stdout"}
```

```sh
kubectl -n oliviadb create configmap oliviadb-config --from-file=server.json
helm upgrade oliviadb oci://ghcr.io/oliviadb/charts/oliviadb -n oliviadb --reuse-values \
  --set config.existingConfigMap=oliviadb-config
```

The two Secrets are mounted as before. A change of the ConfigMap is read at the next start of the
pod (`kubectl -n oliviadb rollout restart statefulset/oliviadb`).

## Files for DL/I

The DBD and PSB sources and the view PSB reach the pod through `extraVolumes` and
`extraVolumeMounts`, for example from a ConfigMap (up to 1 MiB; for more, copy them onto the
volume). The view PSB is kept out of the DL/I library, or the server does not start. A ConfigMap
mounts as one flat directory, so `items` puts the library into `lib/`:

```yaml
extraVolumes:
  - name: dli-library
    configMap:
      name: dli-library
      items:
        - {key: hdb.dbd, path: lib/hdb.dbd}
        - {key: hpsb.psb, path: lib/hpsb.psb}
        - {key: view.psb, path: view.psb}
extraVolumeMounts:
  - {name: dli-library, mountPath: /dli, readOnly: true}
env:
  OLIVIADB_DLI_LIBRARY: /dli/lib
  OLIVIADB_DLI_PSB: /dli/view.psb
  OLIVIADB_DLI_STORE: /data/dli
```

Every file of the library needs its line in `items`: a key without one is not mounted. A database
with a randomizing module (HDAM, DEDB) also needs that module registered
(`OLIVIADB_DLI_RANDOMIZERS`, [Docker](docker.md)).

## Rotate the certificate and keys

The server reads the two Secrets when it starts. Replacing a Secret changes the files in the pod
(the kubelet takes about a minute), but the server goes on with what it has read until it is told
to read again. The image has no shell and no `kill`, so there is no `SIGHUP` to send from
`kubectl exec`. Two ways work.

<a id="reload"></a>**Reload, without a restart.** `POST /v1/admin/reload` reads the API keys, the certificate of every
listener, the SQL listener's users and opens the audit log again; if a file does not load, it
answers 422 and keys, certificate and users stay as they were
([what a reload reads](operations.md#rotate-keys-and-certificates)). It needs a key with the
`admin` scope.

```sh
kubectl -n oliviadb create secret tls oliviadb-tls --cert=new.pem --key=new.key --dry-run=client -o yaml \
  | kubectl -n oliviadb replace -f -
sleep 90    # until the new files are in the pod
kubectl -n oliviadb port-forward svc/oliviadb 8443:8443 &
curl --cacert server.pem -X POST -H "Authorization: Bearer $(cat ops-key)" https://localhost:8443/v1/admin/reload
```

`server.pem` is here the certificate the server still serves (or the authority that signed both).

**Restart.** `kubectl -n oliviadb rollout restart statefulset/oliviadb` reads everything anew. The
chart runs one pod, so requests are refused while it restarts (17 s in a test on kind).

**The first operator key needs the restart**: a reload is asked for with an `admin` key, and the
`auth.json` of [Install](#install) has none. Add one when you install, or later with a restart:

```sh
OPS=$(openssl rand -hex 24); printf %s "$OPS" > ops-key
h() { printf %s "$1" | openssl dgst -sha256 | sed 's/.*= //'; }
cat > auth.json <<JSON
{"api_keys": [
  {"sha256": "$(h "$KEY")", "tenant": "acme", "principal": "app", "scopes": ["read", "write"]},
  {"sha256": "$(h "$OPS")", "tenant": "acme", "principal": "ops", "scopes": ["read", "admin"]}]}
JSON
kubectl -n oliviadb create secret generic oliviadb-auth --from-file=auth.json --dry-run=client -o yaml \
  | kubectl -n oliviadb replace -f -
kubectl -n oliviadb rollout restart statefulset/oliviadb
```

## Publish the server

`port-forward` needs no setting. To reach the server from outside the cluster, say two things:
how the Service or Ingress is published, and **who may connect**. The chart's NetworkPolicy admits
only pods of the release namespace until you say otherwise, so a published Service needs client
ranges:

```sh
helm upgrade oliviadb ./deploy/helm/oliviadb -n oliviadb --reuse-values \
  --set service.type=LoadBalancer --set 'service.loadBalancerSourceRanges={203.0.113.0/24}'
kubectl -n oliviadb get svc oliviadb      # wait for EXTERNAL-IP
curl --cacert server.pem https://ADDRESS:8443/readyz
```

The ranges go to the load balancer and to the NetworkPolicy, beside the pods of the namespace.
`{0.0.0.0/0}` admits every IPv4 address; add `::/0` for IPv6. Without ranges and without
`networkPolicy.allowFrom` the chart does not render a `LoadBalancer` or `NodePort` Service and says
which value to set. For a `NodePort` the ranges go to the NetworkPolicy only, and the chart then
sets `externalTrafficPolicy: Local`: connect to the node that runs the pod. (With `networkPolicy.enabled=false` the chart makes no policy and asks for
neither.) The certificate must name the host or address your clients use.

`networkPolicy.allowFrom` is a NetworkPolicy `from` list that **replaces** the default: list the
pods of the namespace too (`{podSelector: {}}`) if they are to connect. The pod of `helm test` is
admitted beside your list.

**Which client address the server sees.** The server's limits per client address
([network API](network-api.md)) count the address the connection comes from.

| Published as | The server sees |
|---|---|
| `LoadBalancer`, `externalTrafficPolicy: Local` (the chart's default) | the client's address, when the load balancer passes it on |
| `LoadBalancer` or `NodePort`, `externalTrafficPolicy: Cluster` | an address of a node, for every client |
| `NodePort`, `externalTrafficPolicy: Local` | the client's address |
| `Ingress`, a Route you let terminate TLS | the address of the controller's or router's pod |

With `Local` only the node that runs the pod takes connections. A load balancer has to check the
health of each node (Kubernetes gives the Service a `healthCheckNodePort` for that) and send to
the node that answers. With `Cluster` every node takes connections and passes them on with a
node's address. Network plugins differ in which address the NetworkPolicy then checks: if clients
inside your ranges time out, use `Local`.

`service.loadBalancerClass` names the load balancer implementation that serves the Service, for
example `service.k8s.aws/nlb`. Set it when the Service is made: Kubernetes does not let it change.

**NodePort.**

```sh
helm upgrade oliviadb ./deploy/helm/oliviadb -n oliviadb --reuse-values \
  --set service.type=NodePort --set 'service.loadBalancerSourceRanges={203.0.113.0/24}'
kubectl -n oliviadb get pod oliviadb-0 -o wide     # the node to connect to
```

**Ingress.** The server speaks TLS only, so the controller must connect to it with HTTPS, and the
NetworkPolicy must admit the controller's namespace. For ingress-nginx:

```yaml
ingress:
  enabled: true
  className: nginx
  annotations:
    nginx.ingress.kubernetes.io/backend-protocol: "HTTPS"
  hosts: [{host: db.example.com, path: /}]
networkPolicy:
  allowFrom:
    - podSelector: {}
    - namespaceSelector: {matchLabels: {kubernetes.io/metadata.name: ingress-nginx}}
```

## Azure Kubernetes Service

Install as in [Install](#install). What you may set:

* **Storage.** The default StorageClass is `managed-csi` (Azure Disk); for a premium disk set
  `persistence.storageClassName=managed-csi-premium`
  ([AKS storage](https://learn.microsoft.com/en-us/azure/aks/concepts-storage)).
* **A load balancer.** As in [Publish the server](#publish-the-server). For one without a public
  address add `--set-string 'service.annotations.service\.beta\.kubernetes\.io/azure-load-balancer-internal=true'`
  ([internal load balancer](https://learn.microsoft.com/en-us/azure/aks/internal-lb)).

## Values

| Value | Default | Meaning |
|---|---|---|
| `image.registry`, `image.variant`, `image.repository`, `image.tag`, `image.digest` | `ghcr.io`, `minimal`, none, the chart's `appVersion`, none | the image, in separate parts so a mirror registry replaces the registry; `variant` picks a repository from `image.variants` (`minimal`: distroless, `ubi`: [Red Hat UBI](docker.md#the-red-hat-ubi-image)); `repository` (for example the Enterprise image) wins over it; a digest wins over the tag |
| `platform` | `kubernetes` | `openshift`: no `fsGroup` is set (the SCC assigns the range) |
| `tls.existingSecret` | none | a `kubernetes.io/tls` Secret |
| `auth.existingSecret`, `oidc.*` | none | above |
| `oidc.caSecret`, `oidc.caConfigMap`, `oidc.caKey` | none, none, `ca.crt` | above |
| `native.enabled` | `false` | the native protocol on port 7655 (same certificate) |
| `env` | `{}` | other non-secret `OLIVIADB_*` settings ([every variable](docker.md#every-variable)); a name with `KEY`, `PASSWORD`, `SECRET`, `TOKEN`, `VERIFIER` or `CERT` is refused by `values.schema.json`. Values are strings: for a number on the command line use `--set-string env.OLIVIADB_CACHE_MB=64` (`--set` gives an integer, which the schema refuses). A value or combination of `env` and `audit` that the image refuses at its start stops `helm template`, `install` and `upgrade` with the reason |
| `audit.log`, `audit.fail` | none, `open` | [the audit log](#the-audit-log) |
| `config.existingConfigMap` | none | [your own configuration](#your-own-configuration) |
| `extraVolumes`, `extraVolumeMounts` | none | further volumes of the server's container |
| `persistence.size`, `.storageClassName` | `20Gi`, cluster default | the volume on `/data`; `persistence.size` is read only at the first install (Kubernetes forbids changing a StatefulSet's claim template on upgrade; grow the volume by patching the claim) |
| `resources` | 250m CPU and 1 GiB requested, 2 GiB limit | a starting point, not a measured size: size by [limits](limits.md) and your data |
| `service.type`, `ingress.*`, `route.*` | ClusterIP, off, off | how it is published ([publish the server](#publish-the-server)) |
| `service.loadBalancerSourceRanges` | none | client ranges of a load balancer; also admitted by the NetworkPolicy |
| `service.externalTrafficPolicy`, `.loadBalancerClass` | `Local` for `LoadBalancer`, none | [the address the server sees](#publish-the-server); the balancer implementation |
| `networkPolicy.enabled`, `.allowFrom` | on, pods of the namespace | who may connect |
| `podDisruptionBudget.*` | on, `maxUnavailable: 1` | a node drain may evict the one pod; it drains gracefully |
| `terminationGracePeriodSeconds`, `preStopSleepSeconds` | 60, 5 | longer than `shutdown_grace_ms` (30 s) plus `shutdown_linger_ms` (2 s) ([graceful stop](operations.md)) |

Everything else (`nodeSelector`, `tolerations`, `affinity`, labels, annotations, `imagePullSecrets`) is
in `values.yaml`. A value the chart does not have is refused. Image references are only in the `image` block, so `helm template` with another
registry changes every image of the chart.

## Volume, upgrades and uninstall

`/data` is a PersistentVolumeClaim made by the StatefulSet. `helm uninstall` removes the pod and
the Service but **keeps the volume** (a StatefulSet never deletes its claims); delete it with
`kubectl delete pvc data-oliviadb-0` when you mean it. Back up and restore as in
[operations](operations.md#back-up-and-restore): the chart does not take backups.
A new image tag is a `helm upgrade --set image.tag=...`: the pod stops with a drain and the
new one opens the same volume; read the [upgrade notes](upgrade-0.7.md) before a minor version.

## OpenShift

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/kubernetes-openshift.svg"

<figcaption>On OpenShift the Route passes the server's own TLS through; the pod gets its user id from the project</figcaption>
</figure>

Install with `--set platform=openshift --set route.enabled=true`:

```sh
oc new-project oliviadb
oc create secret tls oliviadb-tls --cert=server.pem --key=server.key
oc create secret generic oliviadb-auth --from-file=auth.json
helm install oliviadb oci://ghcr.io/oliviadb/charts/oliviadb --version 0.7.1 \
  --set platform=openshift --set route.enabled=true \
  --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth
oc get route oliviadb -o jsonpath='{.spec.host}{"\n"}'
```

(From a source checkout, replace `oci://ghcr.io/oliviadb/charts/oliviadb --version 0.7.1` with
`./deploy/helm/oliviadb`.)

What the chart and the image do for the default `restricted-v2` SCC
([managing security context constraints](https://docs.redhat.com/en/documentation/openshift_container_platform/4.22/html/authentication_and_authorization/managing-pod-security-policies)):

* **An arbitrary user id.** `restricted-v2` assigns a user id and an `fsGroup` from the project's
  range. With `platform: openshift` the chart sets neither (a fixed id outside the range is
  refused by admission). The image does not depend on its own user id: it runs as `65532:0`,
  and `/data` is writable by group 0, the group an arbitrary id gets, as the OpenShift image
  guidelines ask ("support arbitrary user ids": files the process writes belong to the root
  group, group writable;
  [Creating images](https://docs.redhat.com/en/documentation/openshift_container_platform/4.18/html/images/creating-images)).
  The server writes only to `/data` and `/tmp`.
* **Nothing privileged.** `allowPrivilegeEscalation: false`, all capabilities dropped,
  `runAsNonRoot`, the `RuntimeDefault` seccomp profile, no host namespaces, ports, or paths; the
  volumes are a PVC, `emptyDir`, Secrets and a ConfigMap, all allowed by the SCC.
* **A read-only root file system.** `readOnlyRootFilesystem: true`; `/tmp` is an `emptyDir`.
* **A Route with TLS passthrough.** The router forwards the encrypted stream and the client sees
  the server's own certificate (the certificate must name the Route's host). With
  `insecureEdgeTerminationPolicy: Redirect` plain HTTP is redirected to HTTPS. Edge and
  re-encrypt termination are not set up by the chart. For a Route you make yourself, admit the
  router's namespace in `networkPolicy.allowFrom` (below), or the router answers
  `503 Application is not available`:
  `{namespaceSelector: {matchLabels: {network.openshift.io/policy-group: ingress}}}`, beside
  `{podSelector: {}}`.
* **Network policy.** With the Route or an Ingress on OpenShift the chart allows the router's
  namespace (label `network.openshift.io/policy-group: ingress`) to reach the pod.

Use the minimal image (`oliviadb-minimal`, the chart's default) or, on OpenShift or where a policy asks for a
Red Hat base, `--set image.variant=ubi`. The core image
(`oliviadb`) also runs, but generates its secrets at the first start and is not meant for this
chart.

## Artifact Hub

`deploy/helm/oliviadb/Chart.yaml` carries the [Artifact Hub Helm annotations](https://artifacthub.io/docs/topics/annotations/helm/)
(`artifacthub.io/category`, `.license`, `.links`), and `deploy/helm/artifacthub-repo.yml` holds
the OCI repository metadata (owners, and the repository ID Artifact Hub assigns when the
repository `oci://ghcr.io/oliviadb/charts/oliviadb` is added). The release `chart` job pushes
that metadata to `ghcr.io/oliviadb/charts/oliviadb:artifacthub.io` with
`tools/artifacthub-push.sh` when the repository variable
`OLIVIADB_ARTIFACTHUB_CHART_REPOSITORY_ID` is set; without it nothing is pushed.

## What is tested

`tools/helm-test.sh lint` (Helm 3.19 or later: `helm lint`, `helm template` for plain
Kubernetes, OpenShift and OIDC, no image outside `values.yaml`, no secret accepted as a value),
`tools/chart-release-check.sh` (version and `appVersion` match and dry-run `helm package`, in
`check.sh`) and `tools/helm-test.sh kind` run in CI. The last creates a kind cluster, enforces the
`restricted` Pod Security Standard on the namespace, installs the chart without Secrets (the pod
waits and says why, is not restarted), upgrades with them (ready), writes and reads through the
HTTPS API, deletes the pod and reads the same data from the replacement, runs `helm test`, and
uninstalls.

Tested on MicroShift with OpenShift's `restricted-v2` security context and Route: the pod with the
user id and `fsGroup` the SCC assigns is ready and serves, also after it is replaced
([test on MicroShift](kubernetes-openshift.md#test-on-microshift)).

## Enterprise

The Enterprise image has its own chart content in the Enterprise repository (the pair, the
witness, replication ports, per-node volumes). The open chart is its base: set
`image.repository` to the Enterprise image. What Enterprise needs on top (replicas with
anti-affinity, a headless Service, the mutual TLS Secrets of [high availability](ha.md), a
PodDisruptionBudget that keeps the primary, and more) is handed to the Enterprise repository's issues.
