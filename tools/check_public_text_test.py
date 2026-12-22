#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of check_public_text.py: the sentences that were removed are found, ordinary ones are not."""
from check_public_text import findings

BAD = [
    "- [Red Hat certification](openshift-certification.md)",
    "you need a Red Hat pull secret",
    "a question for AWS Marketplace seller support",
    "No Red Hat account was created.",
    "needs accounts or clusters we do not have",
    "nothing is submitted to any marketplace",
    "**Not run on EKS**: the cluster commands",
    "asks for certified base images",
]
GOOD = [
    "the certificate must name the host; mount a certificate authority",
    "imagePullSecrets: []",
    "no account whose balance differs",
    "Tested on MicroShift with OpenShift's restricted-v2 security context and Route.",
    "a CertificateException or a handshake message naming the certification path",
    "Install LSP4IJ from the JetBrains Marketplace",
]
for line in BAD:
    assert findings("x", line), line
for line in GOOD:
    assert not findings("x", line), line
print("check_public_text_test: ok")
