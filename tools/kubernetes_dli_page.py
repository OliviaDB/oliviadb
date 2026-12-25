#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Start an image with the values of docs/kubernetes.md, "Files for DL/I" (OliviaDB/oliviadb#1190).

    python3 tools/kubernetes_dli_page.py IMAGE

The page's values are rendered through the chart; the variables and the layout of the mounted
ConfigMap are taken from the rendered pod. The files are those of tools/docker-dli, under the
names the page uses. Needs helm and docker.
"""
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
FILES = {"view.psb": "view.psb", "hdb.dbd": "lib/hdb.dbd", "hpsb.psb": "lib/hpsb.psb"}


def run(*args, **kw):
    return subprocess.run(args, check=True, capture_output=True, text=True, **kw).stdout


def main(image):
    page = (ROOT / "docs" / "kubernetes.md").read_text()
    block = re.search(r"^## Files for DL/I\n.*?^```yaml\n(.*?)^```", page, re.S | re.M).group(1)
    names = re.findall(r"^  (OLIVIADB_\w+):", block, re.M)
    with tempfile.TemporaryDirectory(dir=pathlib.Path.home()) as tmp:
        values = pathlib.Path(tmp, "values.yaml")
        values.write_text(block)
        pod = run("helm", "template", "oliviadb", str(ROOT / "deploy/helm/oliviadb"), "--set", "tls.existingSecret=t",
                  "--set", "auth.existingSecret=a", "-f", str(values))
        env = {}
        for name in names:
            found = re.search(rf"- name: {name}\n\s+value: \"?([^\"\n]*)\"?", pod)
            assert found, f"the chart does not give the pod {name}"
            env[name] = found.group(1)
        mount = re.search(r"mountPath: (\S+)\n\s+name: dli-library|name: dli-library\n\s+mountPath: (\S+)", pod)
        assert mount, "the chart does not mount dli-library"
        mount = mount.group(1) or mount.group(2)
        # A ConfigMap is one flat directory unless its items give the keys other paths.
        items = dict(re.findall(r"- key: (\S+)\n\s+path: (\S+)", pod))
        volume = pathlib.Path(tmp, "dli")
        for key, source in FILES.items():
            if items and key not in items:
                continue
            target = volume / items.get(key, key)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / "tools/docker-dli" / source, target)
        # The test's database is HDAM, so its randomizing module is registered (the page says so).
        env["OLIVIADB_DLI_RANDOMIZERS"] = "*=OLVHASH1"
        args = [a for name, value in env.items() for a in ("-e", f"{name}={value}")]
        container = run("docker", "run", "-d", *args, "-v", f"{volume}:{mount}:ro", image).strip()
        try:
            for _ in range(120):
                logs = subprocess.run(["docker", "logs", container], capture_output=True, text=True)
                text = logs.stdout + logs.stderr
                if "oliviadb-server listening on" in text:
                    print("ok   the image starts with the values of docs/kubernetes.md, Files for DL/I")
                    return 0
                if run("docker", "inspect", "-f", "{{.State.Running}}", container).strip() != "true":
                    break
                time.sleep(1)
            print(f"FAIL: the image does not start with the page's values:\n{text[-2000:]}")
            return 1
        finally:
            run("docker", "rm", "-f", "-v", container)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
