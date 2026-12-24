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
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
  -subj /CN=oliviadb -addext subjectAltName=DNS:oliviadb,DNS:localhost \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem
kubectl create namespace oliviadb
kubectl -n oliviadb create secret tls oliviadb-tls --cert=server.pem --key=server.key

# 2. One application key. The server keeps only its SHA-256, so only the hash goes in the Secret.
KEY=$(openssl rand -hex 24)                       # keep it where your application can read it
HASH=$(printf %s "$KEY" | openssl dgst -sha256 | sed 's/.*= //')
cat > auth.json <<JSON
{"api_keys": [{"sha256": "$HASH", "tenant": "acme", "principal": "app", "profiles": ["read", "write"]}]}
JSON
kubectl -n oliviadb create secret generic oliviadb-auth --from-file=auth.json

# 3. Install and wait.
helm install oliviadb ./deploy/helm/oliviadb -n oliviadb \
  --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth
kubectl -n oliviadb rollout status statefulset/oliviadb
```

The resources are named after the Helm release, here `oliviadb`: the StatefulSet and Service are
`oliviadb`, the pod `oliviadb-0` and its claim `data-oliviadb-0`. With another release name `NAME` they
are `NAME-oliviadb`, `NAME-oliviadb-0` and `data-NAME-oliviadb-0`, or `NAME`, `NAME-0` and `data-NAME-0`
when `NAME` contains `oliviadb`.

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

**Without the Secrets** the pod runs but is not ready, and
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

Give one, not both. Mutual TLS as a client's way to authenticate to the HTTP API is not
available (the server checks tokens and keys, not client certificates).

!!! note "DL/I with several tenants"
    With the image's DL/I variables in `env` and keys or tokens of several tenants, set
    `OLIVIADB_DLI_TENANT` too, or every DL/I request answers 403
    ([tenants](docker.md#dli-and-api-keys-of-several-tenants)).

## Values

| Value | Default | Meaning |
|---|---|---|
| `image.registry`, `image.variant`, `image.repository`, `image.tag`, `image.digest` | `ghcr.io`, `minimal`, none, the chart's `appVersion`, none | the image, in separate parts so a mirror registry replaces the registry; `variant` picks a repository from `image.variants` (`minimal`: distroless, `ubi`: [Red Hat UBI](docker.md#the-red-hat-ubi-image)); `repository` (for example the Enterprise image) wins over it; a digest wins over the tag |
| `platform` | `kubernetes` | `openshift`: no `fsGroup` is set (the SCC assigns the range) |
| `tls.existingSecret` | none | a `kubernetes.io/tls` Secret |
| `auth.existingSecret`, `oidc.*` | none | above |
| `native.enabled` | `false` | the native protocol on port 7655 (same certificate) |
| `env` | `{}` | other non-secret `OLIVIADB_*` settings ([every variable](docker.md#every-variable)); a name with `KEY`, `PASSWORD`, `SECRET`, `TOKEN`, `VERIFIER` or `CERT` is refused by `values.schema.json` |
| `persistence.size`, `.storageClassName` | `20Gi`, cluster default | the volume on `/data` |
| `resources` | 250m CPU and 1 GiB requested, 2 GiB limit | a starting point, not a measured size: size by [limits](limits.md) and your data |
| `service.type`, `ingress.*`, `route.*` | ClusterIP, off, off | how it is published |
| `networkPolicy.enabled`, `.allowFrom` | on, pods of the namespace | who may connect |
| `podDisruptionBudget.*` | on, `maxUnavailable: 1` | a node drain may evict the one pod; it drains gracefully |
| `terminationGracePeriodSeconds`, `preStopSleepSeconds` | 60, 5 | longer than `shutdown_grace_ms` (30 s) plus `shutdown_linger_ms` (2 s) ([graceful stop](operations.md)) |

Everything else (`nodeSelector`, `tolerations`, `affinity`, labels, annotations, `imagePullSecrets`) is
in `values.yaml`. Image references are only in the `image` block, so `helm template` with another
registry changes every image of the chart.

## Volume, upgrades and uninstall

`/data` is a PersistentVolumeClaim made by the StatefulSet. `helm uninstall` removes the pod and
the Service but **keeps the volume** (a StatefulSet never deletes its claims); delete it with
`kubectl delete pvc data-oliviadb-0` when you mean it. Back up and restore as in
[operations](operations.md#back-up-and-restore): the chart does not take backups.
A new image tag is a `helm upgrade --set image.tag=...`: the pod stops with a drain and the
new one opens the same volume; read the [upgrade notes](upgrade-0.6.md) before a minor version.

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
helm install oliviadb ./deploy/helm/oliviadb --set platform=openshift --set route.enabled=true \
  --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth
oc get route oliviadb -o jsonpath='{.spec.host}{"\n"}'
```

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
  re-encrypt termination are not set up by the chart.
* **Network policy.** With the Route or an Ingress on OpenShift the chart allows the router's
  namespace (label `network.openshift.io/policy-group: ingress`) to reach the pod.

Use the minimal image (`oliviadb-minimal`, the chart's default) or, on OpenShift or where a policy asks for a
Red Hat base, `--set image.variant=ubi`. The core image
(`oliviadb`) also runs, but generates its secrets at the first start and is not meant for this
chart.

## What is tested

`tools/helm-test.sh lint` (Helm 3.19 or later: `helm lint`, `helm template` for plain
Kubernetes, OpenShift and OIDC, no image outside `values.yaml`, no secret accepted as a value)
and `tools/helm-test.sh kind` run in CI. The second creates a kind cluster, enforces the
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
