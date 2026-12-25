<!-- SPDX-License-Identifier: Apache-2.0 -->
# Amazon Elastic Kubernetes Service (EKS)

Install OliviaDB on an EKS cluster with the Helm chart: prepare the cluster, install, connect, write, back up, update, resize and delete. About 30 minutes with a cluster.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/kubernetes-eks.svg"

<figcaption>One pod on one volume; the certificate and identities are Secrets you create</figcaption>
</figure>

!!! note "Basics"
    The chart ([Kubernetes and OpenShift](kubernetes.md)) runs one OliviaDB node. You bring a
    cluster, a certificate, and a key (the server stores only the key's hash). Nothing secret is
    a chart value. If the Secrets are missing the pod waits and says so in its log.

## One-time setup

You need an AWS account, the `aws`, `eksctl`, `kubectl` and `helm` (3.19 or later) tools, and `openssl`.
Create a cluster with nodes as described in [Create an Amazon EKS
cluster](https://docs.aws.amazon.com/eks/latest/userguide/create-cluster.html), then:

```sh
aws eks update-kubeconfig --region REGION --name CLUSTER
kubectl get nodes
```

**Storage.** The pod keeps its data on an Amazon EBS volume, which needs the Amazon EBS CSI driver
(the same page: "if you plan to deploy workloads to your cluster that use Amazon EBS volumes, then you must
install the Amazon EBS CSI to your cluster before deploying the workloads"; [the driver's
page](https://docs.aws.amazon.com/eks/latest/userguide/ebs-csi.html)). When no default StorageClass exists
make one:

```sh
kubectl apply -f - <<'YAML'
apiVersion: storage.k8s.io/v1
kind: StorageClass
metadata:
  name: gp3
  annotations:
    storageclass.kubernetes.io/is-default-class: "true"
provisioner: ebs.csi.aws.com
volumeBindingMode: WaitForFirstConsumer
allowVolumeExpansion: true
parameters:
  type: gp3
YAML
```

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

`port-forward` is enough for a trial. To publish the server on a Network Load Balancer that passes TLS
through (the certificate you made is what clients see), install the
[AWS Load Balancer Controller](https://docs.aws.amazon.com/eks/latest/userguide/aws-load-balancer-controller.html), then:

```sh
cat > publish.yaml <<'YAML'
service:
  type: LoadBalancer
  loadBalancerSourceRanges: [203.0.113.0/24]     # your clients' ranges
  annotations:
    service.beta.kubernetes.io/aws-load-balancer-type: external
    service.beta.kubernetes.io/aws-load-balancer-nlb-target-type: ip
    service.beta.kubernetes.io/aws-load-balancer-scheme: internet-facing
YAML
helm upgrade oliviadb ./deploy/helm/oliviadb -n oliviadb --reuse-values -f publish.yaml
kubectl -n oliviadb get svc oliviadb      # wait for EXTERNAL-IP (a host name on EKS)
```

`type: external` hands the Service to the AWS Load Balancer Controller, and without
`scheme: internet-facing` its load balancer is internal
([Network Load Balancers on EKS](https://docs.aws.amazon.com/eks/latest/userguide/network-load-balancing.html)).
Without any annotation EKS makes a Classic Load Balancer. AWS says not to edit these annotations on
a Service that exists: delete the Service and upgrade again. Point a DNS name at the host name (the
one in the certificate). If clients time out, the address that reaches the pod is not in the
ranges: see [the address the server sees](kubernetes.md#publish-the-server), and add the load
balancer's subnets to the ranges when the balancer does not pass the client's address on.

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
(the pod restarts once), and more space by raising `persistence.size` in the claim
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
| `Pending` with `pod has unbound immediate PersistentVolumeClaims` | no default StorageClass (the EBS CSI driver is not installed, or no StorageClass is the default) | install the driver and make the StorageClass above, or `--set persistence.storageClassName=NAME` |
| the log says `can't create /data/server.json: Permission denied` | the volume is not writable by the pod's group (the chart sets `fsGroup`) | you removed `fsGroup` (platform openshift); keep `platform: kubernetes` on EKS |
| `curl` says `SSL certificate problem` | the certificate does not name the host, or you did not pass `--cacert` | issue it for the host name your clients use |
| `401` | no key, or a key whose hash is not in `auth.json` | `printf %s "$KEY" \| openssl dgst -sha256` and compare |
| `403` on `/v1/admin/...` | the application's key has no `admin` scope (by design) | use an operator key with the `admin` scope |

## What was tested

Tested on a kind cluster in CI (`tools/helm-test.sh kind`): the chart install without and with its
Secrets, the first write and read, a deleted pod, the backup and restore commands above (with the
restore pod manifest), a change of resources, `helm test` and uninstall.

## References

- AWS Marketplace: [container product policies](https://docs.aws.amazon.com/marketplace/latest/userguide/container-product-policies.html) (usage instructions, Helm chart requirements)
- [Kubernetes and OpenShift](kubernetes.md), [the container image](docker.md), [operations](operations.md)
