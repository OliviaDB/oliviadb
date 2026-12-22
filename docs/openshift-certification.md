<!-- SPDX-License-Identifier: Apache-2.0 -->
# Red Hat certification

OliviaDB's `oliviadb-ubi` image and its Helm chart are built to the requirements Red Hat
publishes for certified container images and certified Helm charts on
[OpenShift](kubernetes-openshift.md). This page shows which requirements they meet. They are not
yet certified.

**Not run:** nothing on this page has run on OpenShift Container Platform, and Red Hat's
`chart-verifier` and container certification checks have not been run. "Met" below means the image
or chart is built to the written requirement, as checked by this project. What did run is the
chart on [MicroShift](kubernetes-openshift.md#test-on-microshift), without a Red Hat account.

## Container images

Requirements: the OpenShift Software Certification Policy Guide, [requirements for container
images](https://docs.redhat.com/en/documentation/red_hat_software_certification/2025/html/red_hat_openshift_software_certification_policy_guide/assembly-requirements-for-container-images_openshift-sw-cert-policy-introduction),
the [RHEL software certification policy guide](https://docs.redhat.com/en/documentation/red_hat_software_certification/2025/html-single/red_hat_enterprise_linux_software_certification_policy_guide/index)
and Red Hat's [best practices for building images that pass container
certification](https://developers.redhat.com/articles/2021/11/11/best-practices-building-images-pass-red-hat-container-certification).

| Requirement | `oliviadb-ubi` |
|---|---|
| Built on a Red Hat Universal Base Image (UBI) | met: UBI 10 (`docker/ubi.Dockerfile`; `image.variant=ubi` in the chart). The minimal and Debian images are not UBI based |
| A non-root user | met: user `65532:0` |
| The labels `name`, `maintainer`, `vendor`, `version`, `release`, `summary`, `description` | met; `tools/docker-minimal-test.sh` with `OLIVIADB_DOCKERFILE=docker/ubi.Dockerfile` fails when one is empty |
| A `/licenses` directory with the licence texts | met (`LICENSE`, `LICENSE.md`, `NOTICE`, `THIRD_PARTY.md`) |
| Red Hat layers unchanged; a unique tag with the version | met: tags are `MAJOR.MINOR.PATCH` and `MAJOR.MINOR` |
| Runs under an arbitrary user id | met ([OpenShift](kubernetes-openshift.md)) |
| No fixable high or critical vulnerability | met by the [scan gate](docker.md#vulnerability-scan-and-vex), which every image passes before release |

## Helm charts

The checks are those of Red Hat's chart-verifier
([helm-chart-checks.md](https://github.com/redhat-certification/chart-verifier/blob/main/docs/helm-chart-checks.md))
; see also the [Software Certification Workflow Guide](https://docs.redhat.com/en/documentation/red_hat_software_certification/2025/html-single/red_hat_software_certification_workflow_guide/index).

| Check | State |
|---|---|
| `is-helm-v3`: Chart `apiVersion: v2` | met |
| `has-readme`: `README.md` in the chart | met (`deploy/helm/oliviadb/README.md`) |
| `contains-test`: a test in `templates/tests` | met (`test-connection.yaml`) |
| `has-kubeversion`: `kubeVersion` in `Chart.yaml` | met (`>=1.27.0-0`) |
| `contains-values-schema`: `values.schema.json` (required for the partner profile) | met |
| `contains-values`: `values.yaml` | met |
| `not-contains-crds`, `not-contain-csi-objects` | met (none) |
| `helm-lint`: `helm lint` passes (warnings do not fail it) | met (Helm 4 here, Helm 3.19 in CI) |
| `required-annotations-present`: `charts.openshift.io/name` | met |
| `has-notes`: `NOTES.txt` | met |
| `images-are-certified`: every image of the chart is Red Hat certified | to be confirmed with Red Hat (the chart renders only the UBI image when `image.variant=ubi`) |
| `chart-testing`: installs the chart on an OpenShift cluster and runs its tests | to be confirmed with Red Hat (run `chart-verifier verify` on an OpenShift cluster) |
| `signature-is-valid`: chart signed with a PGP key | optional; skipped counts as a pass |

Submission is a pull request to Red Hat's OpenShift Helm charts repository with the chart and a
chart-verifier report.

## To be confirmed with Red Hat

* The exact wording and current version of the container policy rows above.
* `images-are-certified` and `chart-testing` for the chart.
* Publication of the image in Red Hat's registry and of the chart in Red Hat's Helm charts
  repository.
