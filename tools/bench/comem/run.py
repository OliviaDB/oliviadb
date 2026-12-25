#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Run the first N scenes of CoMem Compare240 for FH, RC and OliviaDB on one endpoint.

    COMEM_DIR=/path/to/CoMem OLIVIADB_URL=http://127.0.0.1:18443 OLIVIADB_KEY=... \
    OPENROUTER_API_KEY=... python3 run.py --config openrouter.json --model google/gemma-4-31b-it:free \
        --limit-scenes 20 --output ../comem-run

The key is read from the environment and never written; the benchmark's `Client` does the calls
and keeps every attempt. Judging and the metrics are the benchmark's own `scripts/evaluate.py`
(see README.md). Results are reproduced here, never taken from the paper.
"""
import argparse, json, os, pathlib, sys, tempfile

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import oliviadb_method as om


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--config", required=True)
    p.add_argument("--model", required=True)
    p.add_argument("--output", required=True)
    p.add_argument("--limit-scenes", type=int, default=20)
    p.add_argument("--methods", default="full_history,record_control,oliviadb")
    p.add_argument("--workers", type=int, default=1)
    a = p.parse_args()
    core = om.load_comem()
    key = os.environ.get("OPENROUTER_API_KEY", "")
    if not key:
        raise SystemExit("OPENROUTER_API_KEY is not set")
    cfg = core.read(a.config)
    cfg = json.loads(json.dumps(cfg).replace("MODEL_ID", a.model))
    out = pathlib.Path(a.output).resolve()
    out.mkdir(parents=True, exist_ok=True)
    scenes, _plan, _data = core.dataset()
    scenes = scenes[: a.limit_scenes]
    permits = core.Permits(str(out / "permits.sqlite"), cfg["account_group"], a.workers)
    client = core.Client(cfg, key, permits)
    server = om.Server(os.environ["OLIVIADB_URL"], os.environ["OLIVIADB_KEY"])
    om.install(core, server, out.name)
    conf = {"fixture": False, "max_tokens": cfg["parameters"]["max_tokens"], "context_limit": cfg["context_limit"]}
    failed = []
    for s in scenes:
        for m in a.methods.split(","):
            folder = out / m / s["scenario_id"]
            if (folder / "complete.json").exists():
                continue
            try:
                core.engine.run_scene(s, m, out.name, client.generate, out, None, conf)
                core.save(folder / "complete.json", {"complete": True})
            except Exception as exc:  # the attempt is kept; the scene is reported, never skipped silently
                failed.append({"scene": s["scenario_id"], "method": m, "error": str(exc).replace(key, "[REDACTED]")})
                core.save(folder / "failure.json", failed[-1])
    print(json.dumps({"scenes": len(scenes), "failed": failed}, indent=1))
    raise SystemExit(1 if failed else 0)


if __name__ == "__main__":
    main()
