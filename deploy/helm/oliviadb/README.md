<!-- SPDX-License-Identifier: Apache-2.0 -->
# OliviaDB Helm chart

One OliviaDB server node as a StatefulSet with a volume on `/data`, a Service, a
PodDisruptionBudget, a NetworkPolicy, and optionally an Ingress, an OpenShift Route and the
native protocol. The image runs as non-root with a read-only root file system, and it also runs
under OpenShift's `restricted-v2` security context constraint.

No value takes a secret. You create two Secrets and name them:

```sh
kubectl create secret tls oliviadb-tls --cert=server.pem --key=server.key
kubectl create secret generic oliviadb-auth --from-file=auth.json   # API-key hashes and/or a jwt block
# From the OCI registry (from 0.7.0):
helm install oliviadb oci://ghcr.io/oliviadb/charts/oliviadb --version 0.7.0 \
  --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth
# Or from a source checkout:
helm install oliviadb ./deploy/helm/oliviadb \
  --set tls.existingSecret=oliviadb-tls --set auth.existingSecret=oliviadb-auth
```

Or, for OpenID Connect tokens, `--set oidc.issuer=... --set oidc.audience=... --set oidc.jwksUrl=...`
instead of `auth.existingSecret`. Without them the pod runs, is not ready, and its log says
`no credential configured, not serving`.

The guide is `docs/kubernetes.md` (also for OpenShift, GKE and EKS). Every value is described in
`values.yaml` and `values.schema.json`. Licence: Apache-2.0.
