#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Every build stage that starts from the Rust image names that image's toolchain in
RUSTUP_TOOLCHAIN. Without it rust-toolchain.toml, which also lists rustfmt and clippy, makes the
first cargo call download them, so the image cannot be built without static.rust-lang.org."""

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
channel = re.search(r'^channel = "([^"]+)"', (ROOT / "rust-toolchain.toml").read_text(), re.M)[1]
stages = 0
wrong = []
# A stage that installs the toolchain itself names it after that.
for path in sorted((ROOT / "docker").glob("*Dockerfile")):
    for stage in re.split(r"(?m)^(?=FROM )", path.read_text()):
        if "--default-toolchain" not in stage:
            continue
        stages += 1
        after = stage[stage.index("--default-toolchain") :]
        if not re.search(r"(?m)^ENV (?:.* )?RUSTUP_TOOLCHAIN=\$RUST_TOOLCHAIN$", after) or f"ARG RUST_TOOLCHAIN={channel}" not in stage:
            wrong.append(f"{path.relative_to(ROOT)}: set ENV RUSTUP_TOOLCHAIN=$RUST_TOOLCHAIN after installing the toolchain")
for path in sorted((ROOT / "docker").glob("*Dockerfile")):
    for stage in re.split(r"(?m)^(?=FROM )", path.read_text()):
        if not stage.startswith("FROM rust:"):
            continue
        stages += 1
        first_run = re.search(r"(?m)^RUN ", stage)
        before = stage[: first_run.start()] if first_run else stage
        if not re.search(rf"(?m)^ENV RUSTUP_TOOLCHAIN={re.escape(channel)}$", before):
            wrong.append(f"{path.relative_to(ROOT)}: set ENV RUSTUP_TOOLCHAIN={channel} before the first RUN")
        image = stage.split()[1]
        if not channel.startswith(image.removeprefix("rust:").split("-")[0] + "."):
            wrong.append(f"{path.relative_to(ROOT)}: {image} is not the image of the toolchain {channel}")
if wrong or not stages:
    sys.exit("\n".join(wrong) or "no Rust build stage found")
print(f"dockerfile_toolchain_test: ok ({stages} stages)")
