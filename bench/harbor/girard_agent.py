"""Harbor adapter: runs Girard's harness (or Claude Code or Codex, through
Girard's gateway) on Terminal-Bench tasks.

An external agent: the harness runs on the host, in `girard-bench exec`,
and its shell commands run in the task's container with `docker exec` (or
podman), as Girard runs a sandboxed session's commands. Harbor's own
verifier then checks the container.

    harbor run -d terminal-bench@2.0 --tasks <ids> \\
        --agent-import-path bench.harbor.girard_agent:GirardAgent \\
        -m copilot/claude-opus-4.5 \\
        --ak harness=girard --ak profile=freehand

`-m` is `<girard provider id>/<model id>`. Build girard-bench first
(`cargo build -p bench --release`) or point GIRARD_BENCH at it. The provider
must be signed in to in Girard on this computer (Copilot: Settings ->
Providers, or GIRARD_GITHUB_TOKEN).

Girard's harness keeps its transcript on the host, out of the container's
reach, so on Terminal-Bench it runs without transcript editing (the meter
stays); see docs/benchmarks.md.
"""

import asyncio
import json
import os
import shlex

from harbor.agents.base import BaseAgent
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext


def _bench() -> str:
    default = os.path.join(os.path.dirname(__file__), "..", "..", "target", "release", "girard-bench")
    return os.environ.get("GIRARD_BENCH", default)


class GirardAgent(BaseAgent):
    def __init__(self, *args, harness: str = "girard", profile: str = "auto",
                 overrides: str | None = None, runtime: str = "docker", **kwargs):
        super().__init__(*args, **kwargs)
        self.harness = harness
        self.profile = profile
        self.overrides = overrides
        self.runtime = runtime

    @staticmethod
    def name() -> str:
        return "girard"

    def version(self) -> str | None:
        return "0.1"

    async def setup(self, environment: BaseEnvironment) -> None:
        # Nothing to install: the harness runs on the host.
        return None

    async def run(self, instruction: str, environment: BaseEnvironment, context: AgentContext) -> None:
        # A Docker container's hostname is its id, which `docker exec` takes.
        container = (await environment.exec(command="hostname")).stdout.strip()
        cwd = (await environment.exec(command="pwd")).stdout.strip() or "/app"
        provider, _, model = (self.model_name or "copilot/").partition("/")
        overrides = json.loads(self.overrides) if self.overrides else {}
        # The transcript lives on the host, where the container's shell can't edit it.
        overrides.setdefault("self_managed_context", False)
        cmd = [
            _bench(), "exec",
            "--exp", "terminal-bench",
            "--harness", self.harness,
            "--provider", provider,
            "--model", model,
            "--profile", self.profile,
            "--overrides", json.dumps(overrides),
            "--container", container,
            "--container-runtime", self.runtime,
            "--cwd", cwd,
            "--instruction", instruction,
        ]
        proc = await asyncio.create_subprocess_exec(
            *cmd, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        out, err = await proc.communicate()
        lines = [l for l in out.decode().splitlines() if l.startswith("{")]
        if not lines:
            context.metadata = {"error": err.decode()[-2000:], "command": shlex.join(cmd)}
            return
        row = json.loads(lines[-1])
        context.n_input_tokens = row["in"] + row["cached"] + row["cache_write"]
        context.n_cache_tokens = row["cached"]
        context.n_output_tokens = row["out"]
        context.cost_usd = row["cost"]
        context.metadata = {k: row[k] for k in ("harness", "profile", "model", "turns", "tool_calls",
                                                 "transcript_edits", "compactions", "wall_s", "error")}
