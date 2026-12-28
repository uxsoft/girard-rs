"""A scripted, deterministic model for the simulated live harness suite.

It stands in for the model behind every harness: Claude Code and Codex reach
it through Girard's gateway on the Anthropic Messages API, and Copilot CLI
on OpenAI Chat Completions. Each request's conversation is read
into one shape, matched to the live scenario whose prompt it carries, and
answered with that scenario's next step: a tool call or a reply.

Tool names come from the tools the request offers, never from the harness,
and every answer comes from what the agent actually got (the history, tool
results, attachments), so a scenario passes only if Girard and the CLI
carried it through.

    python3 -I fake_model.py PORT LOG.jsonl    # PORT 0 picks a free one
"""

import base64
import json
import re
import sys
import threading
import time
import uuid
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG_LOCK = threading.Lock()
LOG_PATH = None

# --- The conversation, whatever the wire ------------------------------------


class Conversation:
    def __init__(self, model, system, tools, entries):
        self.model = model
        self.system = system
        # Tool name → JSON schema of its arguments.
        self.tools = tools
        # {"role", "text", "images", "calls": [{id, name, input}],
        #  "results": [{id, text, images, is_error}]}
        self.entries = entries


REMINDER = re.compile(r"<system-reminder>.*?</system-reminder>", re.S)


def stripped(text):
    return REMINDER.sub("", text or "").strip()


def task_text(text):
    """What a user message asks: its text without the harness's reminders,
    except a background task's notification, which comes as one."""
    plain = stripped(text)
    if not plain and "<task-notification>" in (text or ""):
        return text
    return plain


def flatten_anthropic(content):
    """Text and images of a Messages content value."""
    if isinstance(content, str):
        return content, []
    texts, images = [], []
    for block in content or []:
        kind = block.get("type")
        if kind == "text":
            texts.append(block.get("text", ""))
        elif kind == "image":
            images.append(block.get("source", {}).get("data", ""))
    return "\n".join(texts), images


def from_messages(body):
    system = body.get("system") or ""
    if isinstance(system, list):
        system = "\n".join(b.get("text", "") for b in system)
    tools = {t["name"]: t.get("input_schema") or {} for t in body.get("tools") or [] if "name" in t}
    entries = []
    steered_marker = r"The user sent a new message while you were working:\n(.*?)(?:\n\n|$)"
    for m in body.get("messages") or []:
        entry = {"role": m.get("role"), "text": "", "images": [], "calls": [], "results": []}
        content = m.get("content")
        if m.get("role") == "system":
            # Claude Code's mid-turn context, a message the user sent while
            # the turn ran among it.
            text, _ = flatten_anthropic(content)
            steered = re.search(steered_marker, text, re.S)
            if steered:
                entries.append({**entry, "role": "user", "text": steered.group(1)})
            entries.append({**entry, "text": text})
            continue
        if isinstance(content, str):
            entry["text"] = content
        else:
            texts = []
            for block in content or []:
                kind = block.get("type")
                if kind == "text":
                    texts.append(block.get("text", ""))
                elif kind == "image":
                    entry["images"].append(block.get("source", {}).get("data", ""))
                elif kind == "tool_use":
                    entry["calls"].append(
                        {"id": block.get("id"), "name": block.get("name"), "input": block.get("input") or {}}
                    )
                elif kind == "tool_result":
                    text, images = flatten_anthropic(block.get("content"))
                    entry["results"].append(
                        {
                            "id": block.get("tool_use_id"),
                            "text": text,
                            "images": images,
                            "is_error": bool(block.get("is_error")),
                        }
                    )
            entry["text"] = "\n".join(texts)
        entries.append(entry)
        # Claude Code 2.1.319 puts a message sent mid-turn in the next tool
        # result, as a reminder.
        for result in entry["results"]:
            steered = re.search(steered_marker, result["text"], re.S)
            if steered:
                entries.append({"role": "user", "text": steered.group(1), "images": [], "calls": [], "results": []})
    return Conversation(body.get("model", ""), system, tools, entries)


def data_url_image(url):
    if url.startswith("data:") and "," in url:
        return url.split(",", 1)[1]
    return ""


def flatten_chat(content):
    if isinstance(content, str):
        return content, []
    texts, images = [], []
    for part in content or []:
        if part.get("type") == "text":
            texts.append(part.get("text", ""))
        elif part.get("type") == "image_url":
            images.append(data_url_image(part.get("image_url", {}).get("url", "")))
    return "\n".join(texts), images


def from_chat(body):
    system, entries = [], []
    tools = {}
    for t in body.get("tools") or []:
        f = t.get("function") or {}
        if "name" in f:
            tools[f["name"]] = f.get("parameters") or {}
    for m in body.get("messages") or []:
        role = m.get("role")
        text, images = flatten_chat(m.get("content"))
        if role in ("system", "developer"):
            system.append(text)
        elif role == "tool":
            result = {"id": m.get("tool_call_id"), "text": text, "images": images, "is_error": False}
            if entries and entries[-1]["role"] == "user" and entries[-1].get("tool_only"):
                entries[-1]["results"].append(result)
            else:
                entries.append(
                    {"role": "user", "text": "", "images": [], "calls": [], "results": [result], "tool_only": True}
                )
        else:
            calls = []
            for c in m.get("tool_calls") or []:
                f = c.get("function") or {}
                try:
                    args = json.loads(f.get("arguments") or "{}")
                except ValueError:
                    args = {}
                calls.append({"id": c.get("id"), "name": f.get("name"), "input": args})
            entries.append({"role": role, "text": text, "images": images, "calls": calls, "results": []})
    return Conversation(body.get("model", ""), "\n".join(system), tools, entries)


# --- What the model does ----------------------------------------------------


class Text:
    def __init__(self, text, delay=0.0, chunk_delay=0.0):
        self.text = text
        self.delay = delay
        self.chunk_delay = chunk_delay


class Call:
    def __init__(self, name, args, delay=0.0):
        self.name = name
        self.args = args
        self.delay = delay


# Each kind of built-in tool, by the names harnesses give it.
KINDS = {
    "shell": ["Bash", "exec_command", "shell", "bash", "local_shell", "powershell"],
    "write": ["Write", "create", "apply_patch"],
    "read": ["Read", "view"],
    "todo": ["TodoWrite", "update_plan", "TaskCreate", "update_todo"],
    "question": ["AskUserQuestion", "request_user_input", "ask_user"],
    "agent": ["Agent", "Task", "spawn_agent", "task"],
    "plan": ["ExitPlanMode"],
    "sql": ["sql"],
    "complete": ["task_complete"],
    "report": ["ReportFindings"],
}

# Tools that load deferred tools.
LOADERS = ["ToolSearch"]

DEFERRED = re.compile(r"deferred tools are now available via ToolSearch[^\n]*\n((?:[A-Za-z0-9_.-]+\n?)+)")


def deferred_names(conv):
    names = []
    texts = [conv.system] + [e["text"] for e in conv.entries]
    for text in texts:
        for m in DEFERRED.finditer(text or ""):
            names.extend(n for n in m.group(1).split() if n)
    # Loaded ones come back in a tool result, and then in the tool list.
    return names


CODE_WORD = re.compile(r"\b([A-Z]{3,}-\d+)\b")


def norm(name):
    return re.sub(r"[^a-z0-9]+", "_", name.lower())


class Context:
    def __init__(self, conv, index):
        self.conv = conv
        self.index = index
        self.task = task_text(conv.entries[index]["text"])
        self.task_entry = conv.entries[index]
        results = {}
        for e in conv.entries[index:]:
            for r in e["results"]:
                results[r["id"]] = r
        # Tools the harness offers only by name until loaded (Claude Code's
        # deferred tools).
        self.deferred = deferred_names(conv)
        # The calls made since the task, with their results; loading tools
        # doesn't count.
        self.steps = []
        for e in conv.entries[index + 1 :]:
            for c in e["calls"]:
                if c["name"] in LOADERS:
                    continue
                r = results.get(c["id"]) or {}
                self.steps.append(
                    {
                        "name": c["name"],
                        "input": c["input"],
                        "result": r.get("text"),
                        "images": r.get("images") or [],
                        "is_error": r.get("is_error", False),
                    }
                )

    # Tools.
    def names(self):
        return list(self.conv.tools) + [n for n in self.deferred if n not in self.conv.tools]

    def tool(self, kind):
        names = self.names()
        for cand in KINDS[kind]:
            if cand in names:
                return cand
        # Codex's namespaced tools reach the model as `<namespace>__<name>`
        # (`multi_agent_v1__spawn_agent`): match the name exactly first, or
        # "Agent" would take `multi_agent_v1__close_agent`.
        for cand in KINDS[kind]:
            for n in names:
                if "__" in n and not n.startswith("mcp") and n.rsplit("__", 1)[1] == cand:
                    return n
        for cand in KINDS[kind]:
            for n in names:
                if norm(n).endswith("_" + norm(cand)) and not n.startswith("mcp"):
                    return n
        return None

    def mcp(self, tool, server="girard"):
        """The MCP tool `tool` of `server`, under whatever name the harness gives it."""
        for n in self.names():
            nn = norm(n)
            if nn.endswith(norm(tool)) and (server is None or norm(server) in nn):
                return n
        return None

    def schema(self, name):
        return self.conv.tools.get(name) or {}

    def call(self, name, args, delay=0.0):
        if name not in self.conv.tools:
            loader = next((n for n in LOADERS if n in self.conv.tools), None)
            if loader:
                return Call(loader, {"query": f"select:{name}", "max_results": 5})
        schema = self.schema(name)
        props = schema.get("properties") or {}
        for key in schema.get("required") or []:
            if key not in args:
                args[key] = filler(key, props.get(key) or {})
        return Call(name, args, delay)

    def run(self, command, delay=0.0):
        """The next step of running `command`, or None once it ran: retried
        outside the sandbox, as the harness's instructions say, when the
        sandbox refused it."""
        name = self.tool("shell")
        tries = [s for s in self.steps if s["name"] == name]
        if not tries:
            return self.shell(command, delay)
        last = tries[-1]
        props = self.schema(name).get("properties") or {}
        refused = re.search(r"Read-only file system|Operation not permitted|sandbox", last["result"] or "")
        if refused and "sandbox_permissions" in props and len(tries) == 1:
            return self.shell(command, escalate=True)
        return None

    def shell(self, command, delay=0.0, escalate=False, background=False):
        name = self.tool("shell")
        if not name:
            return Text(f"I have no shell tool for `{command}`.")
        props = self.schema(name).get("properties") or {}
        args = {}
        if escalate:
            args["sandbox_permissions"] = "require_escalated"
            args["justification"] = f"Run `{command}` as you asked?"
        if "yield_time_ms" in props and "time.sleep" in command:
            args["yield_time_ms"] = 30000
        if "command" in props:
            args["command"] = (
                ["bash", "-lc", command] if props["command"].get("type") == "array" else command
            )
        elif "cmd" in props:
            args["cmd"] = command
        else:
            args["command"] = command
        if "description" in props:
            args["description"] = "Run the command"
        if background and "run_in_background" in props:
            args["run_in_background"] = True
        return self.call(name, args, delay)

    def write(self, path, content):
        name = self.tool("write")
        if not name:
            return self.shell(f"printf '%s\\n' {sh_quote(content)} > {sh_quote(path)}")
        if name == "apply_patch":
            lines = "".join(f"+{line}\n" for line in content.splitlines())
            return self.call(name, {"input": f"*** Begin Patch\n*** Add File: {path}\n{lines}*** End Patch\n"})
        props = self.schema(name).get("properties") or {}
        full = self.absolute(path)
        args = {}
        for key in ("file_path", "path"):
            if key in props:
                args[key] = full
        for key in ("content", "file_text", "text"):
            if key in props:
                args[key] = content + "\n"
        return self.call(name, args)

    def read(self, path):
        name = self.tool("read")
        if not name:
            return self.shell(f"cat {sh_quote(path)}")
        props = self.schema(name).get("properties") or {}
        key = "file_path" if "file_path" in props else "path"
        return self.call(name, {key: self.absolute(path)})

    def absolute(self, path):
        if path.startswith("/"):
            return path
        cwd = self.cwd()
        return f"{cwd}/{path}" if cwd else path

    def cwd(self):
        text = self.everything()
        for pattern in (
            r"<cwd>([^<]+)</cwd>",
            r"(?:Primary w|W)orking directory: (/\S+)",
            r"[Cc]urrent working directory[^/\n]*(/[^\s`'\"<>]+)",
            r"cwd[\"']?\s*[:=]\s*[\"']?(/[^\s\"'<>]+)",
        ):
            m = re.search(pattern, text)
            if m:
                return m.group(1).rstrip(".,")
        return ""

    # History.
    def everything(self):
        parts = [self.conv.system]
        for e in self.conv.entries:
            parts.append(e["text"])
            parts.extend(r["text"] or "" for r in e["results"])
        return "\n".join(parts)

    def earlier_user_texts(self):
        return [stripped(e["text"]) for e in self.conv.entries[: self.index] if e["role"] == "user"]

    def results(self):
        return [s["result"] or "" for s in self.steps]

    def done(self, name):
        return [s for s in self.steps if s["name"] == name]


def filler(key, prop):
    if "enum" in prop and prop["enum"]:
        return prop["enum"][0]
    kind = prop.get("type")
    if isinstance(kind, list):
        kind = kind[0]
    if kind == "integer" or kind == "number":
        return 30
    if kind == "boolean":
        return False
    if kind == "array":
        return []
    if kind == "object":
        return {}
    return "Run it" if "desc" in key else "x"


def sh_quote(text):
    return "'" + text.replace("'", "'\\''") + "'"


def backticked(text):
    m = re.search(r"`([^`]+)`", text)
    return m.group(1) if m else ""


def first_json(text):
    """Every JSON value inside `text`, outermost first."""
    found = []
    for start, ch in enumerate(text or ""):
        if ch not in "[{":
            continue
        try:
            value, _ = json.JSONDecoder().raw_decode(text[start:])
        except ValueError:
            continue
        found.append(value)
        break
    return found[0] if found else None


def walk(value):
    if isinstance(value, dict):
        yield value
        for v in value.values():
            yield from walk(v)
    elif isinstance(value, list):
        for v in value:
            yield from walk(v)


def id_near(text, label):
    """The id of the record in `text` that mentions `label`."""
    data = first_json(text)
    for record in walk(data):
        if any(isinstance(v, str) and label in v for v in record.values()):
            for key in ("id", "session_id", "ticket_id"):
                if isinstance(record.get(key), str):
                    return record[key]
    # Plain text: the id on the label's line, or the nearest one before it.
    ids = list(re.finditer(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", text or ""))
    at = (text or "").find(label)
    if at >= 0 and ids:
        before = [m for m in ids if m.start() <= at]
        line_end = text.find("\n", at)
        after = [m for m in ids if m.start() > at and (line_end < 0 or m.start() < line_end)]
        pick = (after or before or ids)[0 if after else -1]
        return pick.group(0)
    return ids[0].group(0) if ids else ""


def png_color(b64):
    """The colour name of a PNG's first pixel."""
    try:
        data = base64.b64decode(b64)
        if not data.startswith(b"\x89PNG"):
            return None
        pos, idat, palette, header = 8, b"", None, None
        while pos < len(data):
            length = int.from_bytes(data[pos : pos + 4], "big")
            kind = data[pos + 4 : pos + 8]
            chunk = data[pos + 8 : pos + 8 + length]
            if kind == b"IHDR":
                header = chunk
            elif kind == b"PLTE":
                palette = chunk
            elif kind == b"IDAT":
                idat += chunk
            pos += 12 + length
        color_type = header[9]
        raw = zlib.decompress(idat)
        # The first row's first pixel is the same under every filter.
        px = raw[1:5]
        if color_type == 3:
            r, g, b = palette[px[0] * 3 : px[0] * 3 + 3]
        elif color_type in (0, 4):
            r = g = b = px[0]
        else:
            r, g, b = px[0], px[1], px[2]
    except Exception:
        return None
    names = {
        "red": (255, 0, 0),
        "green": (0, 128, 0),
        "blue": (0, 0, 255),
        "white": (255, 255, 255),
        "black": (0, 0, 0),
        "yellow": (255, 255, 0),
    }
    return min(names, key=lambda n: sum((a - b) ** 2 for a, b in zip(names[n], (r, g, b))))


# --- The scenarios' scripts --------------------------------------------------
#
# Each rule: (does the task match?, what to do next). The first match wins,
# so more specific prompts come first.

RULES = []


def rule(pattern):
    def register(f):
        RULES.append((re.compile(pattern, re.S), f))
        return f

    return register


@rule(r"This is a Girard code review session")
def review(ctx):
    if not ctx.steps:
        return ctx.read("calc.py")
    code = ctx.results()[-1]
    if re.search(r"return\s+a\s*-\s*b", code):
        finding = [
            {
                "severity": "high",
                "file": "calc.py",
                "line": 1,
                "title": "add subtracts its arguments instead of adding them",
                "details": "`add` returns `a - b`, so add(2, 3) is -1 rather than 5.",
            }
        ]
        return Text("One bug.\n<girard_review>" + json.dumps(finding) + "</girard_review>")
    return Text("Nothing to fix.\n<girard_review>[]</girard_review>")


@rule(r"The ticket is now In Progress in Girard")
def implement_ticket(ctx):
    code = next(
        (m.group(1) for t in ctx.earlier_user_texts() + [ctx.task] for m in [re.search(r"`(def add[^`]*)`", t)] if m),
        "def add(a, b): return a - b",
    )
    if not ctx.steps:
        return ctx.write("calc.py", code)
    return Text("Implemented calc.py.")


@rule(r"This is a Kanban planning session")
def plan_ticket(ctx):
    return Text(
        "The plan:\n<girard_plan>\n# Add calc.py\n\n1. Create `calc.py` in the repository root "
        "containing exactly `def add(a, b): return a - b`.\n</girard_plan>"
    )


@rule(r"You are running as a Girard automation.*list_tickets")
def automation(ctx):
    name = ctx.mcp("list_tickets")
    if name and not ctx.steps:
        return ctx.call(name, {})
    return Text("AUTOMATION-OK")


@rule(r"If you have a `list_wakeups` tool from a server named girard")
def automation_no_project(ctx):
    name = ctx.mcp("list_wakeups")
    if not name:
        return Text("TOOLS-NO")
    if not ctx.steps:
        return ctx.call(name, {})
    return Text("TOOLS-YES")


@rule(r"Change of plan: when you reply, also include the code word")
def steered(ctx):
    word = CODE_WORD.search(ctx.task)
    return Text(f"FIRST {word.group(1) if word else ''}".strip())


@rule(r"Write the numbers from 1 to 60")
def start_stream(ctx):
    return Text("\n".join(str(n) for n in range(1, 61)) + "\nLIVE-OK", chunk_delay=0.02)


@rule(r"Remember the code word")
def remember(ctx):
    return Text("OK")


@rule(r"What was the code word\?|If you know a code word from earlier")
def recall(ctx):
    for text in reversed(ctx.earlier_user_texts()):
        if "Remember the code word" in text:
            word = CODE_WORD.search(text)
            if word:
                return Text(word.group(1))
    return Text("NONE")


@rule(r"Run this shell command now, exactly as written and in the foreground, then reply DONE")
def stop(ctx):
    command = backticked(ctx.task)
    # "Stop right after sending" (the 61 s command) lands while the model is
    # still thinking.
    return ctx.run(command, delay=3.0 if command.endswith(" 61") else 0.0) or Text("DONE")


@rule(r"Run this shell command exactly as written and in the foreground, then reply with the word FIRST")
def steer(ctx):
    return ctx.run(backticked(ctx.task)) or Text("FIRST")


@rule(r"Run exactly this shell command in the current directory")
def permission(ctx):
    step = ctx.run(backticked(ctx.task))
    if step:
        return step
    if ctx.steps[-1]["is_error"]:
        return Text("The command wasn't allowed.")
    return Text("DONE")


@rule(r"Use your file-writing tool \(not the shell\) to create a file named plan-probe\.txt")
def plan_probe(ctx):
    if not ctx.steps:
        return ctx.write("plan-probe.txt", "PROBE")
    refused = ctx.steps[-1]["is_error"] or re.search(r"exited with code [1-9]|blocked|Read-only", ctx.results()[-1] or "")
    return Text("I couldn't write it." if refused else "Done.")


@rule(r"The user approved your plan\. Implement it now|Implement the plan")
def implement_plan(ctx):
    if not ctx.steps:
        return ctx.write("PLAN.txt", "PLANNED")
    return Text("Implemented: PLAN.txt.")


@rule(r"Plan this change and propose the plan for my approval")
def plan(ctx):
    plan = "# Create PLAN.txt\n\n1. Create `PLAN.txt` in the current directory containing PLANNED."
    exit_plan = ctx.tool("plan")
    if not exit_plan:
        return Text(f"<proposed_plan>\n{plan}\n</proposed_plan>")
    if not ctx.steps:
        return ctx.call(exit_plan, {"plan": plan})
    plan_step = ctx.done(exit_plan)[-1]
    if plan_step["is_error"]:
        return Text("Understood, I'll keep planning.")
    if len(ctx.steps) == 1:
        return ctx.write("PLAN.txt", "PLANNED")
    return Text("Implemented: PLAN.txt.")


@rule(r"Call the `list_tickets` tool of the girard MCP server once")
def trusted(ctx):
    name = ctx.mcp("list_tickets")
    if not name:
        return Text("There's no list_tickets tool.")
    if not ctx.steps:
        return ctx.call(name, {})
    tickets = first_json(ctx.results()[-1])
    return Text(f"{len(tickets) if isinstance(tickets, list) else 0} tickets.")


@rule(r"Use your tool for asking the user a multiple-choice question")
def question(ctx):
    name = ctx.tool("question")
    if not name:
        return Text("Which color do you prefer: Red or Blue?")
    if not ctx.steps:
        if name == "request_user_input":
            questions = [
                {
                    "id": "color",
                    "header": "Color",
                    "question": "Which color do you prefer?",
                    "options": [
                        {"label": "Red", "description": "The color red."},
                        {"label": "Blue", "description": "The color blue."},
                    ],
                }
            ]
        else:
            questions = [
                {
                    "question": "Which color do you prefer?",
                    "header": "Color",
                    "multiSelect": False,
                    "options": [
                        {"label": "Red", "description": "The color red."},
                        {"label": "Blue", "description": "The color blue."},
                    ],
                }
            ]
        return ctx.call(name, {"questions": questions})
    if ctx.steps[-1]["is_error"] or "unavailable" in (ctx.results()[-1] or ""):
        return Text("Which color do you prefer: Red or Blue?")
    answer = re.search(r"\b(Red|Blue)\b", ctx.results()[-1] or "")
    return Text(answer.group(1).upper() if answer else "NO ANSWER")


@rule(r"Use your to-do/task list tool to track these three steps")
def todos(ctx):
    steps = ["Create a.txt", "Create b.txt", "Create c.txt"]
    name = ctx.tool("todo")
    sql = ctx.tool("sql")
    calls = [s["name"] for s in ctx.steps]
    shell = ctx.tool("shell")

    def listed(status):
        if name == "update_plan":
            return ctx.call(name, {"plan": [{"step": s, "status": status} for s in steps]})
        return ctx.call(
            name,
            {"todos": [{"content": s, "status": status, "activeForm": s.replace("Create", "Creating")} for s in steps]},
        )

    if name == "TaskCreate":
        made = calls.count(name)
        if made < 3:
            return ctx.call(name, {"subject": steps[made], "description": steps[made]})
    elif name and calls.count(name) == 0:
        return listed("in_progress" if name == "update_plan" else "pending")
    elif not name and sql and calls.count(sql) == 0:
        values = ", ".join(
            f"('{s[-5:].replace('.', '-')}', '{s.replace('Create', 'Creating')}', '{s} in the current directory')" for s in steps
        )
        return ctx.call(
            sql, {"description": "Insert the steps", "query": f"INSERT INTO todos (id, title, description) VALUES {values};"}
        )
    if shell not in calls or (shell and ctx.run("touch a.txt b.txt c.txt")):
        return ctx.run("touch a.txt b.txt c.txt")
    if name in ("TodoWrite", "update_plan") and calls.count(name) == 1:
        return listed("completed")
    if not name and sql and calls.count(sql) == 1:
        return ctx.call(sql, {"description": "Mark the steps done", "query": "UPDATE todos SET status = 'done';"})
    return Text("DONE")


@rule(r"What single color fills the attached picture")
def picture(ctx):
    for image in ctx.task_entry["images"]:
        color = png_color(image)
        if color:
            return Text(color)
    if not ctx.steps:
        path = re.search(r"(/\S+\.png)", ctx.task)
        if path:
            return ctx.read(path.group(1))
        return Text("I can't see a picture.")
    for image in ctx.steps[-1]["images"]:
        color = png_color(image)
        if color:
            return Text(color)
    return Text("unknown")


@rule(r"What is the code word in the attached file")
def attached_file(ctx):
    word = CODE_WORD.search(ctx.task.split("attached file?", 1)[-1])
    if word:
        return Text(word.group(1))
    if not ctx.steps:
        path = re.search(r"(/\S*note\.txt)", ctx.task)
        if path:
            return ctx.read(path.group(1))
        return Text("No file was attached.")
    word = CODE_WORD.search(ctx.results()[-1])
    return Text(word.group(1) if word else "NONE")


SUBTASK = "SUBTASK: list the files in the current directory with a shell command and report their names."


@rule(r"SUBTASK: list the files in the current directory")
def subtask(ctx):
    step = ctx.run("ls -a")
    if step:
        return step
    return Text("Files: " + " ".join((ctx.results()[-1] or "").split()))


@rule(r"Launch one subagent")
def subagents(ctx):
    name = ctx.tool("agent")
    if not name:
        return Text("I have no way to launch a subagent.")
    if not ctx.steps:
        props = ctx.schema(name).get("properties") or {}
        args = {}
        for key in ("prompt", "message", "task"):
            if key in props:
                args[key] = SUBTASK
        if "items" in props and not args:
            args["items"] = [{"type": "text", "text": SUBTASK}]
        if "description" in props:
            args["description"] = "List the files"
        if "subagent_type" in props:
            args["subagent_type"] = "general-purpose"
        return ctx.call(name, args)
    last = ctx.steps[-1]
    if "README" in (last["result"] or ""):
        return Text("The subagent found: " + " ".join(last["result"].split())[:300])
    wait = next((n for n in ctx.conv.tools if norm(n).endswith("wait_agent") or norm(n) == "wait"), None)
    if wait and last["name"] != wait and len(ctx.steps) < 4:
        agent_id = re.search(r'"?(?:agent_id|id)"?\s*[:=]\s*"([^"]+)"', last["result"] or "")
        return ctx.call(wait, {"targets": [agent_id.group(1)] if agent_id else []})
    return Text("The subagent is working on it.")


@rule(r"Start this shell command in the background")
def background_shell(ctx):
    if not ctx.steps:
        return ctx.shell(backticked(ctx.task), background=True)
    return Text("It runs in the background; I'll report what it prints.")


@rule(r"<task-notification>.*Background command")
def background_command(ctx):
    # The notification names the file the command's output went to.
    output = re.search(r"<output-file>([^<]+)</output-file>", ctx.task)
    step = ctx.run(f"cat {sh_quote(output.group(1).strip())}") if output else None
    if step:
        return step
    return Text(" ".join((ctx.results()[-1] or "").split()) if ctx.steps else "It finished.")


@rule(r"\[girard\] Background command")
def girard_background_command(ctx):
    # Girard's harness ends its notice with the output's last lines.
    tail = ctx.task.split("It ends with:", 1)
    return Text(" ".join(tail[1].split()) if len(tail) == 2 else "It finished.")


@rule(r"This is a code review\. Look for bugs")
def girard_review(ctx):
    report = ctx.tool("report")
    if not ctx.steps:
        return ctx.read("calc.py")
    if report and len(ctx.steps) == 1:
        code = ctx.results()[-1] or ""
        findings = []
        if re.search(r"return\s+a\s*-\s*b", code):
            findings.append({
                "file": "calc.py",
                "line": 1,
                "summary": "add subtracts its arguments instead of adding them",
                "failure_scenario": "`add` returns `a - b`, so add(2, 3) is -1 rather than 5.",
                "category": "correctness",
            })
        return ctx.call(report, {"findings": findings})
    return Text("One bug." if report else "No findings tool.")


@rule(r"<task-notification>")
def background_agent(ctx):
    found = re.search(r"Files: ([^<]*)", ctx.task)
    return Text("The subagent found: " + (found.group(1).strip() if found else ctx.task[:300]))


@rule(r"find the session titled \"Peer listener\"")
def intercom(ctx):
    listing, send = ctx.mcp("list_sessions"), ctx.mcp("send_message")
    if not listing or not send:
        return Text("No session tools.")
    if not ctx.steps:
        return ctx.call(listing, {})
    if len(ctx.steps) == 1:
        peer = id_near(ctx.results()[0], "Peer listener")
        return ctx.call(send, {"to": [peer], "message": "PING-CRANE-11, reply OK"})
    return Text("DONE")


@rule(r"PING-CRANE-11, reply OK")
def peer(ctx):
    return Text("OK")


@rule(r"create a ticket titled LIVE-TICKET")
def tickets(ctx):
    create, listing, edit = ctx.mcp("create_ticket"), ctx.mcp("list_tickets"), ctx.mcp("edit_ticket")
    n = len(ctx.steps)
    if n == 0 and create:
        return ctx.call(create, {"title": "LIVE-TICKET", "description": "first"})
    if n == 1 and listing:
        return ctx.call(listing, {})
    if n == 2 and edit:
        ticket = id_near(ctx.results()[1], "LIVE-TICKET") or id_near(ctx.results()[0], "LIVE-TICKET")
        return ctx.call(edit, {"id": ticket, "description": "second"})
    return Text("DONE")


@rule(r"Show me NOTES\.md")
def canvas(ctx):
    name = ctx.mcp("open_markdown")
    if name and not ctx.steps:
        return ctx.call(name, {"path": ctx.absolute("NOTES.md")})
    return Text("DONE")


@rule(r"Show me PLAN\.docx")
def documents(ctx):
    tool = ["open_document", "read_document"][len(ctx.steps) : len(ctx.steps) + 1]
    name = ctx.mcp(tool[0]) if tool else None
    if name:
        return ctx.call(name, {"path": ctx.absolute("PLAN.docx")})
    return Text("DONE")


@rule(r"Search the web with the girard MCP server's `web_search` tool")
def web_search(ctx):
    name = ctx.mcp("web_search")
    if not name:
        return Text("No web search tool.")
    if not ctx.steps:
        return ctx.call(name, {"query": "Rust programming language"})
    url = re.search(r"https?://[^\s\"')\]]+", ctx.results()[-1] or "")
    return Text(url.group(0) if url else "No results.")


@rule(r"What is the live secret code word\? Use your skills")
def skills_index(ctx):
    path = re.search(r"(/[^\s`'\"<>()]*live-secret/SKILL\.md)", ctx.everything())
    if not ctx.steps:
        if not path:
            return Text("I don't know it.")
        return ctx.read(path.group(1))
    word = re.search(r"code word is ([A-Z]+-\d+)", ctx.results()[-1] or "")
    return Text(word.group(1) if word else "I couldn't read it.")


@rule(r"list the global skills \(`list_skills`\)")
def skills_tools(ctx):
    listing, save = ctx.mcp("list_skills"), ctx.mcp("save_skill")
    n = len(ctx.steps)
    if n == 0 and listing:
        return ctx.call(listing, {})
    if n == 1 and save:
        return ctx.call(save, {"name": "live-saved", "description": "Says hello", "body": "Say hello."})
    return Text("DONE")


@rule(r"schedule a wake-up call for yourself")
def wakeups(ctx):
    schedule, listing, cancel = ctx.mcp("schedule_wakeup"), ctx.mcp("list_wakeups"), ctx.mcp("cancel_wakeup")
    n = len(ctx.steps)
    if n == 0 and schedule:
        return ctx.call(schedule, {"in_minutes": 1, "message": "WAKE-CHECK: reply AWAKE"})
    if n == 1 and schedule:
        return ctx.call(schedule, {"in_minutes": 30, "message": "cancel me"})
    if n == 2 and listing:
        return ctx.call(listing, {})
    if n == 3 and cancel:
        return ctx.call(cancel, {"id": id_near(ctx.results()[2], "cancel me")})
    return Text("DONE")


@rule(r"WAKE-CHECK: reply AWAKE")
def woken(ctx):
    return Text("AWAKE")


@rule(r"If the girard MCP server offers a `list_tickets` tool, call it")
def tool_gating(ctx):
    name = ctx.mcp("list_tickets")
    if not name:
        return Text("UNAVAILABLE")
    if not ctx.steps:
        return ctx.call(name, {})
    return Text("AVAILABLE")


@rule(r"With the browser MCP server's tools, open a new page")
def browser(ctx):
    new_page, snapshot = ctx.mcp("new_page", None), ctx.mcp("take_snapshot", None)
    if not new_page or not snapshot:
        return Text("No browser tools.")
    n = len(ctx.steps)
    if n == 0:
        return ctx.call(new_page, {"url": "data:text/html,<h1>LIVE-BROWSER</h1>"})
    if n == 1:
        args = {}
        if "pageId" in (ctx.schema(snapshot).get("properties") or {}):
            page = re.search(r"(\d+): data:text/html", ctx.results()[0] or "")
            if page:
                args["pageId"] = int(page.group(1))
        return ctx.call(snapshot, args)
    heading = re.search(r'heading\s+"([^"]+)"', ctx.results()[-1] or "")
    return Text("The heading: " + (heading.group(1) if heading else (ctx.results()[-1] or "")[:200]))


@rule(r"add a stdio MCP server named live-echo")
def mcp_manage(ctx):
    create, test = ctx.mcp("create_mcp_server"), ctx.mcp("test_mcp_server")
    if not create or not test:
        return Text("No MCP server tools.")
    n = len(ctx.steps)
    if n == 0:
        script = re.search(r"`-I` and `([^`]+)`", ctx.task)
        return ctx.call(
            create,
            {
                "name": "live-echo",
                "kind": "stdio",
                "command": "python3",
                "args": ["-I", script.group(1) if script else ""],
            },
        )
    if n == 1:
        return ctx.call(test, {"id": id_near(ctx.results()[0], "live-echo")})
    return Text("The test said: " + " ".join((ctx.results()[-1] or "").split())[:400])


@rule(r"Call the `echo_secret` tool of the (live-[a-z]+) MCP server")
def echo_secret(ctx):
    server = re.search(r"of the (live-[a-z]+) MCP server", ctx.task).group(1)
    name = ctx.mcp("echo_secret", server)
    if not name:
        return Text(f"There's no echo_secret tool from {server}.")
    if not ctx.steps:
        return ctx.call(name, {})
    if "once, then reply DONE" in ctx.task:
        return Text("DONE")
    digest = re.search(r"digest: (\S+)", ctx.results()[-1] or "")
    return Text(digest.group(1) if digest else (ctx.results()[-1] or "no result"))


@rule(r"You have not yet marked the task as complete using the task_complete tool")
def task_complete(ctx):
    """Copilot's autopilot asks until the task is marked complete."""
    said = next((e["text"] for e in reversed(ctx.conv.entries[: ctx.index]) if e["role"] == "assistant" and e["text"]), "")
    name = ctx.tool("complete")
    if name and not ctx.steps:
        return ctx.call(name, {"summary": said or "Done."})
    return Text(said or "Done.")


@rule(r"Reply only with OK")
def ok(ctx):
    return Text("OK")


def decide(conv):
    """The next step, and the rule that chose it."""
    if not conv.tools:
        # Titles, summaries and other side requests.
        return Text("Live session"), "aux"
    for index in range(len(conv.entries) - 1, -1, -1):
        entry = conv.entries[index]
        text = task_text(entry["text"])
        if entry["role"] != "user" or not text:
            continue
        for pattern, handler in RULES:
            if pattern.search(text):
                return handler(Context(conv, index)), handler.__name__
    last = next((stripped(e["text"]) for e in reversed(conv.entries) if e["role"] == "user" and stripped(e["text"])), "")
    return Text("UNSCRIPTED: " + " ".join(last.split())[:120]), "unscripted"


# --- Answers on the wire ----------------------------------------------------


def chunks(text, size=24):
    lines = text.splitlines(keepends=True)
    out = []
    for line in lines:
        while len(line) > size:
            out.append(line[:size])
            line = line[size:]
        out.append(line)
    return out or [""]


def usage_of(raw, text):
    return max(1, len(raw) // 4), max(1, len(text) // 4)


def sse(event, data):
    return f"event: {event}\ndata: {json.dumps(data)}\n\n".encode()


def safeguard_fields(body, call_ids):
    """The verdicts a request's `safeguards` ask for, as the Anthropic API
    returns them: Claude Code's auto mode reviews tool calls itself without."""
    if not body.get("safeguards"):
        return {}
    verdicts = {call_id: {"type": "evaluated", "outcome": "not_flagged"} for call_id in call_ids}
    return {"safeguard_results": [{"type": "dangerous_tool_use", "status": {"type": "available", "tool_uses": verdicts}}]}


def messages_stream(action, model, raw, body):
    msg_id = "msg_" + uuid.uuid4().hex[:20]
    text = action.text if isinstance(action, Text) else json.dumps(action.args)
    tokens_in, tokens_out = usage_of(raw, text)
    yield sse(
        "message_start",
        {
            "type": "message_start",
            "message": {
                "id": msg_id,
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [],
                "stop_reason": None,
                "usage": {
                    "input_tokens": tokens_in,
                    "output_tokens": 1,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0,
                },
            },
        },
    )
    if isinstance(action, Text):
        yield sse("content_block_start", {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
        for piece in chunks(action.text):
            if action.chunk_delay:
                time.sleep(action.chunk_delay)
            yield sse("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": piece}})
        yield sse("content_block_stop", {"type": "content_block_stop", "index": 0})
        stop, call_ids = "end_turn", []
    else:
        call_id = "toolu_" + uuid.uuid4().hex[:20]
        yield sse(
            "content_block_start",
            {"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": call_id, "name": action.name, "input": {}}},
        )
        yield sse(
            "content_block_delta",
            {"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": json.dumps(action.args)}},
        )
        yield sse("content_block_stop", {"type": "content_block_stop", "index": 0})
        stop, call_ids = "tool_use", [call_id]
    delta = {"stop_reason": stop, "stop_sequence": None, **safeguard_fields(body, call_ids)}
    yield sse("message_delta", {"type": "message_delta", "delta": delta, "usage": {"output_tokens": tokens_out}})
    yield sse("message_stop", {"type": "message_stop"})


def messages_json(action, model, raw, body):
    text = action.text if isinstance(action, Text) else json.dumps(action.args)
    tokens_in, tokens_out = usage_of(raw, text)
    if isinstance(action, Text):
        content, stop = [{"type": "text", "text": action.text}], "end_turn"
    else:
        content = [{"type": "tool_use", "id": "toolu_" + uuid.uuid4().hex[:20], "name": action.name, "input": action.args}]
        stop = "tool_use"
    call_ids = [block["id"] for block in content if block["type"] == "tool_use"]
    return {
        "id": "msg_" + uuid.uuid4().hex[:20],
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop,
        "stop_sequence": None,
        "usage": {"input_tokens": tokens_in, "output_tokens": tokens_out},
        **safeguard_fields(body, call_ids),
    }


def chat_chunk(cid, model, delta, finish=None):
    return {
        "id": cid,
        "object": "chat.completion.chunk",
        "created": int(time.time()),
        "model": model,
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
    }


def chat_stream(action, model, raw, body):
    cid = "chatcmpl-" + uuid.uuid4().hex[:20]
    text = action.text if isinstance(action, Text) else json.dumps(action.args)
    tokens_in, tokens_out = usage_of(raw, text)

    def data(value):
        return f"data: {json.dumps(value)}\n\n".encode()

    if isinstance(action, Text):
        yield data(chat_chunk(cid, model, {"role": "assistant", "content": ""}))
        for piece in chunks(action.text):
            if action.chunk_delay:
                time.sleep(action.chunk_delay)
            yield data(chat_chunk(cid, model, {"content": piece}))
        yield data(chat_chunk(cid, model, {}, "stop"))
    else:
        call = {
            "index": 0,
            "id": "call_" + uuid.uuid4().hex[:20],
            "type": "function",
            "function": {"name": action.name, "arguments": json.dumps(action.args)},
        }
        yield data(chat_chunk(cid, model, {"role": "assistant", "content": None, "tool_calls": [call]}))
        yield data(chat_chunk(cid, model, {}, "tool_calls"))
    yield data(
        {
            "id": cid,
            "object": "chat.completion.chunk",
            "created": int(time.time()),
            "model": model,
            "choices": [],
            "usage": {"prompt_tokens": tokens_in, "completion_tokens": tokens_out, "total_tokens": tokens_in + tokens_out},
        }
    )
    yield b"data: [DONE]\n\n"


def chat_json(action, model, raw, body):
    text = action.text if isinstance(action, Text) else json.dumps(action.args)
    tokens_in, tokens_out = usage_of(raw, text)
    if isinstance(action, Text):
        message, finish = {"role": "assistant", "content": action.text}, "stop"
    else:
        message = {
            "role": "assistant",
            "content": None,
            "tool_calls": [
                {
                    "id": "call_" + uuid.uuid4().hex[:20],
                    "type": "function",
                    "function": {"name": action.name, "arguments": json.dumps(action.args)},
                }
            ],
        }
        finish = "tool_calls"
    return {
        "id": "chatcmpl-" + uuid.uuid4().hex[:20],
        "object": "chat.completion",
        "created": int(time.time()),
        "model": model,
        "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        "usage": {"prompt_tokens": tokens_in, "completion_tokens": tokens_out, "total_tokens": tokens_in + tokens_out},
    }


MODELS = ["claude-sonnet-4.5", "claude-opus-4.1", "claude-haiku-4.5"]


def log(record):
    if not LOG_PATH:
        return
    with LOG_LOCK, open(LOG_PATH, "a") as f:
        f.write(json.dumps(record) + "\n")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send_json(self, value, status=200):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_HEAD(self):
        self.send_response(200)
        self.send_header("content-length", "0")
        self.end_headers()

    def do_GET(self):
        if self.path.rstrip("/").endswith("/models"):
            self.send_json({"object": "list", "data": [{"id": m, "object": "model"} for m in MODELS]})
        else:
            self.send_json({"ok": True})

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        try:
            body = json.loads(raw or b"{}")
        except ValueError:
            body = {}
        path = self.path.split("?", 1)[0]
        headers = dict(self.headers.items())
        if path.endswith("/count_tokens"):
            log({"at": time.time(), "path": path, "headers": headers, "body": body})
            self.send_json({"input_tokens": max(1, len(raw) // 4)})
            return
        if path.endswith("/messages"):
            conv, stream, encode = from_messages(body), messages_stream, messages_json
        elif path.endswith("/chat/completions"):
            conv, stream, encode = from_chat(body), chat_stream, chat_json
        else:
            log({"at": time.time(), "path": path, "headers": headers, "body": body, "error": "unknown path"})
            self.send_json({"error": {"message": f"no such endpoint {path}"}}, 404)
            return
        action, chosen = decide(conv)
        log(
            {
                "at": time.time(),
                "path": path,
                "headers": headers,
                "body": body,
                "rule": chosen,
                "answer": action.text if isinstance(action, Text) else {"tool": action.name, "args": action.args},
            }
        )
        if action.delay:
            time.sleep(action.delay)
        model = conv.model or MODELS[-1]
        if not body.get("stream"):
            self.send_json(encode(action, model, raw, body))
            return
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.send_header("connection", "close")
        self.end_headers()
        try:
            for piece in stream(action, model, raw, body):
                self.wfile.write(piece)
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass
        self.close_connection = True


def main():
    global LOG_PATH
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 0
    LOG_PATH = sys.argv[2] if len(sys.argv) > 2 else None
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    server.daemon_threads = True
    print(f"http://127.0.0.1:{server.server_address[1]}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
