#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Artifact Hub's container-image metadata (https://artifacthub.io/docs/topics/repositories/container-images/):
the Dockerfile sets the three required labels (io.artifacthub.package.readme-url,
org.opencontainers.image.created, org.opencontainers.image.description) and only keys, and
values, the page defines; the release passes the build date and the readme of the commit built;
the repository metadata file is valid for the push script."""
import os
import re
import subprocess
import sys
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# The page's table of keys (a label outside it is a typo Artifact Hub would ignore).
KNOWN = {
    "io.artifacthub.package.readme-url", "io.artifacthub.package.alternative-locations",
    "io.artifacthub.package.category", "io.artifacthub.package.contains-security-updates",
    "io.artifacthub.package.deprecated", "io.artifacthub.package.keywords",
    "io.artifacthub.package.license", "io.artifacthub.package.logo-url",
    "io.artifacthub.package.maintainers", "io.artifacthub.package.prerelease",
}
CATEGORIES = {
    "ai-machine-learning", "analytics", "data-processing", "database", "integration-delivery",
    "monitoring-logging", "networking", "security", "storage", "streaming-messaging",
    "web-applications", "skip-prediction",
}
REQUIRED = ["io.artifacthub.package.readme-url", "org.opencontainers.image.created",
            "org.opencontainers.image.description"]


def labels():
    text = open(os.path.join(ROOT, "docker/Dockerfile")).read()
    block = re.search(r"^LABEL (.*?)(?<!\\)\n(?!\s)", text, re.S | re.M)
    out = {}
    for m in re.finditer(r'([\w.\-]+)="((?:[^"\\]|\\.)*)"', block.group(1).replace("\\\n", " ")):
        out[m.group(1)] = m.group(2)
    return out


class ArtifactHub(unittest.TestCase):
    def test_required_labels(self):
        have = labels()
        for key in REQUIRED:
            self.assertIn(key, have)
            self.assertTrue(have[key].strip(), key)

    def test_only_documented_keys(self):
        for key in labels():
            if key.startswith("io.artifacthub."):
                self.assertIn(key, KNOWN)

    def test_category_and_maintainers(self):
        have = labels()
        self.assertIn(have["io.artifacthub.package.category"], CATEGORIES)
        import json
        for m in json.loads(have["io.artifacthub.package.maintainers"].replace('\\"', '"')):
            self.assertTrue(m["name"] and "@" in m["email"])

    def test_created_and_readme_are_build_arguments_and_the_release_passes_them(self):
        have = labels()
        self.assertEqual(have["org.opencontainers.image.created"], "${OLIVIADB_CREATED}")
        self.assertEqual(have["io.artifacthub.package.readme-url"], "${OLIVIADB_README_URL}")
        docker = open(os.path.join(ROOT, "docker/Dockerfile")).read()
        self.assertRegex(docker, r"(?m)^ARG OLIVIADB_CREATED=\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        self.assertRegex(docker, r"(?m)^ARG OLIVIADB_README_URL=https://raw\.githubusercontent\.com/.*\.md$")
        rel = open(os.path.join(ROOT, ".github/workflows/release.yml")).read()
        self.assertIn("OLIVIADB_CREATED=${{ steps.created.outputs.at }}", rel)
        self.assertIn("OLIVIADB_README_URL=https://raw.githubusercontent.com/", rel)
        self.assertIn("tools/artifacthub-push.sh", rel)

    def test_repo_metadata_file_and_script(self):
        for rel_path in ("docker/artifacthub-repo.yml", "deploy/helm/artifacthub-repo.yml"):
            yml = open(os.path.join(ROOT, rel_path)).read()
            self.assertIn("\n# repositoryID: ", "\n" + yml, rel_path)  # the line the script fills in
            self.assertRegex(yml, r"(?m)^owners:\n  - name: .+\n    email: \S+@\S+$")
        r = subprocess.run([os.path.join(ROOT, "tools/artifacthub-push.sh"), "r/x", "not-a-uuid!"],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 2)
        self.assertIn("UUID", r.stderr)
        r2 = subprocess.run(
            [os.path.join(ROOT, "tools/artifacthub-push.sh"), "r/x",
             "00000000-0000-0000-0000-000000000000", "no-such-file.yml"],
            capture_output=True, text=True,
        )
        self.assertEqual(r2.returncode, 2)

    def test_chart_artifacthub_annotations_and_release_job(self):
        chart = open(os.path.join(ROOT, "deploy/helm/oliviadb/Chart.yaml")).read()
        self.assertIn("artifacthub.io/category: database", chart)
        self.assertIn("artifacthub.io/license: Apache-2.0", chart)
        self.assertIn("artifacthub.io/links:", chart)
        rel = open(os.path.join(ROOT, ".github/workflows/release.yml")).read()
        self.assertIn("tools/chart-release-check.sh", rel)
        self.assertIn("deploy/helm/artifacthub-repo.yml", rel)
        self.assertIn("OLIVIADB_ARTIFACTHUB_CHART_REPOSITORY_ID", rel)


if __name__ == "__main__":
    sys.exit(unittest.main())
